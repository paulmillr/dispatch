//! What gets through from a Pi limits extension (0.1.9 helper/harnesses/pi/src/limits.test.rs).
use super::*;
use messages::api::ChatLimitRow;

fn rows(json: &str) -> ChatLimitRows {
    parsed(&Json::parse(json).unwrap())
}
fn row(label: &str, detail: &str, value: &str, used: Option<u32>) -> ChatLimitRow {
    ChatLimitRow { label: label.into(), detail: detail.into(), value: value.into(), used }
}
fn none() -> ChatLimitRows {
    ChatLimitRows { source: None, rows: Vec::new() }
}

#[test]
fn rows_keep_their_text_and_a_bar_only_with_a_percent() {
    assert_eq!(
        rows(r#"{"source":"sam-limits","rows":[{"label":"Weekly","detail":"resets Mon","value":"61%","used":60.6},{"label":"Today","value":"$1.20"}]}"#),
        ChatLimitRows { source: Some("sam-limits".into()), rows: vec![row("Weekly", "resets Mon", "61%", Some(61)), row("Today", "", "$1.20", None)] }
    );
}

#[test]
fn no_source_means_no_extension() {
    assert_eq!(rows(r#"{"source":null,"rows":[]}"#), none());
}

#[test]
fn an_unusable_name_counts_as_none() {
    for name in ["", "Has Spaces", "dots/slash", r"\u202eevil"] {
        let json = format!(r#"{{"source":"{name}","rows":[{{"label":"a","value":"b"}}]}}"#);
        assert_eq!(rows(&json), none(), "{name}");
    }
    let long = format!(r#"{{"source":"{}","rows":[]}}"#, "a".repeat(65));
    assert_eq!(rows(&long), none());
}

#[test]
fn text_is_stripped_and_cut() {
    let long = "x".repeat(200);
    let got = rows(&format!(r#"{{"source":"s","rows":[{{"label":"a\u202eb\nc","value":"{long}"}}]}}"#));
    assert_eq!(got.rows[0].label, "abc");
    assert_eq!(got.rows[0].value.chars().count(), 48);
}

#[test]
fn a_bad_row_is_dropped_and_a_bad_percent_loses_its_bar() {
    let got = rows(r#"{"source":"s","rows":[{"label":"","value":"x"},{"label":"no value"},{"label":"a","value":"b","used":400},{"label":7,"value":"x"}]}"#);
    assert_eq!(got.rows, [row("a", "", "b", None)]);
}

#[test]
fn at_most_six_rows() {
    let many = (0..20).map(|n| format!(r#"{{"label":"r{n}","value":"v"}}"#)).collect::<Vec<_>>().join(",");
    assert_eq!(rows(&format!(r#"{{"source":"s","rows":[{many}]}}"#)).rows.len(), 6);
}
