//! What an Antigravity limits read keeps from `agy usage --json` and how its exit reads.
use super::*;

fn read(json: &str) -> Vec<ChatLimitWindow> { windows(&super::super::super::json::read(json.as_bytes()).unwrap()) }

fn limit(group: Option<&str>, name: &str, used: u32, resets: Option<i64>) -> ChatLimitWindow {
    ChatLimitWindow { name: name.into(), used: Some(used), resets_at: resets, group: group.map(Into::into) }
}

/// 2026-12-21T00:00:00Z and 2026-12-27T00:00:00Z.
const DAY: i64 = 1_797_811_200;
const WEEK: i64 = 1_798_329_600;

#[test]
fn each_group_keeps_its_windows_in_agys_order_with_their_share_used() {
    let report = r#"{"command":{"data":{"groups":[
        {"name":"Gemini","buckets":[
            {"id":"gemini-5h","name":"Gemini 5h","window":"5h","remaining_fraction":0.72,"reset_time":"2026-12-21T00:00:00Z"},
            {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.2149,"reset_time":"2026-12-27T00:00:00.500Z"}]},
        {"buckets":[
            {"id":"3p-5h","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},
            {"id":"3p-weekly","window":"weekly","remaining_fraction":0.5,"reset_time":"2026-12-27T01:00:00+01:00"}]}]}}}"#;
    assert_eq!(read(report), [
        limit(Some("Gemini"), "five_hour", 28, Some(DAY)),
        limit(Some("Gemini"), "seven_day", 79, Some(WEEK)),
        // An unused bucket resets at the epoch: no reset; a group agy did not name, from its ids.
        limit(Some("Third-party"), "five_hour", 0, None),
        limit(Some("Third-party"), "seven_day", 50, Some(WEEK)),
    ]);
}

#[test]
fn a_bucket_without_a_window_is_named_by_its_id_and_an_unknown_length_by_agy() {
    let report = r#"{"groups":[{"buckets":[
        {"id":"argon-pro-weekly","remaining_fraction":0.9},
        {"id":"gemini-5h","remaining_fraction":0.1},
        {"id":"other","window":"monthly","remaining_fraction":0.25},
        {"id":"other-daily","remaining_fraction":0.5}]}]}"#;
    assert_eq!(read(report), [
        limit(Some("Argon"), "seven_day", 10, None),
        limit(Some("Gemini"), "five_hour", 90, None),
        limit(None, "monthly", 75, None),
        limit(None, "window_1440", 50, None),
    ]);
}

#[test]
fn disabled_amount_only_and_unreadable_buckets_are_left_out() {
    let report = r#"{"command":{"data":{"groups":[{"name":"GeminiBIDI","buckets":[
        {"id":"gemini-5h","window":"5h","remaining_fraction":0.5,"disabled":true},
        {"id":"gemini-credits","remaining_amount":120},
        {"id":"gemini-weekly","window":"weekly","remaining_fraction":1.5},
        {"id":"gemini-weekly","window":"weekly","remaining_fraction":"0.5"},
        {"id":"x","remaining_fraction":0.5},
        {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.4}]}]}}}"#.replace("BIDI", "\u{202e}");
    assert_eq!(read(&report), [limit(Some("Gemini"), "seven_day", 60, None)]);
    assert!(read(r#"{"command":{"data":{}}}"#).is_empty());
    assert!(read(r#"[]"#).is_empty());
}

#[test]
fn a_report_keeps_at_most_sixteen_windows() {
    let bucket = r#"{"id":"gemini-5h","remaining_fraction":0.5}"#;
    let report = format!(r#"{{"groups":[{{"buckets":[{}]}}]}}"#, vec![bucket; 40].join(","));
    assert_eq!(read(&report).len(), 16);
}

#[test]
fn an_api_key_or_a_signed_out_agy_has_no_limits_and_other_failures_say_agys_reason() {
    assert_eq!(outcome(2, b"", b"error: usage is not available with a Gemini API key; see https://aistudio.google.com/usage for the key's usage\n"), Ok(Vec::new()));
    assert_eq!(outcome(1, b"", b"Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.\n"), Ok(Vec::new()));
    assert_eq!(outcome(1, b"", b"\nError: unknown command \"usage\"\x1b\n"), Err("unavailable: unknown command \"usage\"".into()));
    assert_eq!(outcome(-1, b"", b""), Err("unavailable: agy usage failed".into()));
    assert_eq!(outcome(0, b"not json", b""), Err("unavailable: agy usage gave no JSON".into()));
    assert_eq!(outcome(0, br#"{"command":{"data":{"groups":[]}}}"#, b"some log line\n"), Ok(Vec::new()));
}

#[test]
fn a_recorded_run_answers_with_its_windows_or_its_failure() {
    let ran = |code: i64, stdout: &[u8], stderr: &[u8]| Ok(crate::value::list(vec![crate::value::signed(code), crate::value::bytes(stdout), crate::value::bytes(stderr)]).encoded());
    let report = br#"{"command":{"data":{"groups":[{"buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.25,"reset_time":"2026-12-27T00:00:00Z"}]}]}}}"#;
    let answer = |ran| answer(ran, "agy", outcome);
    assert_eq!(answer(ran(0, report, b"")), Outcome::Ok(ChatLimits { windows: vec![limit(Some("Gemini"), "seven_day", 75, Some(WEEK))] }.encoded()));
    assert_eq!(answer(ran(3, b"", b"Error: quota service unavailable\n")), Outcome::Error("unavailable: quota service unavailable".into()));
    assert_eq!(answer(Err(io::ErrorKind::TimedOut.into())), Outcome::Error("expired: agy usage did not answer in time".into()));
    assert!(matches!(answer(Ok(vec![1, 2, 3])), Outcome::Error(_)));
}
