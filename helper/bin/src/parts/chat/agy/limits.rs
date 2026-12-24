//! `chat.limits` for Antigravity: the account's quota as the user's own agy reports it with `agy usage --json` (agy
//! 1.5.22 and later; Google documents it as the same check as `agy -p "/usage"`: no conversation, no model request).
//! The session's own executable runs it, in the session's HOME with the session's proxy settings, so it reads the
//! account and settings that session uses. Nothing of agy's is read or written by the helper, and only each window's
//! group, length, share and reset are kept. docs/security.md, Agent chat.
use json::Json;
use messages::api::{ChatLimitWindow, ChatLimits, Outcome, SshProcess};
use std::{io, path::Path, time::{Duration, Instant}};

/// How long `agy usage` may take: it starts agy's language server and asks Google (about 3 s signed in).
pub(crate) const DEADLINE: Duration = Duration::from_secs(20);
const OUTPUT: usize = 1_048_576;
const ERRORS: usize = 4096;
/// At most this many windows, each group's name at most `GROUP` characters.
const WINDOWS: usize = 16;
const GROUP: usize = 32;
/// The session's variables the run takes over: its HOME (agy's account and settings) and how it reaches the network.
/// Credentials such as GEMINI_API_KEY are not among them: agy reads its own sign-in.
pub(crate) const ENVIRONMENT: [&str; 9] =
    ["HOME", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"];
const PROXIES: [&str; 8] = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"];

/// Runs `agy usage --json` as `process` would, in its HOME: the encoded `[exit code (-1 for a signal), stdout,
/// stderr]`. The caller keeps the whole run on its tape.
pub(crate) fn run(process: &SshProcess) -> io::Result<Vec<u8>> {
    let environment = crate::process::environment(process, &ENVIRONMENT)?;
    let home = Path::new(environment.get("HOME").ok_or_else(|| io::Error::other("unavailable: The agent's HOME is unknown"))?);
    if !home.is_absolute() { return Err(io::Error::other("unavailable: The agent's HOME is not an absolute path")) }
    let program = Path::new(&process.executable);
    if !program.is_absolute() { return Err(io::Error::other("unavailable: The agent's executable is unknown")) }
    let mut command = std::process::Command::new(program);
    command.args(["usage", "--json"]).current_dir(home).env("HOME", home);
    for name in PROXIES {
        match environment.get(name) { Some(value) => command.env(name, value), None => command.env_remove(name) };
    }
    let ran = crate::collect::collect(command, Instant::now() + DEADLINE, OUTPUT, ERRORS)?;
    let code = ran.status.code().map_or(-1, i64::from);
    Ok(crate::value::list(vec![crate::value::signed(code), crate::value::bytes(&ran.stdout), crate::value::bytes(&ran.stderr)]).encoded())
}

/// A recorded `run`'s answer: the windows, none for an account agy has no quota for (a Gemini API key, signed out),
/// else the failure agy gave.
pub(crate) fn answer(ran: io::Result<Vec<u8>>) -> Outcome {
    let ran = ran.and_then(|bytes| {
        let value = crate::value::read(&bytes)?;
        let parts = crate::value::view(&value).array().ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
        let [code, stdout, stderr] = parts[..] else { return Err(io::ErrorKind::InvalidData.into()) };
        let code = code.signed().ok_or(io::ErrorKind::InvalidData)?;
        Ok((code, stdout.bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec(), stderr.bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec()))
    });
    match ran {
        Ok((code, stdout, stderr)) => match outcome(code, &stdout, &stderr) {
            Ok(windows) => Outcome::Ok(ChatLimits { windows }.encoded()),
            Err(message) => Outcome::Error(message),
        },
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Outcome::Error("expired: agy usage did not answer in time".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Outcome::Error("unavailable: The agent's executable is gone".into()),
        Err(error) => Outcome::Error(error.to_string()),
    }
}

/// Exit 0: the report's windows. Exit 2 (a Gemini API key) and a sign-in request: none, as Codex's API key. Anything
/// else fails with agy's own first line.
pub(crate) fn outcome(code: i64, stdout: &[u8], stderr: &[u8]) -> Result<Vec<ChatLimitWindow>, String> {
    let said = String::from_utf8_lossy(if stderr.iter().any(|b| !b.is_ascii_whitespace()) { stderr } else { stdout }).into_owned();
    if code == 0 {
        let root = super::super::json::read(stdout).map_err(|_| "unavailable: agy usage gave no JSON".to_owned())?;
        return Ok(windows(&root))
    }
    if code == 2 && said.contains("Gemini API key") || said.contains("Please sign in") { return Ok(Vec::new()) }
    let line = said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("agy usage failed");
    let line = line.strip_prefix("Error: ").or_else(|| line.strip_prefix("error: ")).unwrap_or(line);
    Err(format!("unavailable: {}", plain(line, 200).unwrap_or_else(|| "agy usage failed".into())))
}

/// The windows of a report: `command.data.groups[].buckets[]` (as agy 1.5.23 to 1.6.1 print it; `data` or the root
/// holding `groups` is read too). Each group's windows stay together, in agy's order; a disabled bucket, one that
/// states only an amount left, or one without a share is left out.
pub(crate) fn windows(root: &Json) -> Vec<ChatLimitWindow> {
    let data = root.get("command").and_then(|command| command.get("data")).or_else(|| root.get("data")).unwrap_or(root);
    let groups = data.get("groups").and_then(Json::list).unwrap_or_default();
    let mut found = Vec::new();
    for group in groups {
        let named = ["display_name", "displayName", "name", "title", "label"].iter().find_map(|key| plain(group.get(key)?.text()?, GROUP));
        for bucket in group.get("buckets").and_then(Json::list).unwrap_or_default() {
            if found.len() == WINDOWS { return found }
            if let Some(window) = window(bucket, named.as_deref()) { found.push(window) }
        }
    }
    found
}

fn window(bucket: &Json, group: Option<&str>) -> Option<ChatLimitWindow> {
    if matches!(bucket.get("disabled"), Some(Json::Bool(true))) { return None }
    let remaining = real(bucket.get("remaining_fraction")?).filter(|n| (0.0..=1.0).contains(n))?;
    let id = bucket.get("id").and_then(Json::text).unwrap_or_default();
    let name = length(bucket.get("window").and_then(Json::text), id)?;
    // An unused bucket resets at the epoch: no reset to tell.
    let resets = bucket.get("reset_time").and_then(Json::text).and_then(super::super::date::parse).map(|ms| ms.div_euclid(1000)).filter(|s| *s > 0);
    let group = group.map(str::to_owned).or_else(|| family(id));
    Some(ChatLimitWindow { name, used: Some(((1.0 - remaining) * 100.0).round() as u32), resets_at: resets, group })
}

/// The window's length as chat.limits names it: from agy's `window` ("5h", "weekly"), else its bucket id's end
/// (`gemini-5h`, `3p-weekly`); another stated length keeps agy's own short name.
fn length(window: Option<&str>, id: &str) -> Option<String> {
    let known = |text: &str| match text.to_ascii_lowercase().replace(['-', '_', ' '], "").as_str() {
        "5h" | "5hour" | "fivehour" | "5hours" => Some("five_hour".to_owned()),
        "weekly" | "week" | "7d" | "7day" | "sevenday" => Some("seven_day".to_owned()),
        "daily" | "day" | "1d" | "24h" => Some("window_1440".to_owned()),
        "hourly" | "1h" => Some("window_60".to_owned()),
        _ => None,
    };
    if let Some(window) = window.filter(|text| !text.trim().is_empty()) {
        return known(window).or_else(|| plain(window, GROUP))
    }
    let lower = id.to_ascii_lowercase();
    known(lower.rsplit(['-', '_']).next().unwrap_or_default()).or_else(|| lower.contains("weekly").then(|| "seven_day".to_owned()))
}

/// A group agy did not name, from its bucket ids (`gemini-…`, `3p-…`, `…argon…`).
fn family(id: &str) -> Option<String> {
    let lower = id.to_ascii_lowercase();
    if lower.starts_with("gemini") { Some("Gemini".into()) }
    else if lower.starts_with("3p") { Some("Third-party".into()) }
    else if lower.contains("argon") { Some("Argon".into()) }
    else { None }
}

fn real(value: &Json) -> Option<f64> {
    match value { Json::Number(n) => Some(*n as f64), Json::Decimal(text) => text.parse().ok(), _ => None }.filter(|n: &f64| n.is_finite())
}

/// No control, line-separator or bidi characters, trimmed, at most `limit` characters; none when nothing is left.
fn plain(text: &str, limit: usize) -> Option<String> {
    let kept = text.chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{2028}' | '\u{2029}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(limit)
        .collect::<String>();
    Some(kept.trim().to_owned()).filter(|text| !text.is_empty())
}

#[cfg(test)]
#[path = "limits.test.rs"]
mod tests;
