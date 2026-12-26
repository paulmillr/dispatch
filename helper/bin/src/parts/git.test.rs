use super::*;
use messages::api::{Envelope, EnvelopeCall, GitCommit, GitFilter, GitHistory, GitItem, GitItemPage};
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Real git on a repository of the test's own, with fixed names and dates (the same bytes every run) and no user or
/// system configuration.
fn real(root: &Path, args: &[&str]) -> std::process::Output {
    let stamp = "1760000000 +0000";
    let who = [("GIT_AUTHOR_NAME", "Ivan"), ("GIT_AUTHOR_EMAIL", "ivan@example.com"), ("GIT_AUTHOR_DATE", stamp), ("GIT_COMMITTER_NAME", "Ivan"), ("GIT_COMMITTER_EMAIL", "ivan@example.com"), ("GIT_COMMITTER_DATE", stamp)];
    let config = [("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_SYSTEM", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")];
    Command::new("git").arg("-C").arg(root).args(args).envs(who).envs(config).output().unwrap()
}

fn repository(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("dispatch-helper-{}-git-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    real(&root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("notes.txt"), "one\n").unwrap();
    real(&root, &["add", "notes.txt"]);
    real(&root, &["commit", "-q", "-m", "First note"]);
    root
}

/// The key's value as git itself gives it: its runs run directly, put together as helper/plugins/git reads them.
fn oracle(root: &Path, item: &GitItem) -> Option<GitState> {
    let mut done = Vec::new();
    for _ in 0..3 {
        match git::read(item, &done) {
            Read::Run(runs) => done.extend(runs.iter().map(|(args, _)| {
                let ran = real(root, &args.iter().map(String::as_str).collect::<Vec<_>>());
                let status = ran.status.code().unwrap_or(-1);
                let output = String::from_utf8(if status == 0 { ran.stdout } else { ran.stderr }).unwrap();
                GitResult { status, output, truncated: false }
            })),
            Read::Done(state) => return state,
            Read::Again => panic!("git stopped before it answered"),
            Read::At(..) => panic!("this repository's root has no symlinked spelling"),
        }
    }
    panic!("a read takes at most two steps")
}

/// The link as the app has it: the helper serving its end (`surface::local`, every part of `parts::all`), calls out,
/// envelopes back.
struct App {
    stream: UnixStream,
    buffer: Vec<u8>,
    updates: Vec<api::GitUpdate>,
    results: Vec<(u64, Outcome)>,
}

impl App {
    fn call(&mut self, call: u64, (part, command): (u16, u16), params: Vec<u8>) {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Call(EnvelopeCall { route: 0, call, part, command, params }).write(out));
        self.stream.write_all(&bytes).unwrap();
    }

    /// Reads until `done` holds for what came (git's updates in order, the results).
    fn until(&mut self, done: impl Fn(&[api::GitUpdate], &[(u64, Outcome)]) -> bool) {
        let mut chunk = vec![0; 1 << 16];
        for _ in 0.. {
            if done(&self.updates, &self.results) {
                return;
            }
            // The helper's git runs end with SIGCHLD in this process, which can interrupt the read.
            let n = match self.stream.read(&mut chunk) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                read => read.expect("the helper answers within 30 s"),
            };
            assert!(n > 0, "the link ended");
            self.buffer.extend(&chunk[..n]);
            for envelope in crate::surface::envelopes(&mut self.buffer).unwrap() {
                match envelope {
                    Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
                        Some(api::Notify::Git(notify::Git::State(update))) => self.updates.push(update),
                        _ => {}
                    },
                    Envelope::Result(r) => self.results.push((r.call, r.outcome)),
                    _ => {}
                }
            }
        }
    }
}

/// Keys opened on the link send their values, each what git itself says once the repository is still, and a value
/// only when it changed (a read can catch the repository mid-change: such a value goes out too, and is followed by
/// the settled one): an edit changes the status alone, a commit the status and the history; a commit's key is read
/// once; a key naming what git must not see is refused; a closed key sends nothing more.
#[test]
fn keys_opened_on_the_link_send_their_values_when_they_change() {
    if isolation::isolated() { return; }
    let root = repository("link");
    let (stream, helper) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let (input, output) = (std::fs::File::from(std::os::fd::OwnedFd::from(helper.try_clone().unwrap())), std::fs::File::from(std::os::fd::OwnedFd::from(helper)));
    let server = std::thread::spawn(move || crate::surface::local(input, output, crate::ssh::Provider::default(), crate::surface::Peer::App));
    let mut app = App { stream, buffer: Vec::new(), updates: Vec::new(), results: Vec::new() };
    let head = String::from_utf8(real(&root, &["rev-parse", "HEAD"]).stdout).unwrap().trim().to_string();
    let history = GitHistory { all: false, filter: GitFilter::Everything, tagged: false, tip: None };
    let items = [
        GitItem::Status,
        GitItem::Count(history.clone()),
        GitItem::Page(GitItemPage { history, index: 0 }),
        GitItem::Commit(GitCommit { hash: head, merge: None, ..Default::default() }),
    ];
    let open = |object: u32, item: &GitItem| api::GitOpenParams { object, key: api::GitKey { root: root.to_str().unwrap().into(), item: item.clone() } }.encoded();
    for (object, item) in (1..).zip(&items) {
        app.call(object.into(), (commands::GitOpen::PART, commands::GitOpen::ID), open(object, item));
    }
    app.call(9, (commands::GitOpen::PART, commands::GitOpen::ID), open(9, &GitItem::Commit(GitCommit { hash: "--output=x".into(), merge: None, ..Default::default() })));
    // Git's own answer for each key now; a commit's key is read once, so its refs (%D) stay as they were then (the
    // refs' own key has them now).
    let commit = oracle(&root, &items[3]);
    let now = || -> Vec<Option<GitState>> { (1..).zip(&items).map(|(o, item)| if o == 4 { commit.clone() } else { oracle(&root, item) }).collect() };
    let newest = |updates: &[api::GitUpdate]| -> Vec<Option<GitState>> {
        (1..=4).map(|o| updates.iter().rev().find(|u| u.object == o).and_then(|u| u.state.clone())).collect()
    };
    let mut settled = Vec::new();
    for change in [None, Some(&["edit"][..]), Some(&["commit", "-q", "-a", "-m", "Second note"][..])] {
        match change {
            Some(["edit"]) => std::fs::write(root.join("notes.txt"), "one\ntwo\n").unwrap(),
            Some(args) => drop(real(&root, args)),
            None => {}
        }
        let want = now();
        app.until(|updates, results| results.len() == 5 && newest(updates) == want);
        settled.push((1..=4).map(|o| app.updates.iter().filter(|u| u.object == o).count()).collect::<Vec<_>>());
    }
    let refused = app.results.iter().find(|(call, _)| *call == 9).map(|(_, outcome)| outcome.clone());
    assert_eq!(refused, Some(Outcome::Error("git object 9: its key names nothing git may be asked about".into())));
    app.call(10, (commands::GitClose::PART, commands::GitClose::ID), api::GitCloseParams { object: 1 }.encoded());
    app.call(11, (commands::GitClose::PART, commands::GitClose::ID), api::GitCloseParams { object: 1 }.encoded());
    app.until(|_, results| results.len() == 7);
    let closed = app.updates.len();
    std::fs::write(root.join("notes.txt"), "one\ntwo\nthree\n").unwrap();
    // A read period passes: the closed status sends nothing; nothing else changed.
    std::thread::sleep(std::time::Duration::from_millis(PERIOD + 500));
    app.call(12, (commands::GitClose::PART, commands::GitClose::ID), api::GitCloseParams { object: 2 }.encoded());
    app.until(|_, results| results.len() == 8);
    assert_eq!(app.updates.len(), closed);
    assert_eq!(app.results[5..], [(10, Outcome::Ok(Vec::new())), (11, Outcome::Error("git object 1 is not open".into())), (12, Outcome::Ok(Vec::new()))]);
    // Per object: versions 1, 2, ... in order, each value unlike the one before; the edit sent the status only, the
    // commit the status and the history, the commit's key one value.
    for o in 1..=4 {
        let sent: Vec<&api::GitUpdate> = app.updates.iter().filter(|u| u.object == o).collect();
        assert_eq!(sent.iter().map(|u| u.version).collect::<Vec<_>>(), (1..=sent.len() as u64).collect::<Vec<_>>());
        assert!(sent.windows(2).all(|w| w[0].state != w[1].state), "object {o} sent a value twice");
    }
    let grew = |at: usize| -> Vec<bool> { (0..4).map(|o| settled[at][o] > settled[at - 1][o]).collect() };
    assert_eq!((settled[0].clone(), grew(1), grew(2)), (vec![1, 1, 1, 1], vec![true, false, false, false], vec![true, true, true, false]));
    drop(app);
    server.join().unwrap().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

/// An object opened again under another key while its read runs: the old read's answers are dropped, and the
/// object's first value is the new key's, as git gives it.
#[test]
fn an_object_opened_again_takes_only_its_new_keys_answers() {
    if isolation::isolated() { return; }
    let root = repository("again");
    let mut part = Git::new(Helper::fixture(false)).unwrap();
    let mut out = Out::default();
    let open = |item: GitItem| api::GitOpenParams { object: 1, key: api::GitKey { root: root.to_str().unwrap().into(), item } }.encoded();
    part.call(1, commands::GitOpen::ID, &open(GitItem::Status), 0, &mut out);
    part.step(0, &[], &mut out).unwrap();
    assert_eq!(part.calls.len(), 3, "the status read's runs are out");
    part.call(2, commands::GitOpen::ID, &open(GitItem::Branches), 0, &mut out);
    let updates = |out: &Out| -> Vec<api::GitUpdate> {
        out.envelopes.iter().filter_map(|e| match e {
            Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
                api::Notify::Git(notify::Git::State(u)) => Some(u),
                _ => None,
            },
            _ => None,
        }).collect()
    };
    for _ in 0..3_000 {
        part.step(0, &[], &mut out).unwrap();
        if !updates(&out).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let branches = oracle(&root, &GitItem::Branches);
    assert_eq!(updates(&out), [api::GitUpdate { object: 1, version: 1, state: branches, error: None }]);
    std::fs::remove_dir_all(&root).unwrap();
}

/// The space-header branch moves to git: nested and unborn branches, relative worktrees, detached HEAD and invalid
/// metadata use the existing files.branch reader (SpaceBranchTests), without any git command.
#[test]
fn branches_are_read_from_head_instead_of_running_git() {
    if isolation::isolated() { return; }
    let root = std::env::temp_dir().join(format!("dispatch-helper-{}-git-head", std::process::id()));
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::create_dir_all(root.join("Sources/Nested")).unwrap();
    std::fs::create_dir_all(root.join("checkout")).unwrap();
    std::fs::create_dir_all(root.join("metadata/worktrees/topic")).unwrap();
    std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/feature/sidebar\n").unwrap();
    std::fs::write(root.join("checkout/.git"), "gitdir: ../metadata/worktrees/topic\n").unwrap();
    std::fs::write(root.join("metadata/worktrees/topic/HEAD"), "ref: refs/heads/topic\n").unwrap();
    let mut part = Git::new(Helper::fixture(false)).unwrap();
    let mut out = Out::default();
    let cases = [(root.join("Sources/Nested"), Some("feature/sidebar")), (root.join("checkout"), Some("topic"))];
    for (id, (path, branch)) in (1u32..).zip(cases) {
        part.call(u64::from(id), commands::GitOpen::ID, &api::GitOpenParams { object: id, key: GitKey { root: path.as_os_str().as_encoded_bytes().to_vec(), item: GitItem::Branch } }.encoded(), 0, &mut out);
        for _ in 0..3_000 {
            part.step(0, &[], &mut out).unwrap();
            if part.objects[&id].sent.is_some() { break }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(part.objects[&id].sent, Some((Some(GitState::Branch(api::GitStateBranch { branch: branch.map(Into::into) })), None)));
    }
    std::fs::write(root.join("metadata/worktrees/topic/HEAD"), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n").unwrap();
    for _ in 0..3_000 {
        part.step(PERIOD, &[], &mut out).unwrap();
        if part.objects[&2].version == 2 { break }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(part.objects[&2].sent, Some((Some(GitState::Branch(api::GitStateBranch { branch: None })), None)));
    assert_eq!(part.objects[&1].version, 1, "an unchanged HEAD sends no update");
    part.end(PERIOD);
    std::fs::remove_dir_all(root).unwrap();
}

/// A refused run ends all slots of that read. Otherwise even a busy response leaves the object waiting forever,
/// despite its scheduled retry; a later response from that read must not publish anything.
#[test]
fn an_error_retires_all_waiting_runs_and_allows_the_next_read() {
    if isolation::isolated() { return; }
    let root = repository("busy");
    let mut part = Git::new(Helper::fixture(false)).unwrap();
    let mut out = Out::default();
    part.call(1, commands::GitOpen::ID, &api::GitOpenParams { object: 1, key: GitKey { root: root.as_os_str().as_encoded_bytes().to_vec(), item: GitItem::Status } }.encoded(), 0, &mut out);
    part.step(0, &[], &mut out).unwrap();
    let call = *part.calls.keys().next().unwrap();
    let busy = Err(native::Error { code: "busy", message: "too many git commands".into() });
    part.answered(native::Event { call, result: busy }, 0, &mut out).unwrap();
    let object = &part.objects[&1];
    assert_eq!((part.calls.len(), object.done.len(), object.waiting.len(), object.next, object.sent.clone(), part.deadline(0)), (0, 0, 0, Some((0, PERIOD)), None, Some(PERIOD)));
    part.step(PERIOD, &[], &mut out).unwrap();
    assert_eq!(part.calls.len(), 3);
    part.end(PERIOD);
    std::fs::remove_dir_all(root).unwrap();
}

/// The app distinguishes a host without git from git's own failed exit. Its typed code must survive the part;
/// otherwise the loader keeps treating an unavailable feature as a transient failure on every tick.
#[test]
fn a_native_refusal_keeps_its_code_and_message() {
    if isolation::isolated() { return; }
    for code in ["unsupported", "permission_denied", "cancelled"] {
        let root = repository(code);
        let mut part = Git::new(Helper::fixture(false)).unwrap();
        let mut out = Out::default();
        part.call(1, commands::GitOpen::ID, &api::GitOpenParams { object: 1, key: GitKey { root: root.as_os_str().as_encoded_bytes().to_vec(), item: GitItem::Repository } }.encoded(), 0, &mut out);
        part.step(0, &[], &mut out).unwrap();
        let call = *part.calls.keys().next().unwrap();
        let error = Err(native::Error { code, message: "The host could not run git".into() });
        part.answered(native::Event { call, result: error }, 0, &mut out).unwrap();
        assert_eq!(part.objects[&1].sent, Some((Some(GitState::Failure(api::GitFailure {
            kind: api::GitFailureKind::FAILED, message: "The host could not run git".into(), code: Some(code.into()),
        })), None)));
        part.end(0);
        std::fs::remove_dir_all(root).unwrap();
    }
}


/// An object the sender no longer has is answered explicitly, so a receiver stops asking for a lost first push.
#[test]
fn udp_missing_objects_are_gone() {
    if isolation::isolated() { return; }
    let mut part = Git::new(Helper::fixture(false)).unwrap();
    let mut out = Out::default();
    out.peer = crate::surface::Peer::Udp;
    part.call(3, commands::GitHave::ID, &api::StateHaveParams { object: 123, ..Default::default() }.encoded(), 0, &mut out);
    let notify = api::Notify::Git(notify::Git::Gone(api::StateGone { object: 123, version: 1 }));
    let (part, id) = notify.id();
    assert_eq!(out.envelopes, [
        Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }),
        Envelope::Result(api::EnvelopeResult { route: 0, call: 3, outcome: Outcome::Ok(Vec::new()) }),
    ]);
}

fn packet(route: u64, value: notify::Git) -> Envelope {
    let value = api::Notify::Git(value);
    let (part, notify) = value.id();
    Envelope::Notify(api::EnvelopeNotify { route, part, notify, data: value.encoded() })
}

fn remote(part: &mut Git, route: u64, object: u32, key: &GitKey, now: u64) {
    let call = Envelope::Call(EnvelopeCall { route, call: 1, part: PART, command: commands::GitOpen::ID, params: api::GitOpenParams { object, key: key.clone() }.encoded() });
    assert_eq!(part.relay(call.clone(), now, &mut Out::default()), Some(call));
}

fn publish(part: &mut Git, object: u32, key: &GitKey, value: GitState, peer: crate::surface::Peer, now: u64) -> Vec<Envelope> {
    let mut out = Out::default();
    out.peer = peer;
    part.call(1, commands::GitOpen::ID, &api::GitOpenParams { object, key: key.clone() }.encoded(), now, &mut out);
    out.envelopes.clear();
    part.finish(object, Some((Some(value), None)), now, &mut out);
    // Drive only the transfer clock here; the real git re-read cadence has its own link test above.
    part.objects.get_mut(&object).unwrap().next = None;
    out.envelopes
}

/// Route zero exposes the receiver's own calls in Out.envelopes, so this exchange tests the actual emitted commands.
fn receiver(part: &mut Git, object: u32, key: &GitKey) {
    remote(part, 1, object, key, 0);
    let host = part.hosts.hosts.remove(&(1, object)).unwrap();
    part.hosts.hosts.insert((0, object), host);
}

fn exchange(sender: &mut Git, parent: &mut Git, pieces: Vec<Envelope>, now: u64, out: &mut Out) -> (Vec<Envelope>, Vec<Envelope>) {
    let shown = pieces.into_iter().flat_map(|p| parent.heard(0, p, now, out)).collect();
    let mut answer = Out::default();
    answer.peer = crate::surface::Peer::Udp;
    for call in std::mem::take(&mut out.envelopes) {
        let Envelope::Call(call) = call else { panic!("the receiver only sends commands") };
        sender.call(call.call, call.command, &call.params, now, &mut answer);
    }
    (shown, answer.envelopes)
}

fn receive(part: &mut Git, route: u64, pieces: Vec<Envelope>, now: u64) -> Vec<Envelope> {
    let mut out = Out::default();
    pieces.into_iter().flat_map(|mut p| {
        if let Envelope::Notify(n) = &mut p { n.route = route }
        part.heard(route, p, now, &mut out)
    }).collect()
}

/// Whole app/SSH values stay whole. UDP sends the same recorded git answer under its key, in chunks; recovery
/// handles every single lost piece and a push lost whole. A newer value replaces one still incomplete, on each route.
#[test]
fn udp_values_are_rebuilt_and_recovered_under_their_routes() {
    if isolation::isolated() { return; }
    use crate::surface::Peer;
    let root = repository("udp");
    for i in 0..120 { std::fs::write(root.join(format!("untracked-{i:03}.txt")), "note\n").unwrap() }
    let key = GitKey { root: root.as_os_str().as_encoded_bytes().to_vec(), item: GitItem::Status };
    let value = oracle(&root, &key.item).unwrap();
    let mut sender = Git::new(Helper::fixture(false)).unwrap();
    let mut parent = Git::new(Helper::fixture(false)).unwrap();
    let mut calls = Out::default();
    let object = 19;
    let update = api::GitUpdate { object, version: 1, state: Some(value.clone()), error: None };
    for peer in [Peer::App, Peer::Ssh] {
        assert_eq!(publish(&mut sender, object, &key, value.clone(), peer, 0), [packet(0, notify::Git::State(update.clone()))]);
    }
    let pieces = publish(&mut sender, object, &key, value.clone(), Peer::Udp, 0);
    assert!(pieces.len() > 2);
    for p in &pieces {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| p.write(out));
        assert!(bytes.len() + 28 <= git::state::DATAGRAM);
    }
    for lost in 0..=pieces.len() + 1 {
        let pieces = publish(&mut sender, object, &key, value.clone(), Peer::Udp, 0);
        parent.end(0);
        receiver(&mut parent, object, &key);
        assert_eq!(parent.deadline(0), None, "the receiver has no recovery timer");
        let mut down: Vec<_> = pieces.iter().enumerate().filter(|(i, _)| lost != pieces.len() && *i != lost).map(|(_, p)| p.clone()).collect();
        down.reverse();
        let mut shown = Vec::new();
        for round in 0..100 {
            let now = round * 1_000;
            let mut out = Out::default(); out.peer = Peer::Udp;
            sender.step(now, &[], &mut out).unwrap();
            down.extend(out.envelopes);
            let (updates, next) = exchange(&mut sender, &mut parent, down, now, &mut calls);
            shown.extend(updates);
            down = next;
            if sender.deadline(now).is_none() && down.is_empty() { break }
        }
        assert_eq!(shown, [packet(0, notify::Git::State(update.clone()))], "lost piece {lost}");
        assert_eq!((sender.deadline(100_000), parent.deadline(100_000), parent.hosts.requests.len(), down), (None, None, 0, vec![]));
    }
    // The new root supersedes an incomplete value; a late old chunk cannot complete the wrong update under it.
    parent.end(0);
    receiver(&mut parent, object, &key);
    assert_eq!(receive(&mut parent, 0, pieces[..pieces.len() - 1].to_vec(), 0), []);
    std::fs::write(root.join("notes.txt"), "one\ntwo\n").unwrap();
    let latest = oracle(&root, &key.item).unwrap();
    let mut out = Out::default(); out.peer = Peer::Udp;
    sender.finish(object, Some((Some(latest.clone()), None)), 0, &mut out);
    sender.objects.get_mut(&object).unwrap().next = None;
    let first = out.envelopes.remove(0);
    let incoming = [vec![first, pieces.last().unwrap().clone()], out.envelopes.into_iter().rev().collect()].concat();
    let mut shown = Vec::new();
    let mut down = incoming;
    for round in 0..100 {
        let now = round * 1_000;
        let mut out = Out::default(); out.peer = Peer::Udp;
        sender.step(now, &[], &mut out).unwrap();
        down.extend(out.envelopes);
        let (updates, next) = exchange(&mut sender, &mut parent, down, now, &mut calls);
        shown.extend(updates);
        down = next;
        if sender.deadline(now).is_none() && down.is_empty() { break }
    }
    assert_eq!(shown, [packet(0, notify::Git::State(api::GitUpdate { object, version: 2, state: Some(latest), error: None }))]);
    // Two host routes carry this same object independently; closing one leaves the other alone.
    for route in [500, 501] {
        remote(&mut parent, route, object, &key, 0);
        assert_eq!(receive(&mut parent, route, pieces.clone(), 0), [packet(route, notify::Git::State(update.clone()))]);
    }
    parent.relay(Envelope::Call(EnvelopeCall { route: 500, call: 2, part: PART, command: commands::GitClose::ID, params: api::GitCloseParams { object }.encoded() }), 0, &mut Out::default());
    assert_eq!(receive(&mut parent, 500, pieces.clone(), 0), []);
    assert!(parent.hosts.hosts.contains_key(&(501, object)));
    std::fs::remove_dir_all(root).unwrap();
}

/// The sender's resend discovers an update whose push was lost whole. On reopening,
/// late packets still name the old key; they never become the new key's value, and old versions cannot pin it stale.
#[test]
fn udp_reopen_and_a_wholly_lost_update_keep_only_the_current_key() {
    if isolation::isolated() { return; }
    use crate::surface::Peer;
    let root = repository("udp-reopen");
    let status = GitKey { root: root.as_os_str().as_encoded_bytes().to_vec(), item: GitItem::Status };
    let branches = GitKey { item: GitItem::Branches, ..status.clone() };
    let mut sender = Git::new(Helper::fixture(false)).unwrap();
    let mut parent = Git::new(Helper::fixture(false)).unwrap();
    let mut calls = Out::default();
    let first = oracle(&root, &status.item).unwrap();
    let old = publish(&mut sender, 1, &status, first.clone(), Peer::Udp, 0);
    receiver(&mut parent, 1, &status);
    let (shown, down) = exchange(&mut sender, &mut parent, old.clone(), 0, &mut calls);
    assert_eq!(shown, [packet(0, notify::Git::State(api::GitUpdate { object: 1, version: 1, state: Some(first), error: None }))]);
    assert_eq!(exchange(&mut sender, &mut parent, down, 0, &mut calls), (vec![], vec![]));
    std::fs::write(root.join("notes.txt"), "one\ntwo\n").unwrap();
    let second = oracle(&root, &status.item).unwrap();
    let mut dropped = Out::default();
    dropped.peer = Peer::Udp;
    sender.finish(1, Some((Some(second.clone()), None)), PERIOD, &mut dropped);
    sender.objects.get_mut(&1).unwrap().next = None;
    let mut shown = Vec::new();
    let mut down = Vec::new();
    for round in 1..100 {
        let now = PERIOD + round * 1_000;
        let mut out = Out::default(); out.peer = Peer::Udp;
        sender.step(now, &[], &mut out).unwrap();
        down.extend(out.envelopes);
        let (updates, next) = exchange(&mut sender, &mut parent, down, now, &mut calls);
        shown.extend(updates);
        down = next;
        if sender.deadline(now).is_none() && down.is_empty() { break }
    }
    assert_eq!(shown, [packet(0, notify::Git::State(api::GitUpdate { object: 1, version: 2, state: Some(second), error: None }))]);
    remote(&mut parent, 8, 1, &branches, PERIOD * 101);
    let expected = oracle(&root, &branches.item).unwrap();
    let new = publish(&mut sender, 1, &branches, expected.clone(), Peer::Udp, PERIOD * 101);
    assert_eq!(receive(&mut parent, 8, old.clone(), PERIOD * 101), []);
    let mut reversed = new.clone(); reversed.reverse();
    assert_eq!(receive(&mut parent, 8, reversed, PERIOD * 101), [packet(8, notify::Git::State(api::GitUpdate { object: 1, version: 1, state: Some(expected), error: None }))]);
    assert_eq!(receive(&mut parent, 8, [old, new].concat(), PERIOD * 102), []);
    std::fs::remove_dir_all(root).unwrap();
}

/// Replies follow arrivals, never a receiver timer; their results are private and failures retire the receiver.
/// A whole SSH value needs no reply.
#[test]
fn udp_replies_stop_with_their_subscription() {
    if isolation::isolated() { return; }
    let mut parent = Git::new(Helper::fixture(false)).unwrap();
    let key = GitKey { root: b"/repo".to_vec(), item: GitItem::Status };
    remote(&mut parent, 3, 9, &key, 0);
    assert_eq!(parent.deadline(0), None);
    let mut out = Out::default();
    parent.step(PERIOD, &[], &mut out).unwrap();
    assert_eq!(parent.hosts.requests.len(), 0);
    let mut sender = Git::new(Helper::fixture(false)).unwrap();
    let pieces = publish(&mut sender, 9, &key, GitState::Branch(api::GitStateBranch { branch: Some("main".into()) }), crate::surface::Peer::Udp, 0);
    assert_eq!(receive(&mut parent, 3, pieces, 0).len(), 1);
    assert_eq!(parent.hosts.requests.len(), 2, "the root's have and completion's ack");
    assert_eq!(parent.deadline(PERIOD), None);
    parent.step(PERIOD * 100, &[], &mut out).unwrap();
    assert_eq!(parent.hosts.requests.len(), 2);
    let call = *parent.hosts.requests.keys().next().unwrap();
    assert_eq!(parent.heard(3, Envelope::Result(api::EnvelopeResult { route: 3, call, outcome: Outcome::Error("lost".into()) }), PERIOD * 100, &mut out), []);
    assert_eq!((parent.hosts.requests.len(), parent.hosts.hosts.len(), parent.deadline(PERIOD * 100)), (0, 0, None));
    remote(&mut parent, 3, 9, &key, PERIOD * 101);
    let whole = packet(3, notify::Git::State(api::GitUpdate { object: 9, version: 1, state: None, error: Some("not available".into()) }));
    assert_eq!(parent.heard(3, whole.clone(), PERIOD * 101, &mut out), [whole]);
    assert_eq!(parent.deadline(PERIOD * 102), None);
    parent.end(PERIOD * 103);
    assert_eq!((parent.hosts.requests.len(), parent.hosts.hosts.len()), (0, 0));
}

/// A stream-head have must not duplicate the chunks already on the way. A lost completion ack makes only the root
/// repeat; its reply acknowledges the value without publishing it twice, and the sender then stays quiet.
#[test]
fn udp_ack_stops_resends_and_a_lost_ack_repeats_only_the_root() {
    if isolation::isolated() { return; }
    use crate::surface::Peer;
    let key = GitKey { root: b"/repo".to_vec(), item: GitItem::Branch };
    let value = GitState::Branch(api::GitStateBranch { branch: Some("main".into()) });
    let mut sender = Git::new(Helper::fixture(false)).unwrap();
    let mut parent = Git::new(Helper::fixture(false)).unwrap();
    let mut calls = Out::default();
    let pieces = publish(&mut sender, 1, &key, value.clone(), Peer::Udp, 0);
    receiver(&mut parent, 1, &key);
    let (shown, answer) = exchange(&mut sender, &mut parent, pieces[..1].to_vec(), 0, &mut calls);
    assert_eq!((shown, answer.iter().filter(|p| matches!(p, Envelope::Notify(_))).count()), (vec![], 0));
    // Drop the ack emitted by completing; the sender's clock must recover it without a receiver timer.
    assert_eq!(receive(&mut parent, 0, [pieces[1..].to_vec(), answer].concat(), 0), [packet(0, notify::Git::State(api::GitUpdate { object: 1, version: 1, state: Some(value), error: None }))]);
    assert_eq!((sender.deadline(0), parent.deadline(0)), (Some(1_000), None));
    let mut out = Out::default(); out.peer = Peer::Udp;
    sender.step(1_000, &[], &mut out).unwrap();
    assert_eq!(out.envelopes, pieces[..1]);
    let (shown, answer) = exchange(&mut sender, &mut parent, out.envelopes, 1_000, &mut calls);
    assert_eq!(shown, []);
    assert!(answer.iter().all(|p| matches!(p, Envelope::Result(_))));
    assert_eq!(sender.deadline(1_000), None);
    assert_eq!(exchange(&mut sender, &mut parent, answer, 1_000, &mut calls), (vec![], vec![]));
    let mut out = Out::default(); out.peer = Peer::Udp;
    sender.step(1_000_000, &[], &mut out).unwrap();
    parent.step(1_000_000, &[], &mut out).unwrap();
    assert_eq!(out.envelopes, []);
}

/// Cancel stops this value's queued transfer and future pushes until asked again; the latest read is still kept.
#[test]
fn udp_cancel_keeps_only_the_latest_value_for_a_later_have() {
    if isolation::isolated() { return; }
    use crate::surface::Peer;
    let key = GitKey { root: b"/repo".to_vec(), item: GitItem::Branch };
    let value = GitState::Branch(api::GitStateBranch { branch: Some("main".into()) });
    let mut sender = Git::new(Helper::fixture(false)).unwrap();
    let mut out = Out::default(); out.peer = Peer::Udp;
    out.envelopes = publish(&mut sender, 1, &key, value, Peer::Udp, 0);
    sender.call(2, commands::GitCancel::ID, &api::StateCancelParams { object: 1 }.encoded(), 0, &mut out);
    assert_eq!(out.envelopes, [Envelope::Result(api::EnvelopeResult { route: 0, call: 2, outcome: Outcome::Ok(Vec::new()) })]);
    out.envelopes.clear();
    sender.finish(1, Some((None, Some("not available".into()))), PERIOD, &mut out);
    sender.objects.get_mut(&1).unwrap().next = None;
    assert_eq!(out.envelopes, []);
    assert_eq!(sender.deadline(PERIOD), None);
    sender.call(3, commands::GitHave::ID, &api::StateHaveParams { object: 1, ..Default::default() }.encoded(), PERIOD, &mut out);
    let mut parent = Git::new(Helper::fixture(false)).unwrap();
    remote(&mut parent, 8, 1, &key, 0);
    assert_eq!(receive(&mut parent, 8, out.envelopes, PERIOD), [packet(8, notify::Git::State(api::GitUpdate { object: 1, version: 2, state: None, error: Some("not available".into()) }))]);
}

/// A caller's remote cancel must not be undone by automatic have, nor by late pieces; an explicit have resumes it.
#[test]
fn udp_remote_cancel_waits_for_an_explicit_resume() {
    if isolation::isolated() { return; }
    let key = GitKey { root: b"/repo".to_vec(), item: GitItem::Branch };
    let value = GitState::Branch(api::GitStateBranch { branch: Some("main".into()) });
    let mut sender = Git::new(Helper::fixture(false)).unwrap();
    let pieces = publish(&mut sender, 3, &key, value.clone(), crate::surface::Peer::Udp, 0);
    let mut parent = Git::new(Helper::fixture(false)).unwrap();
    remote(&mut parent, 6, 3, &key, 0);
    let call = |command, params| Envelope::Call(EnvelopeCall { route: 6, call: 2, part: PART, command, params });
    parent.relay(call(commands::GitCancel::ID, api::StateCancelParams { object: 3 }.encoded()), 0, &mut Out::default());
    assert_eq!(receive(&mut parent, 6, pieces.clone(), PERIOD), []);
    assert_eq!(parent.deadline(PERIOD * 2), None);
    parent.relay(call(commands::GitHave::ID, api::StateHaveParams { object: 3, ..Default::default() }.encoded()), PERIOD * 2, &mut Out::default());
    assert_eq!(receive(&mut parent, 6, pieces, PERIOD * 2), [packet(6, notify::Git::State(api::GitUpdate { object: 3, version: 1, state: Some(value), error: None }))]);
}

/// A provider that keeps namespaces below a dispatch prefix (the app's Git fixture: `local --fixture-io`) maps a
/// repository's folder into its namespace and back. A replay has no such provider: the prefix it kept on the tape maps
/// the same paths there (GitLoadingTests testASlowDiffShowsLoadingOnlyAfterTheDelay: replayed unmapped, a fixture
/// folder was not its own repository root and the replay asked Git again); a provider that keeps none keeps nothing.
#[cfg(feature = "capture")]
#[test]
fn a_providers_namespaces_are_kept_on_the_tape_for_its_replay() {
    use std::{os::fd::RawFd, path::{Path, PathBuf}, sync::Arc};
    struct Fixture(PathBuf);
    impl source::Io for Fixture {
        fn namespaces(&self) -> Option<&Path> { Some(&self.0) }
        fn call(&self, _: &Path, _: &str, _: &[u8], _: RawFd, live: Box<dyn FnOnce() -> std::io::Result<Vec<u8>> + '_>) -> std::io::Result<Vec<u8>> { live() }
    }
    let folder = Path::new("/dispatch-fixture/git/1/Users/sam/api");
    let mapped = |source: &dyn source::Io| (source.logical(folder), source.physical(folder, Path::new("/Users/sam")));
    let expected = (PathBuf::from("/Users/sam/api"), PathBuf::from("/dispatch-fixture/git/1/Users/sam"));
    let (live, plain) = (crate::tape::Tape::record(), crate::tape::Tape::record());
    let kept = source::taped(&live, Arc::new(Fixture("/dispatch-fixture/git".into()))).unwrap();
    source::taped(&plain, Arc::new(source::Native)).unwrap();
    let (rows, none) = (live.take(), plain.take());
    let replay = crate::tape::Tape::replay(rows.iter().cloned().map(|row| (0, row)).collect());
    let replayed = source::taped(&replay, Arc::new(source::Native)).unwrap();
    let unmapped = source::taped(&crate::tape::Tape::replay(Vec::new()), Arc::new(source::Native)).unwrap();
    assert_eq!((mapped(&*kept), mapped(&*replayed), rows.len(), none.len()), (expected.clone(), expected, 1, 0));
    assert_eq!(mapped(&*unmapped), (folder.to_path_buf(), PathBuf::from("/Users/sam")));
}

/// 019 git.test.rs:202-204: tag-only history uses decorations, not every branch tip.
#[test]
fn tagged_history_reads_only_commits_decorated_by_tags() {
    if isolation::isolated() { return; }
    let root = repository("tagged");
    assert!(real(&root, &["tag", "v1"]).status.success());
    std::fs::write(root.join("notes.txt"), "one\ntwo\n").unwrap();
    assert!(real(&root, &["commit", "-q", "-a", "-m", "Untagged tip"]).status.success());
    let history = GitHistory { all: true, filter: GitFilter::Everything, tagged: true, tip: None };
    let (stream, helper) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let (input, output) = (std::fs::File::from(std::os::fd::OwnedFd::from(helper.try_clone().unwrap())), std::fs::File::from(std::os::fd::OwnedFd::from(helper)));
    let server = std::thread::spawn(move || crate::surface::local(input, output, crate::ssh::Provider::default(), crate::surface::Peer::App));
    let mut app = App { stream, buffer: Vec::new(), updates: Vec::new(), results: Vec::new() };
    let item = GitItem::Page(GitItemPage { history, index: 0 });
    app.call(1, (commands::GitOpen::PART, commands::GitOpen::ID), api::GitOpenParams { object: 1, key: api::GitKey { root: root.to_str().unwrap().into(), item } }.encoded());
    app.until(|updates, results| !results.is_empty() && updates.iter().any(|u|u.object == 1 && u.state.is_some()));
    let state = app.updates.iter().rev().find_map(|u|u.state.as_ref()).unwrap();
    let GitState::Page(page) = state else { panic!("expected tagged history, got {state:?}") };
    assert_eq!(page.commits.len(), 1, "untagged branch tip is not a tag");
    assert!(format!("{:?}", page.commits[0]).contains("First note"));
    drop(app);
    server.join().unwrap().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn reduce_with_inflight_call_does_not_panic_on_late_answer() {
    let root = repository("reduce-no-panic");
    let mut part = Git::new(Helper::fixture(false)).unwrap();
    let mut out = Out::default();
    part.call(1, commands::GitOpen::ID, &api::GitOpenParams {
        object: 1,
        key: GitKey { root: root.as_os_str().as_encoded_bytes().to_vec(), item: GitItem::Repository },
    }.encoded(), 0, &mut out);
    part.step(0, &[], &mut out).unwrap();
    let call = *part.calls.keys().next().unwrap();
    // Revoke git capability while the native call is in flight.
    let removed = [api::permission_capability_names::GIT_READ.to_string()];
    assert!(part.reduce(0, &removed, crate::parts::Reduction::Cancel, 0, &mut out).unwrap());
    assert!(part.objects.is_empty());
    // A late answer or finish for the closed object must be ignored safely without panicking.
    part.answered(native::Event { call, result: Err(native::Error { code: "cancelled", message: "revoked".into() }) }, 1, &mut out).unwrap();
    part.finish(1, None, 2, &mut out);
    part.end(2);
    std::fs::remove_dir_all(root).unwrap();
}

/// A host's replicas and recovery calls are kept by its route only while it lasts (`route_ended`): another route's
/// stay. Route numbers are never used again, so a kept one would stay for the helper's life.
#[test]
fn a_hosts_replicas_and_calls_go_with_its_route() {
    let mut part = Git::new(Helper::fixture(false)).unwrap();
    let key = GitKey { root: b"/work/repository".to_vec(), item: GitItem::Branch };
    for (route, call) in [(500, 1), (501, 2)] {
        part.relay(Envelope::Call(EnvelopeCall { route, call, part: PART, command: commands::GitOpen::ID,
            params: api::GitOpenParams { object: 7, key: key.clone() }.encoded() }), 0, &mut Out::default());
        part.hosts.requests.insert(call + 10, (route, 7));
    }
    part.route_ended(500);
    assert_eq!(part.hosts.hosts.keys().copied().collect::<Vec<_>>(), vec![(501, 7)]);
    assert_eq!(part.hosts.requests.values().copied().collect::<Vec<_>>(), vec![(501, 7)]);
}
