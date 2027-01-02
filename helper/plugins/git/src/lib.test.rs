use crate::*;
use state::link::{Link, Rng, spoil};
use state::{Answer, Command, Notify, Object, Replica, Resend, State, positions};
use std::collections::{BTreeMap, BTreeSet};

/// The app's captures of a real repository (fixtures/generate.py), and a growing history (fixtures/history.py).
const CAPTURES: [&str; 3] = ["testQueriesReadARealRepository", "testTheLoaderShowsTheRepositoryItsMarksAndLog", "testTheThreeTabsShowARealRepository"];
const MOMENTS: [&str; 3] = ["history-a", "history-b", "history-c"];
const MERGE: &str = "0be094a4206fc84039b20c13fa103d60479ac451";
const PARENT: &str = "94bc9ac0a8d667d0c7cd94e888627ec6a013f3f0";
const NOTE: &str = "6c83f44f992fc9d54bdf37cf257299d8d5a9d852";

type Recorded = Vec<(Vec<String>, GitResult)>;

fn header_record(parents: &[&str]) -> GitResult {
    GitResult { output: [MERGE, &parents.join(" "), "Sam Example", "sam@example.com", "1800000000", "", "Change", ""]
        .join("\x1f") + "\0\n1\t0\ta.txt\0", ..Default::default() }
}

/// iOS and older clients keep tolerant letters reads; first-parent queries stay on the host.
#[test]
fn e10_optional_commit_letters_and_merge_reads_use_the_first_parent() {
    let item = GitItem::Commit(commit(MERGE, None));
    let primary = header_record(&[PARENT, NOTE]);
    let missing = GitResult { status: 1, output: "offline".into(), ..Default::default() };
    assert!(matches!(parse::value(&item, &[primary.clone(), missing]), GitState::Commit(detail) if detail.files.first().is_some_and(|file| file.path == "a.txt")), "unavailable letters keep the counted files");
    let absent = GitResult { status: -1, ..Default::default() };
    assert!(matches!(read(&item, &[header_record(&[PARENT]), absent, GitResult::default()]), Read::Done(Some(GitState::Commit(detail))) if detail.files.len() == 1), "an optional letters read stopping cannot discard a complete commit");
    let initial_letters = GitResult::default();
    let Read::Run(next) = read(&item, &[primary.clone(), initial_letters.clone(), GitResult::default()]) else { panic!("a merge's letters must be read against its discovered first parent") };
    assert!(next.iter().any(|(args, _)| args == &["diff", "--name-status", "-z", PARENT, MERGE]));
    let unavailable = GitResult { status: 1, output: "offline".into(), ..Default::default() };
    assert!(matches!(read(&item, &[primary, initial_letters, GitResult::default(), unavailable]), Read::Done(Some(GitState::Failure(_)))), "the first-parent read is required even with tolerant secondary reads");
}

/// The source's revision, literal paths and double output bound stay on the host, never in client read controls.
#[test]
fn e10_commit_sources_keep_literal_paths_the_first_parent_and_the_read_bound() {
    let item = GitItem::Source(file(commit(MERGE, Some(PARENT)), paths("a[1].txt")));
    assert_eq!(runs(&item, 0), Some(vec![(vec!["diff", "-U2000000", PARENT, MERGE, "--", ":(literal)a[1].txt"]
        .into_iter().map(str::to_owned).collect(), 4_000_000)]));
    let output = GitResult { output: "@@ -1 +1 @@\n-old\n+new\n".into(), ..Default::default() };
    assert!(matches!(parse::value(&item, &[output.clone()]), GitState::Source(source) if source.text == "new\n"));
    assert!(matches!(parse::value(&item, &[GitResult { truncated: true, ..output }]), GitState::Failure(_)));
}

/// An unavailable raw-header read is optional; when present, headers enrich both values without signature verification.
#[test]
fn e10_raw_headers_enrich_log_and_commit_without_running_a_verifier() {
    let raw = GitResult { output: format!("commit {MERGE}\nauthor Sam Example <sam@example.com> 1800000000 +0230\ncommitter Pat Example <pat@example.com> 1800000001 -0100\ngpgsig -----BEGIN SSH SIGNATURE-----\n signature\n\n"), ..Default::default() };
    let page = page(&history(GitFilter::Everything), 0);
    let primary = header_record(&[PARENT]);
    let GitState::Page(enriched) = parse::value(&page, &[primary.clone(), raw.clone()]) else { panic!("a history page") };
    let entry = enriched.commits.first().unwrap();
    assert_eq!(entry.signature, Some(messages::api::GitSignatureKind::SSH));
    assert_eq!(entry.zone.as_deref(), Some("+0230"));
    let detail = GitItem::Commit(commit(MERGE, None));
    let names = GitResult { output: "\0A\0a.txt\0".into(), ..Default::default() };
    let GitState::Commit(enriched) = parse::value(&detail, &[primary.clone(), names, raw]) else { panic!("a commit") };
    assert_eq!(enriched.commit.signature, Some(messages::api::GitSignatureKind::SSH));
    assert_eq!(enriched.commit.committer.as_ref().map(|p| p.name.as_str()), Some("Pat Example"));
    let missing = GitResult { status: 1, output: "offline".into(), ..Default::default() };
    assert!(matches!(parse::value(&page, &[primary.clone(), missing]), GitState::Page(p) if p.commits.len() == 1));
    let stopped = GitResult { status: -1, ..Default::default() };
    assert!(matches!(read(&page, &[GitResult::default(), primary, stopped]), Read::Done(Some(GitState::Page(p))) if p.commits.len() == 1), "a stopped optional raw read keeps the primary history page");
    assert!(!runs(&page, 1).unwrap().iter().any(|(args, _)| args.first().is_some_and(|a| a == "verify-commit")));
}

/// The helper's explicit HEAD count must give the same empty log as upstream's unborn repository read.
#[test]
fn e10_unborn_head_has_an_empty_log_without_masking_other_failures() {
    let history = history(GitFilter::Everything);
    let unborn = GitResult { status: 128, output: "fatal: ambiguous argument 'HEAD': unknown revision or path not in the working tree.\nUse '--' to separate paths from revisions\n".into(), ..Default::default() };
    assert!(matches!(read(&GitItem::Count(history.clone()), &[unborn.clone()]), Read::Done(Some(GitState::Count(count))) if count.count == 0 && !count.truncated));
    assert_eq!(read(&page(&history, 0), &[unborn]), Read::Done(None));
    for output in ["fatal: ambiguous argument 'missing': unknown revision or path not in the working tree.", "fatal: not a git repository"] {
        let failed = GitResult { status: 128, output: output.into(), ..Default::default() };
        assert!(matches!(read(&GitItem::Count(history.clone()), &[failed]), Read::Done(Some(GitState::Failure(_)))));
    }
}

/// The app's former per-call limit checks belong to the typed status key now: all three native reads have the
/// same 8 MiB output bound, so counts cannot silently use a smaller/default read than the status they describe.
#[test]
fn status_and_its_counts_share_the_native_read_bound() {
    let expected = [
        vec!["status", "--porcelain=v2", "--branch", "-z", "--ignored=matching", "--untracked-files=normal"],
        vec!["diff", "--numstat", "-z"],
        vec!["diff", "--cached", "--numstat", "-z"],
    ].into_iter().map(|args| (args.into_iter().map(str::to_owned).collect(), 8 << 20)).collect();
    assert_eq!(runs(&GitItem::Status, 0), Some(expected));
}

/// A fixture's git runs, each its arguments and result, in the order they were answered.
fn recorded(name: &str) -> Recorded {
    let bytes = std::fs::read(format!("{}/fixtures/{name}.runs", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let line = |at: &mut usize| {
        let end = *at + bytes[*at..].iter().position(|&b| b == b'\n').unwrap();
        let text = String::from_utf8(bytes[*at..end].to_vec()).unwrap();
        *at = end + 1;
        text
    };
    let (mut at, mut out) = (0, Vec::new());
    while at < bytes.len() {
        let head = line(&mut at);
        let [_, status, truncated, count, len] = head.split(' ').collect::<Vec<_>>()[..] else { panic!("{head}") };
        let args = (0..count.parse().unwrap()).map(|_| line(&mut at)).collect();
        let len: usize = len.parse().unwrap();
        let output = String::from_utf8(bytes[at..at + len].to_vec()).unwrap();
        at += len + 1;
        out.push((args, GitResult { status: status.parse().unwrap(), output, truncated: truncated == "1" }));
    }
    out
}

/// An item's state as a read makes it from what was recorded (each run's newest result); None when one of its runs was
/// not recorded, or it has no state.
fn results(runs: &Recorded, item: &GitItem) -> Option<GitState> {
    let mut done = Vec::new();
    for _ in 0..3 {
        match read(item, &done) {
            Read::Run(next) => done.extend(next.iter().map(|(args, _)| {
                runs.iter().rev().find(|(had, _)| had == args).map(|(_, git)| git.clone()).or_else(|| {
                    // These partial fixtures predate the optional commit-header read; unavailable headers do not
                    // change their primary answers. Never invent a header or alter the recorded git output.
                    (args.first().is_some_and(|arg| arg == "log") && args.iter().any(|arg| arg == "--pretty=raw"))
                        .then(|| GitResult { status: 1, output: "raw headers were not recorded by this fixture".into(), ..Default::default() })
                })
            }).collect::<Option<Vec<_>>>()?),
            Read::Done(state) => return state,
            Read::Again => panic!("a recorded git stopped before it answered"),
            Read::At(..) => panic!("the capture's repository spelling needs no parent lookup"),
        }
    }
    panic!("a read takes at most two steps")
}

fn key(root: &str, item: GitItem) -> GitKey { GitKey { root: root.into(), item } }
fn commit(hash: &str, merge: Option<&str>) -> GitCommit { GitCommit { hash: hash.into(), merge: merge.map(Into::into), ..Default::default() } }
fn paths(path: &str) -> GitPaths { GitPaths { path: path.into(), old: None } }
fn file(commit: GitCommit, paths: GitPaths) -> GitCommitFile { GitCommitFile { commit, paths } }
fn sizes(hashes: &[&str]) -> GitItem { GitItem::Sizes(GitItemSizes { hashes: hashes.iter().map(|hash| (*hash).into()).collect() }) }

fn change(cached: bool, paths: GitPaths) -> GitItem { GitItem::Change(GitItemChange { cached, paths }) }
fn history(filter: GitFilter) -> GitHistory { GitHistory { all: false, filter, tagged: false, tip: None } }
fn page(history: &GitHistory, index: u64) -> GitItem { GitItem::Page(GitItemPage { history: history.clone(), index: index as u32 }) }
fn output<'a>(runs: &'a Recorded, args: &[&str]) -> &'a str { &runs.iter().find(|(had, _)| had == args).unwrap().1.output }

/// The items the app's captures answer whole: their runs are the app's own, argument for argument.
fn captured() -> Vec<GitItem> {
    vec![
        GitItem::Repository, GitItem::Status, GitItem::Branches,
        GitItem::Commit(commit("8917366efa308889159321cfdae2d7074d284b82", None)), GitItem::Commit(commit("f40fbaf7798cb54ead8295c4681d5e1828e50a65", None)),
        GitItem::File(file(commit("d642a6586f864ddec373b9a8b52d311d7e9bd419", None), paths("logo.png"))),
        change(false, paths("logo.png")),
    ]
}

/// What a moment of the growing history holds: each history's count and pages, and the commits it read.
fn moment(runs: &Recorded, fixed: Vec<GitItem>) -> Vec<(GitKey, GitState)> {
    let mut out = Vec::new();
    for history in [history(GitFilter::Everything), history(GitFilter::Message(GitFilterMessage { text: "fix".into() }))] {
        let counted = GitItem::Count(history.clone());
        let state = results(runs, &counted).unwrap();
        let total = if let GitState::Count(n) = &state { u64::from(n.count) } else { panic!("count state") };
        out.push((key("/repo/h", counted), state));
        out.extend((0..total.div_ceil(PAGE)).map(|index| (key("/repo/h", page(&history, index)), results(runs, &page(&history, index)).unwrap())));
    }
    out.extend(fixed.into_iter().map(|item| { let state = results(runs, &item).unwrap(); (key("/repo/h", item), state) }));
    out
}

/// Everything recorded, as a sender sets it: the captures as one repository changing, beside the growing history.
/// Each key under the object id `git.open` gave it (the first unused, here), the keys by id.
fn sets() -> (Vec<GitKey>, Vec<(u32, GitState)>) {
    let captures = CAPTURES.iter().map(|name| recorded(name)).flat_map(|runs| captured().into_iter().filter_map(move |item| {
        results(&runs, &item).map(|state| (key("/repo/a", item), state))
    }));
    let read = vec![
        GitItem::Commit(commit(MERGE, Some(PARENT))), GitItem::File(file(commit(MERGE, Some(PARENT)), paths("side.txt"))),
        GitItem::Commit(commit(NOTE, None)), GitItem::Source(file(commit(NOTE, None), paths("notes.txt"))),
    ];
    let moments = MOMENTS.iter().zip([vec![], vec![], read]).flat_map(|(name, fixed)| moment(&recorded(name), fixed));
    let (mut keys, mut out) = (Vec::new(), Vec::new());
    for (key, state) in captures.chain(moments) {
        let id = keys.iter().position(|known| *known == key);
        if id.is_none() || !fixed(&key.item) { out.push((id.unwrap_or(keys.len()) as u32, state)) }
        if id.is_none() { keys.push(key) }
    }
    (keys, out)
}

/// The app's captures answer every key it asked about, in the captures that asked.
#[test]
fn commands() {
    let found: Vec<Vec<bool>> = captured().iter().map(|item| CAPTURES.iter().map(|name| results(&recorded(name), item).is_some()).collect()).collect();
    assert_eq!(found, [[true, true, true], [true, true, true], [true, true, true], [true, true, false], [false, false, true], [true, false, false], [true, false, true]]);
}

/// A history's count is what `rev-list --count` prints; its pages, newest first, are its whole log byte for byte; a new
/// commit on top changes only the newest page (the oldest is the same state, so it sends nothing), a merge of older
/// commits the pages it lands in; past the last page there is none.
#[test]
fn pages() {
    let everything = history(GitFilter::Everything);
    let mut states: Vec<Vec<Vec<u8>>> = Vec::new();
    for name in MOMENTS {
        let runs = recorded(name);
        let counted = [everything.clone(), history(GitFilter::Message(GitFilterMessage { text: "fix".into() }))].map(|h| results(&runs, &GitItem::Count(h)).unwrap());
        let revlist = [output(&runs, &["rev-list", "--count", "HEAD"]), output(&runs, &["rev-list", "--count", "--grep=fix", "--regexp-ignore-case", "--fixed-strings", "HEAD"])];
        assert_eq!(counted.each_ref().map(|state| if let GitState::Count(n) = state { u64::from(n.count) } else { panic!("count state") }), revlist.map(|text| count(text).unwrap()), "{name}");
        let total = if let GitState::Count(n) = &counted[0] { u64::from(n.count) } else { panic!("count state") };
        let pages: Vec<GitState> = (0..total.div_ceil(PAGE)).map(|index| results(&runs, &page(&everything, index)).unwrap()).collect();
        let joined: Vec<_> = pages.iter().rev().flat_map(|page| if let GitState::Page(p) = page { p.commits.clone() } else { panic!("page state") }).collect();
        let mut expected = parse::log(output(&runs, &["log", FORMAT, "--date=unix", "HEAD"]));
        // fixtures/history.py gives every author and committer the same fixed name, date and UTC offset.
        for commit in &mut expected {
            commit.zone = Some("+0000".into());
            commit.committer = Some(messages::api::GitPerson { name: commit.author.clone(), email: commit.email.clone(), date: commit.date, zone: "+0000".into() });
        }
        assert_eq!(joined, expected, "{name}");
        assert_eq!(crate::runs(&page(&everything, total.div_ceil(PAGE)), total), None);
        states.push(pages.iter().map(encoded).collect());
    }
    let changed: Vec<Vec<bool>> = states.windows(2).map(|pair| pair[0].iter().zip(&pair[1]).map(|(old, new)| old != new).collect()).collect();
    assert_eq!(changed, [[false, true], [true, true]]);
}

fn owned(state: &State) -> GitState { GitState::decode(&state.bytes()).unwrap() }

/// One round of the sender: answers what came and streams what is queued, resending roots until acknowledged.
fn serve(sender: &BTreeMap<u32, State>, resend: &mut BTreeMap<u32, Resend>, commands: Vec<Command>, queue: &mut BTreeMap<u32, BTreeSet<usize>>, now: u64) -> Vec<Notify> {
    let mut out = Vec::new();
    for command in commands {
        if !resend.entry(command.object()).or_default().heard(&command, now) { continue }
        match sender[&command.object()].answer(&command) {
            Answer::Reply(notify) => out.push(notify),
            Answer::Stream(runs) => { if !runs.is_empty() { queue.insert(command.object(), positions(&runs).collect()); } }
        }
    }
    for (&id, state) in sender {
        if let Some(chunks) = queue.remove(&id) {
            out.extend(state.push(id, &state::runs(chunks)));
        } else if resend.entry(id).or_default().poll(now) { out.push(state.announce(id)); }
    }
    for notify in &out { resend.entry(notify.object()).or_default().sent(notify, now); }
    out
}

/// Everything recorded arrives at the sender during the first rounds (pushing its changed chunks or not) over a link
/// that loses, doubles, reorders, delays and spoils: every state ends at its newest results, each state a replica
/// completes on the way is one the sender had for that key, never older than the one it showed before, and
/// everything older states sent, arriving after, changes nothing.
#[test]
fn converges() {
    let (_, sets) = sets();
    for seed in 0..60 {
        let (mut rng, percent) = (Rng(seed), [0, 20, 40][seed as usize % 3]);
        let (mut sender, mut history) = (BTreeMap::<u32, State>::new(), BTreeMap::<u32, Vec<State>>::new());
        let (mut replicas, mut shown) = (BTreeMap::<u32, Replica>::new(), BTreeMap::<u32, u64>::new());
        let (mut queue, mut up, mut late_up, mut late_down) = (BTreeMap::new(), Vec::new(), Vec::new(), Vec::new());
        let mut resend = BTreeMap::new();
        let mut pending = sets.iter();
        for round in 0..400 {
            for (id, git) in pending.by_ref().take(rng.below(3)) {
                let state = sender.entry(*id).or_default();
                let before = state.version();
                let changed = state.set(&encoded(&git));
                if state.version() != before {
                    let chunks = queue.entry(*id).or_insert_with(BTreeSet::new);
                    if rng.chance(50) { chunks.extend(positions(&changed)) }
                }
                history.entry(*id).or_default().push(state.clone());
            }
            let link = Link { loss: percent, double: percent, delay: percent, spoil: percent / 2 };
            let commands = link.carry(&mut rng, std::mem::take(&mut up), &mut late_up, |_, _| {});
            let down = serve(&sender, &mut resend, commands, &mut queue, round * 1_000);
            for notify in link.carry(&mut rng, down, &mut late_down, spoil) {
                let id = notify.object();
                let replica = replicas.entry(id).or_default();
                if replica.apply(notify) {
                    let held = replica.state().unwrap();
                    let before = shown.insert(id, held.version()).unwrap_or(0);
                    assert!(held.version() >= before, "seed {seed}: object {id} went back from {before} to {}", held.version());
                    assert_eq!(Some(held), history[&id].iter().find(|old| old.version() == held.version()), "seed {seed}");
                }
            }
            up = replicas.iter_mut().filter_map(|(&id, replica)| replica.reply(id)).collect();
        }
        let newest: BTreeMap<u32, GitState> = sets.iter().cloned().collect();
        let held = |replicas: &BTreeMap<u32, Replica>| replicas.iter().map(|(id, replica)| (*id, owned(replica.state().unwrap()))).collect::<BTreeMap<_, _>>();
        assert_eq!(held(&replicas), newest, "seed {seed}");
        assert!(resend.values().all(|r| r.deadline().is_none()), "seed {seed}: all roots acknowledged");
        for (id, old) in history.iter().flat_map(|(id, states)| states.iter().map(move |state| (id, state))) {
            let notifies = old.push(*id, &vec![(0, old.len() as u64)]).into_iter();
            assert!(notifies.map(|notify| replicas.get_mut(id).unwrap().apply(notify)).all(|done| !done), "seed {seed}");
        }
        assert_eq!(held(&replicas), newest, "seed {seed}");
    }
}

/// Over a clean link, after each recorded set reached a synced receiver: results read again unchanged send nothing
/// (not even a new version), changed ones exactly their chunks that differ, no other state any; a fixed state a new
/// receiver kept from before needs no chunk at all.
#[test]
fn travels() {
    let (mut sender, mut replicas) = (BTreeMap::<u32, State>::new(), BTreeMap::<u32, Replica>::new());
    let (mut moved, mut expected) = (Vec::new(), Vec::new());
    fn sync(sender: &BTreeMap<u32, State>, replicas: &mut BTreeMap<u32, Replica>, mut queue: BTreeMap<u32, BTreeSet<usize>>) -> Vec<(u32, usize)> {
        let mut up = replicas.iter().filter(|(_, r)| !r.complete()).map(|(&id, r)| r.have(id)).collect();
        let (mut sent, mut resend) = (Vec::new(), BTreeMap::new());
        for round in 0..10 {
            for notify in serve(sender, &mut resend, std::mem::take(&mut up), &mut queue, round * 1_000) {
                if let Notify::Chunk(chunk) = &notify { sent.push((chunk.object, chunk.index as usize)) }
                replicas.entry(notify.object()).or_default().apply(notify);
            }
            up = replicas.iter_mut().filter_map(|(&id, replica)| replica.reply(id)).collect();
        }
        assert!(replicas.iter().all(|(id, replica)| replica.state() == Some(&sender[id])));
        sent
    }
    let (keys, sets) = sets();
    for (id, git) in sets {
        let (before, after) = (sender.get(&id).map(State::bytes).unwrap_or_default(), encoded(&git));
        let old: Vec<&[u8]> = state::cut(&before).collect();
        expected.push(state::cut(&after).enumerate().filter(|(i, chunk)| old.get(*i) != Some(chunk)).map(|(i, _)| (id, i)).collect::<Vec<_>>());
        let state = sender.entry(id).or_default();
        let version = state.version();
        let changed = state.set(&after);
        assert_eq!(state.version(), version + u64::from(before != after));
        moved.push(sync(&sender, &mut replicas, BTreeMap::from([(id, positions(&changed).collect())])));
    }
    assert_eq!(moved, expected);
    let is_fixed = |id: &u32| fixed(&keys[*id as usize].item);
    let mut kept: BTreeMap<u32, Replica> = replicas.iter().filter(|(id, _)| is_fixed(id)).map(|(id, replica)| (*id, replica.state().unwrap().clone().into())).collect();
    let fixed: BTreeMap<u32, State> = sender.into_iter().filter(|(id, _)| is_fixed(id)).collect();
    assert_eq!((fixed.len(), sync(&fixed, &mut kept, BTreeMap::new())), (7, vec![]));
}

/// A read's steps: a page counts its history first and has no state past its end or when git cannot count it (no
/// commit yet: its failure stands as the count's state); a git stopped before it answered changes nothing.
#[test]
fn reads() {
    let runs = recorded(MOMENTS[0]);
    let everything = history(GitFilter::Everything);
    let log = runs.iter().find(|(args, _)| args[..] == ["log", "--format=%x00", "HEAD"]).unwrap().1.clone();
    let failed = GitResult { status: 128, output: "fatal: your current branch 'main' does not have any commits yet\n".into(), truncated: false };
    let stopped = GitResult { status: -1, output: "git took longer than 20 s".into(), truncated: false };
    let counting = crate::runs(&GitItem::Count(everything.clone()), 0).unwrap();
    assert_eq!(
        [read(&page(&everything, 0), &[]), read(&page(&everything, 2), &[log.clone()]), read(&page(&everything, 0), &[failed.clone()]),
            read(&GitItem::Count(everything.clone()), &[failed.clone()]), read(&GitItem::Status, &[stopped.clone()]), read(&page(&everything, 1), &[log, stopped])],
        [Read::Run(counting), Read::Done(None), Read::Done(None), Read::Done(Some(GitState::Count(messages::api::GitStateCount { count: 0, truncated: false }))), Read::Again, Read::Again],
    );
}

/// Results come back from their state's bytes as they were: every recorded state, none, a failure, past one chunk.
#[test]
fn round_trip() {
    let mut all: Vec<GitState> = sets().1.into_iter().map(|(_, state)| state).collect();
    all.push(GitState::default());
    let failed = [
        GitResult { status: 128, output: "fatal: not a git repository (or any of the parent directories): .git\n".into(), truncated: false },
        GitResult { status: -1, output: String::new(), truncated: true },
    ];
    all.extend(failed.iter().map(|result| parse::value(&GitItem::Repository, std::slice::from_ref(result))));
    for results in all {
        let mut state = State::default();
        state.set(&encoded(&results));
        assert_eq!(owned(&state), results);
    }
}

/// An item naming something git must not see, or one a newer peer knows, gets no runs; a path git would match as a
/// pattern goes literally.
#[test]
fn refused() {
    let bad = |path: &str| change(true, paths(path));
    let items = [
        GitItem::Commit(commit("--output=x", None)), GitItem::Commit(commit("abc", None)), GitItem::Signature(GitItemSignature { hash: "HEAD~1".into() }),
        GitItem::File(file(commit(NOTE, Some("main..x")), paths("a"))), bad("/etc/passwd"), bad("a/../../b"), bad(""), bad("a\0b"), bad("caf\u{fffd}.txt"),
        GitItem::Count(history(GitFilter::Author(GitFilterAuthor { text: "a\0b".into() }))), page(&history(GitFilter::Everything), u32::MAX.into()),
        GitItem::Unknown(42, vec![]), GitItem::Count(history(GitFilter::Unknown(9, vec![]))),
        sizes(&[]), sizes(&[NOTE, "--all"]), sizes(&[NOTE; 65]),
    ];
    assert!(items.iter().all(|item| crate::runs(item, 10).is_none()));
    let renamed = change(false, GitPaths { path: "a[1].txt".into(), old: Some(":old".into()) });
    let args = |run: &Run| run.0.clone();
    assert_eq!(crate::runs(&renamed, 0).unwrap().iter().map(args).collect::<Vec<_>>(), [
        ["diff", "-U3", "--", ":(literal):old", ":(literal)a[1].txt"],
        ["diff", "--stat", "--", ":(literal):old", ":(literal)a[1].txt"],
    ]);
}

fn encoded(value: &GitState) -> Vec<u8> { let mut out = Vec::new(); value.write(&mut out); out }

/// GitQueries' symlink spelling and parent lookup rules: resolved paths never change the path the user opened.
#[test]
fn repository_spelling() {
    let output = |text: &str, status| GitResult { status, output: text.into(), truncated: false };
    let value = |root: &str| Read::Done(Some(GitState::Repository(messages::api::GitStateRepository { root: Some(root.as_bytes().to_vec()) })));
    let top = output("/Volumes/data/api\n", 0);
    let outside = output("fatal: not a git repository\n", 128);
    let resolved = output("/private/work/api\n", 0);
    assert_eq!(repository("/work/api/src", &[resolved.clone()]), Read::At("/work/api".into(), crate::runs(&GitItem::Repository, 0).unwrap()));
    assert_eq!(repository("/work/api/src", &[resolved.clone(), resolved.clone(), outside.clone()]), value("/work/api"));
    assert_eq!(repository("/work/proj/src", &[top.clone()]), Read::At("/work/proj".into(), crate::runs(&GitItem::Repository, 0).unwrap()));
    assert_eq!(repository("/work/proj/src", &[top.clone(), top.clone()]), Read::At("/work".into(), crate::runs(&GitItem::Repository, 0).unwrap()));
    assert_eq!(repository("/work/proj/src", &[top.clone(), top, outside.clone()]), value("/work/proj"));
    assert_eq!(repository("/work", &[outside.clone()]), Read::Done(Some(GitState::Repository(messages::api::GitStateRepository { root: None }))));
    let quoted = [("\"a\\tb\"", "a\tb"), ("\"caf\\303\\251\"", "café"), ("\"back\\\\slash\"", "back\\slash"), ("plain name", "plain name")];
    assert_eq!(quoted.map(|(input, _)| parse::unquote(input)), quoted.map(|(_, expected)| expected.to_string()));

    // Upstream's linked-root cases: the candidate and its parent must place it in the same repository.
    for (folder, expected, answers) in [
        ("/work/api/child/src", "/work/api/child", vec![("/work/api/child/src", "/real/api"), ("/work/api/child", "/real/api"), ("/work/api", "/work/api")]),
        ("/vol/api/pkg/api/src", "/vol/api", vec![("/vol/api/pkg/api/src", "/real/api"), ("/vol/api/pkg/api", "/real/api"), ("/vol/api/pkg", "/real/api"), ("/vol/api", "/real/api")]),
        ("/w/api/link/src", "/w/api/link", vec![("/w/api/link/src", "/real/api"), ("/w/api/link", "/real/api"), ("/w/api", "/w/api")]),
        ("/view/api/wt/api/src", "/view/api/wt/api", vec![("/view/api/wt/api/src", "/real/api/wt/api"), ("/view/api/wt/api", "/real/api/wt/api"), ("/view/api/wt", "/real/api")]),
    ] {
        let mut done = Vec::new();
        loop {
            let path = match repository(folder, &done) {
                Read::Run(_) => folder.to_owned(),
                Read::At(path, _) => path,
                got => { assert_eq!(got, value(expected), "{folder}"); break; },
            };
            assert!(done.len() < 16, "{folder} did not resolve");
            done.push(answers.iter().find(|(had, _)| *had == path).map(|(_, top)| output(top, 0)).unwrap_or_else(|| outside.clone()));
        }
    }
}

/// Any of a compound query's required runs can fail; its failure must keep the query's meaning.
#[test]
fn status_failures_belong_to_the_status_even_when_a_count_failed() {
    let captured = recorded(CAPTURES[2]);
    let results: Vec<_> = crate::runs(&GitItem::Status, 0).unwrap().iter().map(|(args, _)| captured.iter().find(|(had, _)| had == args).unwrap().1.clone()).collect();
    let failed = GitResult { status: 128, output: "fatal: not a git repository\n".into(), truncated: false };
    let actual: Vec<_> = (0..results.len()).map(|index| {
        let mut results = results.clone();
        results[index] = failed.clone();
        parse::value(&GitItem::Status, &results)
    }).collect();
    let expected = GitState::Failure(messages::api::GitFailure { kind: messages::api::GitFailureKind::NOT_REPOSITORY, message: "fatal: not a git repository".into(), code: None });
    assert_eq!(actual, vec![expected; results.len()]);
}

/// Ignored paths only dim Files' rows: they never join the changes Commits lists as uncommitted.
#[test]
fn ignored_paths_never_join_the_changes() {
    let porcelain = "# branch.oid (initial)\0# branch.head main\0? notes.md\0! build/\0! .DS_Store\0".to_owned();
    let ran = |output: String| GitResult { status: 0, output, truncated: false };
    let GitState::Status(status) = parse::value(&GitItem::Status, &[ran(porcelain), ran(String::new()), ran(String::new())]) else { panic!("a status") };
    assert_eq!(status.ignored, ["build/", ".DS_Store"]);
    assert_eq!(status.changes.iter().map(|change| change.path.as_str()).collect::<Vec<_>>(), ["notes.md"]);
}

/// Recorded git values on the split API's Ask path: packets may disappear or arrive backwards, a whole push may be
/// lost, and the sender resends until acknowledged. Every completed value equals the exact key/update the sender had.
#[test]
fn udp_values_recover_as_the_recorded_updates() {
    use messages::api::{self, Envelope, EnvelopeNotify};
    let (keys, values) = sets();
    let mut senders = BTreeMap::<u32, State>::new();
    let mut receivers = BTreeMap::<u32, Replica>::new();
    for (at, (object, value)) in values.into_iter().enumerate() {
        let key = &keys[object as usize];
        let sender = senders.entry(object).or_default();
        let expected = api::GitUpdate { object, version: sender.version() + 1, state: Some(value), error: None };
        let bytes = GitValue { key: key.clone(), update: expected.clone() }.encoded();
        assert_eq!(GitValue::decode(&bytes), Some(GitValue { key: key.clone(), update: expected.clone() }));
        let mut down = sender.send(object, &bytes, state::Recovery::Ask);
        let mut resend = Resend::default();
        for piece in &down { resend.sent(piece, 0) }
        // Every third push is lost whole, including the first. Others arrive backwards with one piece lost.
        if at % 3 == 0 { down.clear() } else { down.reverse(); down.pop(); }
        let replica = receivers.entry(object).or_default();
        let mut completed = Vec::new();
        for round in 0..100 {
            let now = round * 1_000;
            for piece in std::mem::take(&mut down) {
                let wire = api::Notify::Git(carry(piece.clone()));
                let (part, id) = wire.id();
                let mut frame = Vec::new();
                messages::wire::sized(&mut frame, |out| Envelope::Notify(EnvelopeNotify { route: u64::MAX, part, notify: id, data: wire.encoded() }).write(out));
                assert!(frame.len() + 28 <= state::DATAGRAM, "one git element fits its UDP datagram");
                let read = api::Notify::read(part, id, &wire.encoded()).unwrap();
                let api::Notify::Git(read) = read else { panic!("git's part id") };
                let read = carried(read).unwrap();
                assert_eq!(read, piece);
                if replica.apply(read) { completed.push(GitValue::decode(&replica.state().unwrap().bytes()).unwrap()) }
            }
            if let Some(command) = replica.reply(object) {
                let wire = request(command.clone());
                let (part, id) = wire.id();
                let api::Command::Git(read) = api::Command::read(part, id, &wire.encoded()).unwrap() else { panic!("git's part id") };
                let read = requested(read).unwrap();
                assert_eq!(read, command);
                if resend.heard(&read, now) {
                    match sender.answer(&read) {
                        Answer::Reply(n) => down.push(n),
                        Answer::Stream(runs) => { if !runs.is_empty() { down.extend(sender.push(object, &runs)) } }
                    }
                }
            }
            if resend.poll(now) { down.push(sender.announce(object)) }
            for piece in &down { resend.sent(piece, now) }
            if replica.state() == Some(sender) && resend.deadline().is_none() && down.is_empty() { break }
            assert!(round < 99, "captured update {at} converges");
        }
        assert_eq!(completed, [GitValue { key: key.clone(), update: expected }]);
        assert_eq!(sender.send(object, &bytes, state::Recovery::Ask), []);
    }
    let missing = state::Notify::Gone(messages::api::StateGone { object: 9, version: 4 });
    assert_eq!(carried(carry(missing.clone())), Ok(missing));
    let cancel = state::Command::Cancel(messages::api::StateCancelParams { object: 9 });
    let api::Command::Git(wire) = request(cancel.clone()) else { unreachable!() };
    assert_eq!(requested(wire), Ok(cancel));
}

/// New fields in a part's UDP value are skipped by an older reader, as they are in every generated protocol object.
#[test]
fn udp_values_skip_new_fields() {
    let (keys, values) = sets();
    let (object, state) = &values[0];
    let key = &keys[*object as usize];
    let update = messages::api::GitUpdate { object: *object, version: 1, state: Some(state.clone()), error: None };
    let mut bytes = GitValue { key: key.clone(), update: update.clone() }.encoded();
    messages::wire::sized(&mut bytes, |out| key.write(out));
    assert_eq!(GitValue::decode(&bytes), Some(GitValue { key: key.clone(), update }));
}

/// Desktop's required secondary name-status read must not silently turn unknown letters into modified files.
#[test]
fn e10_required_commit_letters_do_not_fabricate_modified_files() {
    let item = GitItem::Commit(GitCommit { require_letters: true, ..commit(MERGE, None) });
    let primary = header_record(&[PARENT]);
    let unavailable = GitResult { status: 1, output: "offline".into(), ..Default::default() };
    assert!(matches!(read(&item, &[primary.clone(), unavailable.clone(), GitResult::default()]),
        Read::Done(Some(GitState::Failure(ref failure))) if failure.message == "offline"),
        "a desktop detail cannot be complete when its required file letters are unavailable");
    assert!(matches!(parse::value(&item, &[primary, unavailable, GitResult::default()]),
        GitState::Failure(ref failure) if failure.message == "offline"));
    assert!(matches!(read(&item, &[header_record(&[PARENT]), GitResult { status: -1, ..Default::default() }, GitResult::default()]), Read::Again), "a stopped required read must be retried, never published as complete");
}

#[test]
fn e10_required_merge_letters_come_from_the_first_parent_read() {
    let item = GitItem::Commit(GitCommit { require_letters: true, ..commit(MERGE, None) });
    let primary = header_record(&[PARENT, NOTE]);
    let initial = GitResult { status: 1, output: "unused initial name-status read failed".into(), ..Default::default() };
    let Read::Run(next) = read(&item, &[primary.clone(), initial.clone(), GitResult::default()]) else {
        panic!("a merge requires first-parent letters, not the unused initial show read");
    };
    assert_eq!(next[0].0, ["diff", "--name-status", "-z", PARENT, MERGE]);
    let first_parent = GitResult { output: "A\0a.txt\0".into(), ..Default::default() };
    assert!(matches!(read(&item, &[primary, initial, GitResult::default(), first_parent]),
        Read::Done(Some(GitState::Commit(ref detail))) if detail.files[0].kind == messages::api::GitChangeKind::ADDED));
}

/// Upstream 0.1.10 testStatusLeavesOutGuardedFoldersOfAHomeRepository: a home repository's status leaves out the
/// folders macOS guards with a consent prompt, by excluded pathspecs, and its value names them; a project folder, a
/// repository opened inside a guarded folder and one under the guarded parents' own folder leave out what they hold.
#[test]
fn a_home_repositorys_status_leaves_out_its_guarded_folders() {
    let home = "/Users/ivan";
    let excluded: Vec<String> = ["Desktop", "Documents", "Downloads", "Library/CloudStorage", "Library/Containers",
        "Library/Group Containers", "Library/Mobile Documents", "Pictures/Photos Library.photoslibrary"].map(String::from).into();
    assert_eq!(unscanned(home, home), excluded);
    assert_eq!(unscanned("/System/Volumes/Data/Users/ivan", home), excluded, "the data volume's path is the same folder");
    let Read::Run(sent) = read_in(&GitItem::Status, &[], &excluded) else { panic!("a status starts with its runs") };
    let plain = runs(&GitItem::Status, 0).unwrap();
    let mut status = plain[0].0.clone();
    status.extend(["--", "."].map(String::from));
    status.extend(excluded.iter().map(|folder| format!(":(exclude){folder}")));
    assert_eq!(sent[0].0, status, "the excluding command is the one sent");
    assert_eq!(sent[1..], plain[1..], "the counts are as before");
    let ok = |output: &str| GitResult { status: 0, output: output.into(), truncated: false };
    let Read::Done(Some(GitState::Status(value))) = read_in(&GitItem::Status, &[ok("# branch.head main\0"), ok(""), ok("")], &excluded) else { panic!("a status value") };
    assert_eq!((value.branch.as_deref(), value.unscanned), (Some("main"), excluded));
    assert_eq!(unscanned(&format!("{home}/Library"), home), ["CloudStorage", "Containers", "Group Containers", "Mobile Documents"]);
    assert!(unscanned(&format!("{home}/Developer/api"), home).is_empty(), "a project folder");
    assert!(unscanned(&format!("{home}/Documents/notes"), home).is_empty(), "opened inside Documents");
    assert!(unscanned(&format!("{home}/Library/Containers/app"), home).is_empty(), "inside a guarded parent's child");
    let Read::Run(sent) = read_in(&GitItem::Status, &[], &[]) else { panic!() };
    assert_eq!(sent, plain, "nothing left out: the plain status");
}

/// A binary file's sizes are git's own last field of its stat line: a name that spells one before it, or a size past
/// a signed 64-bit one, gives none.
#[test]
fn a_binary_diffs_sizes_are_gits_own_and_in_range() {
    assert_eq!(crate::parse::diff_sizes(" logo.png | Bin 10 -> 20 bytes\n"), Some((10, 20)));
    assert_eq!(crate::parse::diff_sizes(" a | Bin 9223372036854775808 -> 1 b | Bin 3 -> 4 bytes\n"), Some((3, 4)));
    assert_eq!(crate::parse::diff_sizes(" a | Bin 9223372036854775808 -> 1 bytes\n"), None);
    assert_eq!(crate::parse::diff_sizes(" a | Bin 9223372036854775807 -> 1 bytes\n"), Some((i64::MAX as u64, 1)));
}

/// A commit is read with at most `PARENTS` parents and `REFS` refs, what a receiving helper takes.
#[test]
fn a_commit_is_read_with_bounded_parents_and_refs() {
    let hash = |n: usize| format!("{n:040x}");
    let parents = (1..=300).map(hash).collect::<Vec<_>>().join(" ");
    let refs = (0..5000).map(|n| format!("tag: v{n}")).collect::<Vec<_>>().join(", ");
    let record = format!("{}\x1f{parents}\x1fAuthor\x1fauthor@example.invalid\x1f1700000000\x1f{refs}\x1fSubject\x1fBody\0", hash(0));
    let commits = crate::parse::log(&record);
    assert_eq!(commits.len(), 1);
    assert_eq!((commits[0].parents.len(), commits[0].refs.len()), (crate::parse::PARENTS, crate::parse::REFS));
}

/// Many commits' sizes from one `show`: files and lines each, a binary a file without lines, an empty commit none; output
/// cut at the bound leaves its last commit out rather than count part of it.
#[test]
fn sizes_of_many_commits_come_from_one_run() {
    let item = sizes(&[NOTE, MERGE, PARENT]);
    assert_eq!(crate::runs(&item, 0).unwrap(), [(vec!["show", "--numstat", "--format=%x00%H", NOTE, MERGE, PARENT].into_iter().map(String::from).collect::<Vec<_>>(), 0)]);
    let output = format!("\0{NOTE}\n\n8\t2\ta.txt\n-\t-\tlogo.png\n\n\0{MERGE}\n\0{PARENT}\n\n1\t0\t\"odd\\tname\"\n");
    let read_sizes = |truncated| {
        let Read::Done(Some(GitState::Sizes(sizes))) = read(&item, &[GitResult { output: output.clone(), truncated, ..Default::default() }]) else { panic!("sizes") };
        sizes.commits.into_iter().map(|c| (c.hash, c.files, c.additions, c.deletions)).collect::<Vec<_>>()
    };
    let all = vec![(NOTE.to_string(), 2, 8, 2), (MERGE.to_string(), 0, 0, 0), (PARENT.to_string(), 1, 1, 0)];
    assert_eq!(read_sizes(false), all);
    assert_eq!(read_sizes(true), all[..2]);
}
