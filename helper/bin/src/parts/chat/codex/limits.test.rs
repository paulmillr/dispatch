//! What a Codex limits read keeps from the App Server's answer and from a rollout (019 codex limits.test.rs).
use super::*;

fn from_api(json: &str) -> Vec<ChatLimitWindow> { answered(&super::super::super::json::read(json.as_bytes()).unwrap()) }

fn limit(name: &str, used: u32, resets: i64) -> ChatLimitWindow { ChatLimitWindow { name: name.into(), used: Some(used), resets_at: Some(resets), group: None } }

fn weekly(used: u32) -> ChatLimitWindow { limit("seven_day", used, 1794530402) }

#[test]
fn a_window_is_named_by_its_length_not_its_slot() {
    assert_eq!(
        from_api(r#"{"rateLimits":{"primary":{"usedPercent":1,"windowDurationMins":10080,"resetsAt":1794530402},"secondary":null}}"#),
        [weekly(1)]
    );
}

#[test]
fn windows_come_shortest_first_and_an_unknown_length_keeps_its_minutes() {
    assert_eq!(
        from_api(r#"{"rateLimits":{"primary":{"usedPercent":9,"windowDurationMins":10080,"resetsAt":1794530402},
                "secondary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":5}}}"#),
        [limit("five_hour", 40, 5), weekly(9)]
    );
    assert_eq!(from_api(r#"{"rateLimits":{"primary":{"usedPercent":3,"windowDurationMins":1440,"resetsAt":5}}}"#), [limit("window_1440", 3, 5)]);
}

#[test]
fn a_window_without_its_length_or_reset_is_dropped() {
    assert!(from_api(r#"{"rateLimits":{"primary":{"usedPercent":3,"windowDurationMins":null,"resetsAt":5}}}"#).is_empty());
    assert!(from_api(r#"{"rateLimits":{"primary":{"usedPercent":3,"windowDurationMins":300,"resetsAt":null}}}"#).is_empty());
    assert!(from_api(r#"{"rateLimits":{"primary":null,"secondary":null}}"#).is_empty());
}

fn token_count(limits: &str) -> String {
    format!(r#"{{"type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{limits}}}}}"#)
}

const RECORDED: &str = r#"{"primary":{"used_percent":PCT,"window_minutes":10080,"resets_at":1794530402},"secondary":null}"#;

#[test]
fn a_rollout_gives_its_newest_recorded_windows() {
    let older = token_count(&RECORDED.replace("PCT", "1.0"));
    let newer = token_count(&RECORDED.replace("PCT", "2.4"));
    assert_eq!(recorded(format!("{older}\n{newer}\n").as_bytes()).unwrap(), [weekly(2)]);
}

#[test]
fn a_newer_record_without_limits_does_not_hide_an_older_one() {
    let older = token_count(&RECORDED.replace("PCT", "1.0"));
    assert_eq!(recorded(format!("{older}\n{}\n", token_count("null")).as_bytes()).unwrap(), [weekly(1)]);
}

#[test]
fn only_token_counts_count_and_a_cut_first_line_is_skipped() {
    let other = format!(r#"{{"type":"response_item","payload":{{"type":"message","rate_limits":{}}}}}"#, RECORDED.replace("PCT", "9"));
    assert!(recorded(other.as_bytes()).is_none());
    assert!(recorded(br#"t","rate_limits":{"primary":{"#).is_none());
    assert!(recorded(b"").is_none());
}

#[test]
fn an_account_without_chatgpt_sign_in_is_no_failure() {
    assert!(signed_out("codex account authentication required to read rate limits"));
    assert!(!signed_out("upstream timed out"));
    assert_eq!(fallback(None, None), Ok(Vec::new()));
    assert_eq!(fallback(None, Some("upstream timed out".into())), Err("upstream timed out".into()));
    let tail = token_count(&RECORDED.replace("PCT", "7"));
    assert_eq!(fallback(Some(tail.as_bytes()), Some("upstream timed out".into())), Ok(vec![weekly(7)]));
}

/// 019 reads the observed size only, even if a rollout grows while it is read.
#[test]
fn a_rollout_append_cannot_extend_the_observed_tail_bound() {
    let mut growing = std::io::Cursor::new(vec![b'x'; TAIL as usize + 1024]);
    assert_eq!(read_tail(&mut growing, TAIL + 20).unwrap().len(), TAIL as usize);
    let mut short = std::io::Cursor::new(b"beforeafter".to_vec());
    assert_eq!(read_tail(&mut short, 6).unwrap(), b"before");
}
