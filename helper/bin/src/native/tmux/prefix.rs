//! The node's own session's prefix table (upstream tmux/prefix.rs).
use super::api;

/// One `list-keys` line: `bind-key [-r] [-T table] key command`.
fn binding(line: &str) -> Option<api::MuxPrefixBinding> {
    let mut rest = line;
    let mut word = || {
        rest = rest.trim_start_matches([' ', '\t']);
        let end = rest.find([' ', '\t']).unwrap_or(rest.len());
        let (word, next) = rest.split_at(end);
        rest = next;
        (!word.is_empty()).then_some(word)
    };
    if word()? != "bind-key" { return None; }
    let (mut repeat, mut table, mut key) = (false, None, None);
    while key.is_none() {
        match word()? { "-r" => repeat = true, "-T" => table = word(), other => key = Some(other) }
    }
    let (key, command) = (key?, rest.trim_matches([' ', '\t']));
    (table == Some("prefix") && !command.is_empty()).then(|| api::MuxPrefixBinding {
        key: key.into(), command: command.into(), repeat,
    })
}

/// Session-effective options, then the prefix table; global options alone miss session overrides.
pub(super) fn queries(target: &str) -> Vec<String> {
    vec![
        format!("display-message -p -t {target} \"#{{prefix}}\""),
        format!("display-message -p -t {target} \"#{{prefix2}}\""),
        format!("display-message -p -t {target} \"#{{repeat-time}}\""),
        "list-keys -T prefix".to_owned(),
    ]
}

pub(super) fn table(rows: &[Vec<u8>]) -> Result<api::MuxPrefixTable, String> {
    if rows.len() != 4 { return Err("the tmux prefix table returned an incomplete reply".into()); }
    let text = |row: &[u8]| String::from_utf8_lossy(row).trim().to_owned();
    Ok(api::MuxPrefixTable {
        key: Some(text(&rows[0])).filter(|key| !key.is_empty()),
        repeat_ms: text(&rows[2]).parse().ok(),
        bindings: String::from_utf8_lossy(&rows[3]).lines().filter_map(binding).collect(),
        prefix2: Some(text(&rows[1])).filter(|key| !key.is_empty() && key != "None"),
    })
}

#[cfg(test)]
#[path = "prefix.test.rs"]
mod tests;
