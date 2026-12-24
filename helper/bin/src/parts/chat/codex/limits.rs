//! `chat.limits` for Codex (019 helper/harnesses/codex/src/limits.rs): the ChatGPT plan's usage windows from the App
//! Server's `account/rateLimits/read`, or, where that cannot answer, the newest `token_count` of the session's rollout.
//! Nothing is written, and only the windows are kept. docs/security.md, Agent chat.
use json::Json;
use messages::api::ChatLimitWindow;

/// How far back a rollout is searched: its newest turn is at the end.
pub(crate) const TAIL: u64 = 1_048_576;

/// The field names of a window: the App Server's, then the rollout's.
const API: [&str; 3] = ["usedPercent", "windowDurationMins", "resetsAt"];
const ROLLOUT: [&str; 3] = ["used_percent", "window_minutes", "resets_at"];

fn real(value: &Json) -> Option<f64> {
    match value { Json::Number(n) => Some(*n as f64), Json::Decimal(text) => text.parse().ok(), _ => None }.filter(|n: &f64| n.is_finite())
}

fn window(value: &Json, [used, minutes, resets]: [&str; 3]) -> Option<(u64, ChatLimitWindow)> {
    let used = real(value.get(used)?).filter(|n| (0.0..=1000.0).contains(n))?;
    let minutes = real(value.get(minutes)?).filter(|n| *n > 0.0 && *n < 1e9)? as u64;
    let resets = real(value.get(resets)?).filter(|n| *n > 0.0 && *n < 1e12)? as i64;
    // By length, never by position: `primary` is the weekly window on a plan with no 5-hour one.
    let name = match minutes { 300 => "five_hour".to_owned(), 10080 => "seven_day".to_owned(), other => format!("window_{other}") };
    Some((minutes, ChatLimitWindow { name, used: Some(used.round() as u32), resets_at: Some(resets), group: None }))
}

fn windows(limits: &Json, fields: [&str; 3]) -> Vec<ChatLimitWindow> {
    let mut found = ["primary", "secondary"].into_iter().filter_map(|slot| window(limits.get(slot)?, fields)).collect::<Vec<_>>();
    found.sort_by_key(|(minutes, _)| *minutes);
    found.into_iter().map(|(_, window)| window).collect()
}

/// The windows of an `account/rateLimits/read` answer.
pub(crate) fn answered(root: &Json) -> Vec<ChatLimitWindow> {
    root.get("rateLimits").map_or_else(Vec::new, |limits| windows(limits, API))
}

/// The newest windows a rollout's tail records; None when no `token_count` there has any.
pub(crate) fn recorded(bytes: &[u8]) -> Option<Vec<ChatLimitWindow>> {
    const NAME: &[u8] = b"\"rate_limits\"";
    bytes.split(|byte| *byte == b'\n').rev().filter(|line| line.windows(NAME.len()).any(|part| part == NAME)).find_map(|line| {
        let root = super::super::json::read(line).ok()?;
        let payload = root.get("payload")?;
        if root.get("type")?.text() != Some("event_msg") || payload.get("type")?.text() != Some("token_count") { return None }
        let limits = payload.get("rate_limits").filter(|value| matches!(value, Json::Object(_)))?;
        Some(windows(limits, ROLLOUT)).filter(|found| !found.is_empty())
    })
}

/// Whether an answer says the account has no ChatGPT sign-in (an API key): nothing to report, not a failure.
pub(crate) fn signed_out(message: &str) -> bool { message.contains("authentication required") }

/// The answer when the App Server could not give one: the rollout tail's newest windows, else `failure`, else none.
pub(crate) fn fallback(tail: Option<&[u8]>, failure: Option<String>) -> Result<Vec<ChatLimitWindow>, String> {
    match (tail.and_then(recorded), failure) {
        (Some(found), _) => Ok(found),
        (None, Some(failure)) => Err(failure),
        (None, None) => Ok(Vec::new()),
    }
}

/// A chat.limits answer where the App Server gave none: the newest windows the rollout's tail records (read through
/// the tape), else `failure`, else none (an account without a ChatGPT sign-in fails with no failure).
pub(crate) fn answer(tape: &crate::tape::Tape, section: &str, rollout: Option<&std::path::Path>, failure: Option<String>) -> messages::api::Outcome {
    use std::os::unix::ffi::OsStrExt;
    let failure = failure.filter(|message| !signed_out(message));
    let tail = rollout.and_then(|path| tape.call(section, "limits_tail", crate::value::bytes(path.as_os_str().as_bytes()).encoded(), || {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        read_tail(&mut file, size)
    }).ok());
    match fallback(tail.as_deref(), failure) {
        Ok(windows) => messages::api::Outcome::Ok(messages::api::ChatLimits { windows }.encoded()),
        Err(message) => messages::api::Outcome::Error(message),
    }
}

// Read only the observed tail: a concurrent append must not turn the bounded fallback into an unbounded read.
fn read_tail(file: &mut (impl std::io::Read + std::io::Seek), size: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, SeekFrom};
    let offset = size.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(size - offset).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
#[path = "limits.test.rs"]
mod tests;
