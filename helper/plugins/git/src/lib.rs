//! The git part (README.md): everything the app reads from git, each named by a `GitKey` (the git part's protocol
//! types, messages/api/1.json). A key's value is a typed `GitState`: `read` runs the app's old queries (`runs`) and
//! assembles their answers with its old readers (`parse`), so the app sees no command output. Lists, a change's diff and history pages take the
//! newest results; a commit and its files are fixed by the commit's hash: read once, kept. Pure: the helper's git part
//! (helper/bin parts/git.rs) runs git and sends each value whole when it changed.

use messages::api::{self, notify, command};
pub mod parse;
/// The helper syncs this part's UDP values with this shared library; it sends and rebuilds its own notifications.
pub use state;

pub use messages::api::{
    GitCommit, GitCommitFile, GitFilter, GitFilterAuthor, GitFilterMessage, GitHistory, GitItem, GitItemChange, GitItemPage,
    GitItemSignature, GitKey, GitPaths, GitState, GitValue,
};

/// A command's internal answer. Raw git text never crosses the git part's protocol boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitResult {
    pub status: i32,
    pub output: String,
    pub truncated: bool,
}

/// Commits a history page holds (the app's page).
pub const PAGE: u64 = 200;
/// The log record (GitQueries.format): hash, parents, author, email, author date (unix), decorations, subject, body.
const FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%s%x1f%b%x00";
/// A ref, its commit, `*` when HEAD names it, and the commit an annotated tag peels to.
const REFS: &str = "--format=%(refname)%09%(objectname)%09%(HEAD)%09%(*objectname)";
/// The most a status or its counts print (the app's bound; 0 is the helper's default elsewhere).
const STATUS: u64 = 8 << 20;
/// Context lines that make a file's diff one hunk holding all of it: the largest file the app shows whole.
const SOURCE: u64 = 2_000_000;

/// One git run: the arguments after `git`, and the most output the helper keeps (0: its default).
pub type Run = (Vec<String>, u64);

/// What a commit holds is fixed by its hash: the sender reads it once, the receiver keeps it and never asks again. Its
/// refs (`%D` in a commit's record) are those it had then: the branches key has them now.
pub fn fixed(item: &GitItem) -> bool {
    matches!(item, GitItem::Commit(_) | GitItem::File(_) | GitItem::Source(_) | GitItem::Signature(_))
}

/// The runs of the item, as the helper runs them (`read` puts their results together); `count` is the history's commit
/// count (pages only). None: a hash, path or page git must not be asked about, or an item a newer peer knows (the key
/// comes from the other side).
pub fn runs(item: &GitItem, count: u64) -> Option<Vec<Run>> {
    let whole = format!("-U{SOURCE}");
    Some(match item {
        GitItem::Branch => vec![],
        GitItem::Repository => vec![run(&["rev-parse", "--show-toplevel"], &[], 0)],
        // `--ignored=matching`, not `--ignored` (traditional): traditional walks every file of each ignored folder to
        // show it whole (a checkout whose ignored build output held 120 GB took 11-17 s, and every git read on the
        // host waited behind it); matching lists a folder an ignore rule names without entering it (0.04 s). The
        // ignored paths only dim Files' rows (`GitMarks`), never the uncommitted changes. Needs git 2.16.
        GitItem::Status => vec![
            run(&["status", "--porcelain=v2", "--branch", "-z", "--ignored=matching", "--untracked-files=normal"], &[], STATUS),
            run(&["diff", "--numstat", "-z"], &[], STATUS),
            run(&["diff", "--cached", "--numstat", "-z"], &[], STATUS),
        ],
        GitItem::Branches => vec![run(&["for-each-ref", REFS, "refs/heads", "refs/remotes", "refs/tags"], &[], 0), run(&["rev-parse", "--verify", "HEAD"], &[], 0)],
        // `rev-list --count` prints the count, but the helper's git runner allows only what the app ran: one byte and a
        // newline per commit, counted by `read`.
        GitItem::Count(history) => vec![run(&["log", "--format=%x00"], &scope(history)?, STATUS)],
        GitItem::Page(GitItemPage { history, index }) => {
            let start = u64::from(*index) * PAGE;
            let end = count.min(start + PAGE);
            (start < count).then_some(())?;
            let range = vec!["-n".into(), (end - start).to_string(), format!("--skip={}", count - end)];
            let (log, raw) = (run(&[FORMAT, "--date=unix"], &[], 0).0, run(&["--pretty=raw"], &[], 0).0);
            let filter = scope(history)?;
            vec![run(&["log"], &[range.clone(), log, filter.clone()].concat(), 0), run(&["log"], &[range, raw, filter].concat(), 0)]
        }
        GitItem::Commit(commit) => vec![
            run(&["show", "--numstat", "-z", FORMAT], &[hash(&commit.hash)?], 0),
            against(commit, &["--name-status", "-z", FORMAT], &["--name-status", "-z"], None, 0)?,
            run(&["log", "-n", "1", "--pretty=raw"], &[hash(&commit.hash)?], 0),
        ],
        GitItem::File(GitCommitFile { commit, paths }) => vec![
            against(commit, &["--format=", "-U3"], &["-U3"], Some(paths), 0)?,
            against(commit, &["--stat", "--format="], &["--stat"], Some(paths), 0)?,
        ],
        GitItem::Source(GitCommitFile { commit, paths }) => vec![against(commit, &["--format=", &whole], &[&whole], Some(paths), 2 * SOURCE)?],
        GitItem::Change(GitItemChange { cached, paths }) => {
            let side: &[&str] = if *cached { &["diff", "--cached"] } else { &["diff"] };
            let paths = [vec!["--".into()], literal(paths)?].concat();
            vec![run(&[side, &["-U3"]].concat(), &paths, 0), run(&[side, &["--stat"]].concat(), &paths, 0)]
        }
        GitItem::Signature(GitItemSignature { hash: commit }) => vec![run(&["verify-commit", "--raw"], &[hash(commit)?], 0)],
        GitItem::Unknown(..) => return None,
    })
}

/// A history after a log's own options, as the app orders them: `--all`, the filter, else HEAD last; tagged (019
/// 920c1f530): only the commits a tag names, first.
fn scope(history: &GitHistory) -> Option<Vec<String>> {
    let tags: Vec<String> = if history.tagged { vec!["--simplify-by-decoration".into(), "--decorate-refs=refs/tags".into()] } else { Vec::new() };
    scope_of(history).map(|rest| [tags, rest].concat())
}

fn scope_of(history: &GitHistory) -> Option<Vec<String>> {
    let (name, text) = match &history.filter {
        GitFilter::Everything => return Some(vec![if history.all { "--all".into() } else { tip(history)? }]),
        GitFilter::Message(GitFilterMessage { text }) => ("--grep", text),
        GitFilter::Author(GitFilterAuthor { text }) => ("--author", text),
        GitFilter::Unknown(..) => return None,
    };
    let filter = vec![format!("{name}={text}"), "--regexp-ignore-case".into(), "--fixed-strings".into()];
    if text.contains('\0') { return None }
    Some(if history.all { [vec!["--all".into()], filter].concat() } else { [filter, vec![tip(history)?]].concat() })
}

/// Where a branch history pages from: its tip's commit (another branch shown, 0.1.9 Commits filter), else HEAD.
fn tip(history: &GitHistory) -> Option<String> {
    history.tip.as_deref().map_or(Some("HEAD".into()), hash)
}

fn run(head: &[&str], tail: &[String], limit: u64) -> Run {
    (head.iter().map(|arg| arg.to_string()).chain(tail.iter().cloned()).collect(), limit)
}

/// A commit's run: `show <options> <hash>`, or for a merge `diff <options> <parent> <hash>`; then its paths.
fn against(commit: &GitCommit, show: &[&str], diff: &[&str], paths: Option<&GitPaths>, limit: u64) -> Option<Run> {
    let (head, mut tail) = match &commit.merge {
        Some(parent) => ([&["diff"], diff].concat(), vec![hash(parent)?, hash(&commit.hash)?]),
        None => ([&["show"], show].concat(), vec![hash(&commit.hash)?]),
    };
    if let Some(paths) = paths { tail.extend([vec!["--".into()], literal(paths)?].concat()) }
    Some(run(&head, &tail, limit))
}

/// A hash from git's own output; anything else (an option, a range) is refused before git sees it.
fn hash(text: &str) -> Option<String> {
    ((4..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())).then(|| text.into())
}

/// The old path (a rename's) and the path, passed literally: pathspec magic (`*`, `?`, `[`, `\`, a leading `:`)
/// would match others. Nothing absolute or climbing out of the repository.
fn literal(paths: &GitPaths) -> Option<Vec<String>> {
    paths.old.iter().chain([&paths.path]).map(|path| {
        let bad = path.is_empty() || path.contains(['\0', '\u{fffd}']) || path.starts_with('/') || path.split('/').any(|part| part == "..");
        let magic = path.contains(['*', '?', '[', '\\']) || path.starts_with(':');
        (!bad).then(|| if magic { format!(":(literal){path}") } else { path.clone() })
    }).collect()
}

/// A history's commit count from the normalized internal result (`rev-list --count`'s output).
pub fn count(output: &str) -> Option<u64> {
    output.strip_suffix('\n')?.parse().ok()
}

/// What a read of an item does next.
#[derive(Clone, Debug, PartialEq)]
pub enum Read {
    /// These runs, their results appended to the read's.
    Run(Vec<Run>),
    /// The same query in another folder: GitQueries' parent lookup for a differently named symlink.
    At(String, Vec<Run>),
    /// The item's state now; None: it has none (a page past its history's end, a history git cannot count).
    Done(Option<GitState>),
    /// A git stopped before it answered (the helper's deadline, a signal): not git's answer, so nothing changes until
    /// the next read.
    Again,
}

/// GitQueries.repository: keep the folder's symlink spelling, including a link with a different basename.
pub fn repository(folder: &str, done: &[GitResult]) -> Read {
    use std::path::Path;
    let runs = || runs(&GitItem::Repository, 0).unwrap();
    let value = |path: &str| Read::Done(Some(GitState::Repository(messages::api::GitStateRepository { root: Some(path.as_bytes().to_vec()) })));
    let Some(first) = done.first() else { return Read::Run(runs()) };
    if first.status < 0 { return Read::Again }
    if first.status != 0 { return Read::Done(Some(parse::value(&GitItem::Repository, done))) }
    let top = first.output.trim_matches(['\r', '\n']);
    if !top.starts_with('/') {
        return Read::Done(Some(GitState::Failure(messages::api::GitFailure { kind: messages::api::GitFailureKind::FAILED, message: format!("git named no repository for {folder}"), code: None })));
    }
    if folder == top || top == "/" || folder.strip_prefix(top).is_some_and(|tail| tail.starts_with('/')) { return value(top) }
    // Replay upstream GitQueries' checks from the completed runs. A name alone is never proof of a root.
    let mut at = 1;
    let mut placed = |path: &Path| -> Result<bool, Read> {
        let Some(answer) = done.get(at) else { return Err(Read::At(path.to_str().unwrap().into(), runs())) };
        at += 1;
        if answer.status < 0 { return Err(Read::Again) }
        Ok(answer.status == 0 && answer.output.trim_matches(['\r', '\n']) == top)
    };
    let shown = Path::new(folder);
    for candidate in shown.ancestors().take_while(|p| p.as_os_str().len() > 1)
        .filter(|p| p.file_name() == Path::new(top).file_name()).take(16) {
        if candidate != shown {
            match placed(candidate) { Ok(true) => {}, Ok(false) => continue, Err(next) => return next }
        }
        match candidate.parent().map(&mut placed) {
            None | Some(Ok(false)) => return value(candidate.to_str().unwrap()),
            Some(Ok(true)) => {}, Some(Err(next)) => return next,
        }
    }
    let mut candidate = shown;
    for _ in 0..16 {
        let Some(parent) = candidate.parent().filter(|p| !p.as_os_str().is_empty() && *p != candidate) else { break };
        match placed(parent) { Ok(true) => candidate = parent, Ok(false) => break, Err(next) => return next }
    }
    value(candidate.to_str().unwrap())
}

/// The next step of a read of `item`, given the results its runs gave so far, in the order they were started: a page
/// counts its history first, a count is `rev-list --count`'s output made from its log.
pub fn read(item: &GitItem, done: &[GitResult]) -> Read {
    // A merge replaces the initial show letters with its required first-parent diff.
    let merge = matches!(item, GitItem::Commit(key) if key.merge.is_none())
        && done.first().filter(|r| r.status == 0).and_then(|r| parse::log(&r.output).into_iter().next())
            .is_some_and(|commit| commit.parents.len() > 1);
    if done.iter().enumerate().any(|(index, result)| {
        let optional = match item {
            GitItem::Page(_) => index == 2,
            GitItem::Commit(key) => index == 2 || (index == 1 && key.merge.is_none() && (!key.require_letters || merge)),
            _ => false,
        };
        result.status < 0 && !optional
    }) {
        return Read::Again;
    }
    let first = || Read::Run(runs(item, 0).expect("a key git.open took"));
    match (item, done) {
        (GitItem::Commit(key), [primary, names, ..]) if (key.merge.is_some() || (key.require_letters && !merge && primary.status == 0)) && names.status != 0 => Read::Done(Some(parse::value(item, std::slice::from_ref(names)))),
        (GitItem::Commit(_), [_, _, _, names]) if names.status != 0 => Read::Done(Some(parse::value(item, std::slice::from_ref(names)))),
        (GitItem::Commit(key), [primary, _, _]) if key.merge.is_none() && primary.status == 0 => {
            let commit = parse::log(&primary.output).into_iter().next();
            if let Some(commit) = commit.filter(|c| c.parents.len() > 1) {
                let key = GitCommit { merge: commit.parents.into_iter().next(), ..key.clone() };
                Read::Run(vec![against(&key, &["--name-status", "-z", FORMAT], &["--name-status", "-z"], None, 0).expect("the parsed commit has a valid parent")])
            } else { Read::Done(Some(parse::value(item, done))) }
        }
        (GitItem::Page(page), []) => Read::Run(runs(&GitItem::Count(page.history.clone()), 0).expect("a key git.open took")),
        (GitItem::Page(_), [log]) => match counted(log).filter(|n| n.status == 0 && !n.truncated).and_then(|n| runs(item, count(&n.output)?)) {
            Some(runs) => Read::Run(runs),
            None => Read::Done(None),
        },
        (GitItem::Page(_), [_, page @ ..]) => Read::Done(Some(parse::value(item, page))),
        (_, []) => first(),
        (GitItem::Count(_), [log]) => {
            let empty = log.output.contains("does not have any commits") || log.output.contains("bad default revision")
                || (log.status == 128 && log.output.contains("ambiguous argument 'HEAD': unknown revision or path"));
            let value = counted(log).unwrap_or_else(|| if empty { GitResult { status: 0, output: "0\n".into(), truncated: false } } else { log.clone() });
            Read::Done(Some(parse::value(item, &[value])))
        },
        _ => Read::Done(Some(parse::value(item, done))),
    }
}

/// `read` for a status that leaves `unscanned` out (`unscanned`): its status run excludes them (an excluded pathspec
/// keeps git out of the folder altogether, `--ignored` too; an ignore rule would not) and its value names them.
pub fn read_in(item: &GitItem, done: &[GitResult], unscanned: &[String]) -> Read {
    if !matches!(item, GitItem::Status) || unscanned.is_empty() {
        return read(item, done);
    }
    match read(item, done) {
        Read::Run(mut runs) => {
            if let Some((args, _)) = runs.first_mut() {
                args.extend(["--".to_string(), ".".into()].into_iter().chain(unscanned.iter().map(|folder| format!(":(exclude){folder}"))));
            }
            Read::Run(runs)
        }
        Read::Done(Some(GitState::Status(mut status))) => {
            status.unscanned = unscanned.to_vec();
            Read::Done(Some(GitState::Status(status)))
        }
        other => other,
    }
}

/// The folders macOS guards with a consent prompt under a home (upstream 0.1.10 ProtectedFolders), and those whose
/// every child is guarded (`/Volumes` too).
const GUARDED: [&str; 5] = ["Desktop", "Documents", "Downloads", "Library/Mobile Documents", "Pictures/Photos Library.photoslibrary"];
const GUARDED_PARENTS: [&str; 3] = ["Library/CloudStorage", "Library/Containers", "Library/Group Containers"];

/// The guarded folders inside the repository at `top` on a Mac whose home is `home`, relative to `top` and sorted
/// (upstream 0.1.10 GitQueries.unscanned): a status's search for untracked files would read them and raise macOS's
/// consent prompt each time it runs, so it leaves them out. A repository inside one of them was opened by the user:
/// none then.
pub fn unscanned(top: &str, home: &str) -> Vec<String> {
    let top = normalized(top);
    let prefix = if top == "/" { "/".to_string() } else { format!("{top}/") };
    let mut found: Vec<String> = guarded(&top, home).into_iter().filter_map(|folder| folder.strip_prefix(&prefix).map(String::from)).collect();
    found.sort();
    found
}

/// The guarded folders a walk of `path` meets: the one it is inside, else those inside it.
fn guarded(path: &str, home: &str) -> Vec<String> {
    let join = |folder: &str| format!("{}/{folder}", home.trim_end_matches('/'));
    let folders: Vec<String> = GUARDED.iter().map(|folder| join(folder)).collect();
    let parents: Vec<String> = GUARDED_PARENTS.iter().map(|folder| join(folder)).chain(["/Volumes".to_string()]).collect();
    if let Some(folder) = folders.iter().find(|folder| inside(path, folder)) {
        return vec![folder.clone()];
    }
    for parent in &parents {
        if let Some(rest) = path.strip_prefix(&format!("{parent}/")) {
            return vec![format!("{parent}/{}", rest.split('/').next().unwrap_or(""))];
        }
    }
    folders.into_iter().chain(parents).filter(|folder| inside(folder, path)).collect()
}

fn inside(path: &str, folder: &str) -> bool {
    folder == "/" || path == folder || path.starts_with(&format!("{folder}/"))
}

/// The data volume's firmlinked paths as the user's (`/System/Volumes/Data/Users/...` is `/Users/...`).
fn normalized(path: &str) -> String {
    const DATA: &str = "/System/Volumes/Data";
    if [DATA, "/System", "/System/Volumes"].contains(&path) {
        return "/".into();
    }
    path.strip_prefix(DATA).filter(|rest| rest.starts_with('/')).unwrap_or(path).to_string()
}

/// A count's log as `rev-list --count` prints it, cut or not (None: git failed, its words stand).
fn counted(log: &GitResult) -> Option<GitResult> {
    let commits = log.output.bytes().filter(|&b| b == 0).count();
    (log.status == 0).then(|| GitResult { output: format!("{commits}\n"), ..log.clone() })
}

pub fn carry(value: state::Notify) -> notify::Git {
    match value {
        state::Notify::Root(v) => notify::Git::Root(v), state::Notify::Chunk(v) => notify::Git::Chunk(v),
        state::Notify::Hashes(v) => notify::Git::Hashes(v), state::Notify::Gone(v) => notify::Git::Gone(v),
    }
}

pub fn carried(value: notify::Git) -> Result<state::Notify, notify::Git> {
    match value {
        notify::Git::Root(v) => Ok(state::Notify::Root(v)), notify::Git::Chunk(v) => Ok(state::Notify::Chunk(v)),
        notify::Git::Hashes(v) => Ok(state::Notify::Hashes(v)), notify::Git::Gone(v) => Ok(state::Notify::Gone(v)),
        whole => Err(whole),
    }
}

pub fn request(value: state::Command) -> api::Command {
    api::Command::Git(match value {
        state::Command::Have(v) => command::Git::Have(v), state::Command::GetHashes(v) => command::Git::GetHashes(v),
        state::Command::Cancel(v) => command::Git::Cancel(v),
    })
}

pub fn requested(value: command::Git) -> Result<state::Command, command::Git> {
    match value {
        command::Git::Have(v) => Ok(state::Command::Have(v)), command::Git::GetHashes(v) => Ok(state::Command::GetHashes(v)),
        command::Git::Cancel(v) => Ok(state::Command::Cancel(v)), whole => Err(whole),
    }
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;

#[cfg(test)]
#[path = "oracle.test.rs"]
mod oracle;
