//! GitParsers.swift's unified diff, C quoting, binary sizes and whole-file readers.
use messages::api::GitDiff;

pub fn diffs(text: &str, truncated: bool) -> Vec<GitDiff> {
    let mut out = Vec::new();
    let mut section = Vec::new();
    for line in text.split('\n') {
        let start = line.starts_with("diff --git ") || line.starts_with("diff --cc ") || line.starts_with("diff --combined ");
        if start && !section.is_empty() { out.push(diff(&section)); section.clear() }
        if !section.is_empty() || line.starts_with("diff ") { section.push(line) }
    }
    if !section.is_empty() { out.push(diff(&section)) }
    if truncated && let Some(last) = out.last_mut() { last.truncated = true }
    out
}

fn diff(lines: &[&str]) -> GitDiff {
    let header = if let Some(rest) = lines[0].strip_prefix("diff --git ") { paths(rest) }
        else { lines[0].splitn(3, ' ').nth(2).map(|path| { let path = unquote(path); (path.clone(), path) }) };
    let (mut minus, mut plus, mut from, mut to) = (None, None, None, None);
    let mut binary = false;
    for line in lines.iter().skip(1).take_while(|line| !line.starts_with("@@")) {
        if let Some(path) = line.strip_prefix("--- ") { minus = side(path) }
        else if let Some(path) = line.strip_prefix("+++ ") { plus = side(path) }
        else if line.starts_with("rename from ") || line.starts_with("copy from ") { from = line.splitn(3, ' ').nth(2).map(unquote) }
        else if line.starts_with("rename to ") || line.starts_with("copy to ") { to = line.splitn(3, ' ').nth(2).map(unquote) }
        else if line.starts_with("Binary files ") || *line == "GIT binary patch" { binary = true }
    }
    let path = plus.or(to).or_else(|| minus.clone()).or_else(|| header.as_ref().map(|(_, new)| new.clone())).unwrap_or_default();
    let old = from.or(minus).or_else(|| header.map(|(old, _)| old));
    let mut text = lines.join("\n");
    if !text.ends_with('\n') { text.push('\n') }
    GitDiff { old_path: old.filter(|old| *old != path), path, text, binary, ..Default::default() }
}

fn strip(path: &str) -> &str {
    path.strip_prefix("a/").or_else(|| path.strip_prefix("b/")).unwrap_or(path)
}

fn side(text: &str) -> Option<String> {
    let text = text.strip_suffix('\t').unwrap_or(text);
    (text != "/dev/null").then(|| strip(&unquote(text)).into())
}

fn paths(text: &str) -> Option<(String, String)> {
    if text.starts_with('"') {
        let (old, rest) = quoted(text)?;
        let rest = rest.trim_start_matches(' ');
        return Some((strip(&old).into(), strip(&unquote(rest)).into()));
    }
    if let Some(n) = text.len().checked_sub(5).filter(|n| n % 2 == 0).map(|n| n / 2)
        && text.starts_with("a/") && text.get(2 + n..5 + n) == Some(" b/")
        && let (Some(old), Some(new)) = (text.get(2..2 + n), text.get(5 + n..))
        && old == new { return Some((old.into(), new.into())) }
    let at = text.rfind(" b/")?;
    Some((text[..at].strip_prefix("a/").unwrap_or(&text[..at]).into(), text[at + 3..].into()))
}

pub fn unquote(text: &str) -> String {
    if text.starts_with('"') { quoted(text).map_or_else(|| text.into(), |(path, _)| path) } else { text.into() }
}

fn quoted(text: &str) -> Option<(String, &str)> {
    let input = text.as_bytes();
    if input.first() != Some(&b'"') { return None }
    let (mut bytes, mut at) = (Vec::new(), 1);
    for _ in 1..input.len() {
        let &byte = input.get(at)?;
        if byte == b'"' { return Some((String::from_utf8_lossy(&bytes).into_owned(), &text[at + 1..])) }
        if byte == b'\\' && let Some(&next) = input.get(at + 1) {
            if matches!(next, b'0'..=b'7') {
                let mut octal = 0u8;
                at += 1;
                for _ in 0..3 {
                    let Some(&digit @ b'0'..=b'7') = input.get(at) else { break };
                    octal = octal.wrapping_mul(8).wrapping_add(digit - b'0');
                    at += 1;
                }
                bytes.push(octal);
            } else {
                bytes.push(match next { b'n' => b'\n', b't' => b'\t', b'r' => b'\r', b'a' => 7, b'b' => 8, b'f' => 12, b'v' => 11, other => other });
                at += 2;
            }
        } else { bytes.push(byte); at += 1 }
    }
    None
}

pub(crate) fn sizes(text: &str) -> Option<(u64, u64)> {
    text.lines().find_map(|line| {
        // git's own field is the line's last: a file's name may spell one before it (git quotes no `|`).
        let (_, rest) = line.rsplit_once("| Bin ")?;
        let words: Vec<_> = rest.split_whitespace().collect();
        (words.len() >= 4 && words[1] == "->").then_some(())?;
        // A size the apps take as a signed 64-bit one (a receiving helper refuses more: parts/git.rs `hosted`).
        let size = |word: &str| word.parse::<i64>().ok().and_then(|n| u64::try_from(n).ok());
        Some((size(words[0])?, size(words[2])?))
    })
}

pub fn source(patch: &str) -> Option<String> {
    let (mut lines, mut hunk, mut newline, mut last) = (Vec::new(), false, true, '\0');
    for line in patch.split('\n') {
        if line.starts_with("diff --git ") {
            if hunk { return None }
            continue;
        }
        if line.starts_with("@@") { hunk = true; continue }
        if !hunk { continue }
        let Some(first) = line.chars().next() else { continue };
        match first {
            ' ' | '+' => { lines.push(&line[1..]); newline = true }
            '\\' if matches!(last, ' ' | '+') => newline = false,
            _ => {}
        }
        last = first;
    }
    hunk.then(|| lines.join("\n") + if newline && !lines.is_empty() { "\n" } else { "" })
}
