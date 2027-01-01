//! `chat.limits` for Grok: the plan's usage as the user's own grok reports it with `grok usage --json` (1.0.122's guide,
//! "Your plan's usage as JSON"): no conversation, no model request. The session's own executable runs it, in the session's
//! HOME and GROK_HOME with the session's proxy settings, so it reads the account that session uses. Nothing of Grok's is
//! read or written by the helper, and only the period, the share used and the reset are kept. docs/security.md, Agent chat.
use super::super::{date, json};
use ::json::Json;
use messages::api::ChatLimitWindow;

/// The session's variables the run takes over beside agy's (agy::limits::run). XAI_API_KEY is not among them: a plan
/// belongs to a sign-in.
pub(crate) const ENVIRONMENT: [&str; 1] = ["GROK_HOME"];

/// Exit 0: the report's window; none where the account has no plan of its own to tell of (an API key, a team's limits, no
/// sign-in). Anything else fails with Grok's own first line.
pub(crate) fn outcome(code: i64, stdout: &[u8], stderr: &[u8]) -> Result<Vec<ChatLimitWindow>, String> {
    let said = [stderr, stdout].map(String::from_utf8_lossy).concat();
    if code == 0 && let Ok(report) = json::read(stdout) {
        return Ok(window(&report).into_iter().collect());
    }
    if said.contains("managed by your team") || said.to_lowercase().contains("not signed in") {
        return Ok(Vec::new());
    }
    let line = said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    let line = line.strip_prefix("Error: ").unwrap_or(line).replace('`', "");
    Err(format!("unavailable: {}", chat_core::limits::plain(&line, 200).unwrap_or_else(|| "grok usage failed".into())))
}

fn window(report: &Json) -> Option<ChatLimitWindow> {
    if report.get("status").and_then(Json::text) != Some("ok") {
        return None;
    }
    let used = match report.get("usedPercent")? {
        Json::Number(used) => *used as f64,
        Json::Decimal(used) => used.parse().ok()?,
        _ => return None,
    };
    // A month has no one length: Grok's own word for it.
    let name = match report.get("period")?.text()? {
        "weekly" => "seven_day",
        "monthly" => "Monthly",
        _ => return None,
    };
    Some(ChatLimitWindow {
        name: name.into(),
        used: (0.0..=1000.0).contains(&used).then(|| used.round() as u32),
        resets_at: report.get("resetsAt").and_then(Json::text).and_then(date::parse).map(|ms| ms.div_euclid(1000)).filter(|at| *at > 0),
        group: None,
    }).filter(|window| window.used.is_some())
}

#[test]
fn a_report_is_one_window_or_none() {
    let read = |json: &str| outcome(0, json.as_bytes(), b"").unwrap();
    let report = |period: &str, used: &str, resets: &str| {
        format!(r#"{{"status":"ok","plan":"Pro","period":{period},"usedPercent":{used},"resetsAt":{resets},"payAsYouGo":{{"mode":"disabled"}},"partialFailure":null}}"#)
    };
    let window = |name: &str, used, resets_at| vec![ChatLimitWindow { name: name.into(), used: Some(used), resets_at, group: None }];
    // 2026-12-27T00:00:00Z.
    assert_eq!(read(&report(r#""weekly""#, "42.5", r#""2026-12-27T00:00:00Z""#)), window("seven_day", 43, Some(1_798_329_600)));
    assert_eq!(read(&report(r#""monthly""#, "7", "null")), window("Monthly", 7, None));
    for nothing in [report("null", "42", "null"), report(r#""weekly""#, "null", "null"), report(r#""weekly""#, "-1", "null"),
        r#"{"status":"apiKey"}"#.into(), r#"{"status":"managedByTeam"}"#.into(), "[]".into()] {
        assert!(read(&nothing).is_empty(), "{nothing}");
    }
}

#[test]
fn an_account_without_a_plan_has_none_and_a_failure_says_why() {
    assert_eq!(outcome(0, b"Usage limits are managed by your team.\n", b""), Ok(Vec::new()));
    assert_eq!(outcome(1, b"", b"You are not signed in. Run `grok login`.\n"), Ok(Vec::new()));
    let here = b"Error: `grok usage` can't show your plan's usage here yet. Run /usage inside grok instead.\n";
    assert_eq!(outcome(1, b"", here), Err("unavailable: grok usage can't show your plan's usage here yet. Run /usage inside grok instead.".into()));
    assert_eq!(outcome(-1, b"", b""), Err("unavailable: grok usage failed".into()));
}
