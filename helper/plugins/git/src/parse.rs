//! GitParsers.swift and GitQueries.swift's readers, on the host. Incomplete last records are discarded.
use crate::{GitItem, GitResult, GitState};
use messages::api::*;
use std::collections::BTreeMap;

#[path = "diff.rs"]
mod diff;
#[path = "signature.rs"]
mod signature;
pub use diff::{diffs, source, unquote};
pub use signature::{check, signatures};
#[cfg(test)]
pub(crate) use diff::sizes as diff_sizes;

/// Only complete NUL-terminated fields; a bound can cut the last field anywhere.
fn fields(text: &str) -> Vec<&str> {
    let mut out: Vec<_> = text.split('\0').collect();
    out.pop();
    out
}

pub fn object(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn kind(letter: char) -> Option<GitChangeKind> {
    Some(match letter {
        'M' => GitChangeKind::MODIFIED, 'A' => GitChangeKind::ADDED, 'D' => GitChangeKind::DELETED,
        'R' => GitChangeKind::RENAMED, 'C' => GitChangeKind::COPIED, 'T' => GitChangeKind::TYPE_CHANGED,
        'U' => GitChangeKind::CONFLICTED, _ => return None,
    })
}

fn change(paths: GitPaths, kind: GitChangeKind, area: GitChangeArea) -> GitChange {
    let representable = !paths.path.contains('\u{fffd}') && paths.old.as_ref().is_none_or(|p| !p.contains('\u{fffd}'));
    GitChange { path: paths.path, old_path: paths.old, kind, area, representable, ..Default::default() }
}

/// Porcelain v2: X is staged, Y unstaged; renames consume the next field as their old name.
pub fn status(text: &str) -> GitStatus {
    let mut out = GitStatus::default();
    let input = fields(text);
    let mut at = 0;
    for _ in 0..input.len() {
        let Some(&field) = input.get(at) else { break };
        at += 1;
        let tag = field.chars().next().unwrap_or('\0');
        let size = match tag { '#' => 3, '1' => 9, '2' => 10, 'u' => 11, _ => 2 };
        let parts: Vec<_> = field.splitn(size, ' ').collect();
        if parts.len() != size { continue }
        let path = parts[size - 1];
        match tag {
            '#' => match parts[1] {
                "branch.oid" => out.head = (path != "(initial)").then(|| path.into()),
                "branch.head" => out.branch = (path != "(detached)").then(|| path.into()),
                "branch.upstream" => out.upstream = Some(path.into()),
                "branch.ab" => {
                    let counts: Vec<_> = path.split_whitespace().collect();
                    if counts.len() == 2 {
                        out.ahead = counts[0].get(1..).and_then(|n| n.parse().ok()).unwrap_or(0);
                        out.behind = counts[1].get(1..).and_then(|n| n.parse().ok()).unwrap_or(0);
                    }
                }
                _ => {}
            },
            '1' | '2' => {
                let old = if tag == '2' {
                    let Some(old) = input.get(at) else { continue };
                    at += 1;
                    Some(old.to_string())
                } else { None };
                let letters: Vec<_> = parts[1].chars().collect();
                if letters.len() != 2 { continue }
                for (letter, area) in letters.into_iter().zip([GitChangeArea::STAGED, GitChangeArea::UNSTAGED]) {
                    let Some(kind) = kind(letter) else { continue };
                    let moved = matches!(kind, GitChangeKind::RENAMED | GitChangeKind::COPIED);
                    out.changes.push(change(GitPaths { path: path.into(), old: moved.then(|| old.clone()).flatten() }, kind, area));
                }
            }
            'u' => out.changes.push(change(GitPaths { path: path.into(), old: None }, GitChangeKind::CONFLICTED, GitChangeArea::UNSTAGED)),
            '?' if !path.is_empty() => out.changes.push(change(GitPaths { path: path.into(), old: None }, GitChangeKind::UNTRACKED, GitChangeArea::UNTRACKED)),
            '!' if !path.is_empty() => out.ignored.push(path.into()),
            _ => {}
        }
    }
    out
}

/// Numstat counts: a rename has an empty path followed by old and new fields; binary counts are absent.
fn counts(text: &str) -> Vec<(GitPaths, Option<u32>, Option<u32>)> {
    let mut out = Vec::new();
    let mut parts = fields(text).into_iter();
    for _ in 0..text.len() {
        let Some(field) = parts.next() else { break };
        let split: Vec<_> = field.trim_start_matches('\n').splitn(3, '\t').collect();
        let [added, deleted, path] = split[..] else { continue };
        let paths = if path.is_empty() {
            let (Some(old), Some(path)) = (parts.next(), parts.next()) else { break };
            GitPaths { path: path.into(), old: Some(old.into()) }
        } else { GitPaths { path: path.into(), old: None } };
        out.push((paths, added.parse().ok(), deleted.parse().ok()));
    }
    out
}

fn names(text: &str) -> Vec<(GitPaths, GitChangeKind)> {
    let mut parts = fields(text).into_iter();
    let mut out = Vec::new();
    for _ in 0..text.len() {
        let Some(field) = parts.next() else { break };
        let Some(kind) = field.trim_start_matches('\n').chars().next().and_then(kind) else { continue };
        let moved = matches!(kind, GitChangeKind::RENAMED | GitChangeKind::COPIED);
        let Some(path) = parts.next() else { break };
        let paths = if moved {
            let Some(new) = parts.next() else { break };
            GitPaths { path: new.into(), old: Some(path.into()) }
        } else { GitPaths { path: path.into(), old: None } };
        out.push((paths, kind));
    }
    out
}

/// `show --numstat --format=%x00%H` of several commits: each one's files and lines. Cut output loses its last commit.
fn sizes(text: &str, truncated: bool) -> Vec<GitCommitSize> {
    let mut commits: Vec<_> = text.split('\0').skip(1).filter_map(|record| {
        let (hash, files) = record.split_once('\n').unwrap_or((record, ""));
        let mut size = GitCommitSize { hash: object(hash).then(|| hash.into())?, ..Default::default() };
        for line in files.lines() {
            let mut fields = line.split('\t');
            let (Some(added), Some(deleted), Some(_)) = (fields.next(), fields.next(), fields.next()) else { continue };
            size.files = size.files.saturating_add(1);
            size.additions = size.additions.saturating_add(added.parse().unwrap_or(0));
            size.deletions = size.deletions.saturating_add(deleted.parse().unwrap_or(0));
        }
        Some(size)
    }).collect();
    if truncated { commits.pop(); }
    commits
}

pub fn refs(text: &str) -> Vec<GitRefRecord> {
    text.lines().filter_map(|line| {
        let parts: Vec<_> = line.split('\t').collect();
        let [name, hash, head, peeled] = parts[..] else { return None };
        if name.is_empty() || hash.is_empty() { return None }
        let reference = [("refs/heads/", GitRefKind::BRANCH), ("refs/remotes/", GitRefKind::REMOTE), ("refs/tags/", GitRefKind::TAG)].into_iter().find_map(|(prefix, kind)| {
            let name = name.strip_prefix(prefix)?;
            (kind != GitRefKind::REMOTE || !name.ends_with("/HEAD")).then(|| GitRef { name: name.into(), kind, current: head == "*" && kind == GitRefKind::BRANCH })
        });
        Some(GitRefRecord { refname: name.into(), hash: if peeled.is_empty() { hash } else { peeled }.into(), head: head == "*", reference })
    }).collect()
}

fn decorations(text: &str) -> Vec<GitRef> {
    text.split(", ").filter_map(|text| {
        if text.is_empty() || matches!(text, "grafted" | "replaced") || text.starts_with("refs/") { return None }
        let (name, kind, current) = if text == "HEAD" { (text, GitRefKind::HEAD, true) }
            else if let Some(name) = text.strip_prefix("HEAD -> ") { (name, GitRefKind::BRANCH, true) }
            else if let Some(name) = text.strip_prefix("tag: ") { (name, GitRefKind::TAG, false) }
            else if text.ends_with("/HEAD") { return None }
            else { (text, GitRefKind::BRANCH, false) };
        Some(GitRef { name: name.into(), kind, current })
    }).collect()
}

/// The most parents and refs a commit is read with (the apps lay out a lane per parent; a receiving helper takes
/// no more: bin parts/git.rs `hosted`). git sets no bound; the most any known repository has is 66 parents (Linux's
/// "Cthulhu" merge), and a commit named by more refs keeps its first.
pub const PARENTS: usize = 256;
pub const REFS: usize = 4096;

pub fn log(text: &str) -> Vec<GitLogCommit> {
    fields(text).into_iter().filter_map(|record| {
        let parts: Vec<_> = record.trim_start_matches(['\n', '\0']).splitn(8, '\x1f').collect();
        let [hash, parents, author, email, date, refs, subject, body] = parts[..] else { return None };
        if !object(hash) { return None }
        let parents: Vec<_> = parents.split(' ').filter(|p| !p.is_empty()).collect();
        if !parents.iter().all(|p| p.len() == hash.len() && object(p)) { return None }
        let date = date.parse().ok()?;
        let body = body.trim_end_matches(['\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}']);
        let mut refs = decorations(refs);
        refs.truncate(REFS);
        Some(GitLogCommit { hash: hash.into(), parents: parents.into_iter().take(PARENTS).map(Into::into).collect(), subject: subject.into(), body: body.into(), author: author.into(), email: email.into(), date, refs, signature: None, ..Default::default() })
    }).collect()
}

/// A finished key's whole typed value. Secondary HEAD/signature/stat queries are optional just as in GitQueries.
pub fn value(item: &GitItem, results: &[GitResult]) -> GitState {
    let first = results.first().expect("a completed git read has its first result");
    if first.status != 0 && !matches!(item, GitItem::Signature(_)) {
        let message = first.output.trim();
        let kind = if message.contains("not a git repository") || message.contains("must be run in a work tree") { GitFailureKind::NOT_REPOSITORY } else { GitFailureKind::FAILED };
        if kind == GitFailureKind::NOT_REPOSITORY && matches!(item, GitItem::Repository) {
            return GitState::Repository(GitStateRepository { root: None });
        }
        return GitState::Failure(GitFailure { kind, message: message.into(), code: None });
    }
    let text = first.output.as_str();
    match item {
        GitItem::Repository => GitState::Repository(GitStateRepository { root: Some(text.trim_end_matches(['\n', '\r']).as_bytes().to_vec()) }),
        GitItem::Status => {
            let mut status = status(text);
            for (result, area) in results.iter().skip(1).zip([GitChangeArea::UNSTAGED, GitChangeArea::STAGED]) {
                if result.status != 0 { return value(item, std::slice::from_ref(result)) }
                let counts: BTreeMap<_, _> = counts(&result.output).into_iter().map(|(p, added, deleted)| (p.path, (added, deleted))).collect();
                for change in status.changes.iter_mut().filter(|c| c.area == area) {
                    if let Some((added, deleted)) = counts.get(&change.path) {
                        (change.additions, change.deletions, change.binary) = (*added, *deleted, added.is_none() || deleted.is_none());
                    }
                }
            }
            status.truncated = results.iter().any(|r| r.truncated);
            GitState::Status(status)
        }
        GitItem::Branches => GitState::Branches(GitBranches { refs: refs(text), head: results.get(1).filter(|r| r.status == 0).map(|r| r.output.trim()).filter(|text| object(text)).map(Into::into), truncated: first.truncated }),
        GitItem::Count(_) => GitState::Count(GitStateCount { count: crate::count(text).expect("a counted log").try_into().expect("a bounded log's count fits u32"), truncated: first.truncated }),
        GitItem::Page(_) => {
            let mut commits = log(text);
            enrich(&mut commits, results.get(1));
            GitState::Page(GitLogPage { commits, truncated: first.truncated })
        }
        GitItem::Commit(key) => {
            if key.require_letters && let Some(names) = results.get(if results.len() > 3 { 3 } else { 1 }).filter(|r| r.status != 0) {
                return value(item, std::slice::from_ref(names));
            }
            let Some((record, files)) = text.split_once('\0') else { return failure("git described no commit") };
            let Some(mut commit) = log(&(record.to_string() + "\0")).pop() else { return failure("git described no commit") };
            enrich(std::slice::from_mut(&mut commit), results.get(2));
            let names = results.get(if results.len() > 3 { 3 } else { 1 }).filter(|r| r.status == 0).map(|r| if key.merge.is_some() || results.len() > 3 { r.output.as_str() } else { r.output.split_once('\0').map_or("", |(_, tail)| tail) }).map(names).unwrap_or_default();
            let mut letters = BTreeMap::new();
            for (paths, kind) in names { letters.entry(paths.path).or_insert((paths.old, kind)); }
            let files = counts(files).into_iter().map(|(paths, additions, deletions)| {
                let kind = letters.get(&paths.path).filter(|(old, _)| *old == paths.old).map(|(_, k)| *k).unwrap_or(if paths.old.is_some() { GitChangeKind::RENAMED } else { GitChangeKind::MODIFIED });
                let mut change = change(paths, kind, GitChangeArea::STAGED);
                (change.additions, change.deletions, change.binary) = (additions, deletions, additions.is_none() || deletions.is_none());
                change
            }).collect();
            GitState::Commit(GitCommitDetail { commit, files, truncated: results.iter().any(|r| r.truncated) })
        }
        GitItem::File(_) | GitItem::Change(_) => {
            let paths = match item { GitItem::File(key) => &key.paths, GitItem::Change(key) => &key.paths, _ => unreachable!() };
            let mut diff = diffs(text, first.truncated).pop().unwrap_or_else(|| GitDiff { path: paths.path.clone(), old_path: paths.old.clone(), truncated: first.truncated, ..Default::default() });
            if diff.binary && let Some((old, new)) = results.get(1).filter(|r| r.status == 0).and_then(|r| diff::sizes(&r.output)) {
                (diff.old_size, diff.new_size) = (Some(old), Some(new));
            }
            GitState::Diff(diff)
        }
        GitItem::Source(_) => if first.truncated { failure("Over 2 MB · the terminal shows the rest") } else { source(text).map(|text| GitState::Source(GitStateSource { text })).unwrap_or_else(|| failure("git shows no lines of this file in the commit")) },
        GitItem::Signature(_) => GitState::Signature(check(text, first.status)),
        GitItem::Sizes(_) => GitState::Sizes(GitStateSizes { commits: sizes(text, first.truncated) }),
        _ => panic!("a key git.open took has a known value"),
    }
}

fn failure(message: &str) -> GitState {
    GitState::Failure(GitFailure { kind: GitFailureKind::FAILED, message: message.into(), code: None })
}

/// Optional raw reads enrich intrinsic metadata; absence keeps the primary read's complete records.
fn enrich(commits: &mut [GitLogCommit], raw: Option<&GitResult>) {
    let headers = raw.filter(|r| r.status == 0).map(|r| signature::headers(&r.output)).unwrap_or_default();
    for commit in commits {
        if let Some(header) = headers.get(&commit.hash) {
            commit.signature = header.signature;
            commit.zone = header.author.as_ref().map(|p| p.zone.clone());
            commit.committer = header.committer.clone();
        }
    }
}
