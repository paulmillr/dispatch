//! `chat.limits.rows`: what a Pi limits extension reports, as 0.1.9's helper/harnesses/pi/src/limits.rs. The extension
//! is the user's, its text is not trusted: only a few short plain rows get through.
use json::Json;
use messages::api::{ChatLimitRow, ChatLimitRows};

const ROWS: usize = 6;
const TEXT: usize = 48;
const NAME: usize = 64;

/// No control, line-separator or bidi characters, trimmed, at most `limit` characters; none when nothing is left.
pub fn plain(text: &str, limit: usize) -> Option<String> {
    let kept = text
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{2028}' | '\u{2029}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(limit)
        .collect::<String>();
    Some(kept.trim().to_owned()).filter(|text| !text.is_empty())
}

fn field(value: Option<&Json>) -> Option<String> {
    plain(value?.text()?, TEXT)
}

/// A whole percent 0..=100, or none: no bar.
fn used(value: Option<&Json>) -> Option<u32> {
    let n = match value? { Json::Number(n) => *n as f64, Json::Decimal(text) => text.parse().ok()?, _ => return None };
    (n.is_finite() && (0.0..=100.0).contains(&n)).then(|| n.round() as u32)
}

fn row(value: &Json) -> Option<ChatLimitRow> {
    Some(ChatLimitRow { label: field(value.get("label"))?, detail: field(value.get("detail")).unwrap_or_default(), value: field(value.get("value"))?, used: used(value.get("used")) })
}

/// An extension's name: what the user agrees to, so one spelling only.
fn name(value: Option<&Json>) -> Option<String> {
    let name = value?.text()?;
    (!name.is_empty() && name.len() <= NAME && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)))
        .then(|| name.to_owned())
}

/// The bridge's answer; a source with an unusable name counts as none.
pub fn parsed(root: &Json) -> ChatLimitRows {
    let Some(source) = name(root.get("source")) else { return ChatLimitRows { source: None, rows: Vec::new() } };
    let rows = root.get("rows").and_then(Json::list).unwrap_or_default().iter().take(ROWS).filter_map(row).collect();
    ChatLimitRows { source: Some(source), rows }
}

#[cfg(test)]
#[path = "limits.test.rs"]
mod tests;
