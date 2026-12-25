use super::super::codex::native::menu::{Answer, Input, Menu, Step};
use super::menu::*;
use term::Key;
#[path = "../../../../term/src/fixture.rs"]
mod fixture;

/// Claude's switch confirmation for Fable 5.1 as a recorded session drew it (term/fixtures/claude.stream, PROVENANCE.md):
/// the highlight on Yes, then on No once Claude redrew it after the arrow.
fn switch() -> (Screen, Screen) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures/claude.stream");
    let (mut term, mut shown) = (None::<term::Term>, Vec::new());
    for record in fixture::file(path.to_str().unwrap()) {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => term = Some(term::Term::new(term::Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Default::default() })),
            ("size", Some(t)) => { t.resize(record.number(0) as u16, record.number(1) as u16); }
            ("out", Some(t)) => { t.feed(&record.bytes); }
            _ => continue,
        }
        let screen = crate::native::shown(term.as_ref().unwrap());
        if confirmation(&screen.text).is_some_and(|c| c.title == "Switch model?" && c.choices[0].name == "Yes, switch to Fable 5.1") {
            shown.push(screen);
        }
    }
    let on = |name: &str| shown.iter().find(|s| confirmation(&s.text).unwrap().selected == name).map(|s| Screen { text: s.text.clone(), cursor: s.cursor, faint_tail: s.faint_tail }).unwrap();
    (on("Yes, switch to Fable 5.1"), on("No, go back"))
}

/// The walk's next step on `screen`, `settled` as core's 1 s settle sample (true) or a 40 ms sample (false).
fn step(walk: &mut Walk, goal: &Goal, screen: &Screen, settled: bool) -> Step {
    walk.settled = Some(settled);
    walk.next("", "idle", None, goal, screen)
}

/// Declining a switch sends the arrow, then waits while Claude has not redrawn the highlight yet (samples before it
/// are not a changed confirmation), and enters once it moved; a highlight that never moved by the settle mark fails
/// (upstream menu.rs).
#[test]
fn declining_a_switch_waits_for_the_highlight_to_move() {
    let (yes, no) = switch();
    let goal = Goal::Select { model: "fable".into(), effort: Some("high".into()) };
    let asked = || {
        let mut walk = Walk::at(goal.clone(), confirmation(&yes.text), None);
        assert!(matches!(walk.answer(vec![("confirmation".into(), Answer::Options(vec![1]))]).as_deref(), Ok([Input::Key(Key::Down)])));
        walk
    };
    let mut walk = asked();
    assert!(matches!(step(&mut walk, &goal, &yes, false), Step::Wait));
    assert!(matches!(step(&mut walk, &goal, &no, false), Step::Keys(keys) if matches!(keys.as_slice(), [Input::Key(Key::Enter)])));
    let mut walk = asked();
    assert!(matches!(step(&mut walk, &goal, &yes, true), Step::Fail(_)));
}

/// A confirmation with fewer choices than the answer names is refused, never indexed: when answered and when entered.
#[test]
fn a_malformed_switch_confirmation_is_refused_not_indexed() {
    let (_, no) = switch();
    let goal = Goal::Select { model: "fable".into(), effort: Some("high".into()) };
    let malformed = || {
        let mut scope = confirmation(&no.text).unwrap();
        scope.choices.pop();
        scope
    };
    let mut walk = Walk::at(goal.clone(), Some(malformed()), None);
    let refused = walk.answer(vec![("confirmation".into(), Answer::Options(vec![1]))]).err().map(|e| e.to_string());
    assert_eq!(refused.as_deref(), Some("changed: Claude's confirmation changed"));
    let mut walk = Walk::at(goal.clone(), Some(malformed()), Some(1));
    assert!(matches!(step(&mut walk, &goal, &no, true), Step::Fail(_)));
}


/// The upstream /model fixture: a reported model id selects its named non-default row.
fn model_rows() -> Screen {
    Screen { text: format!("❯ /model\n{}\n Select model\n Switch between Claude models.\n\n \
        ❯ 1. Default (recommended) ✔  Opus 5.5 · Most capable for complex work\n   \
        2. Fable 5.1                 Fable 5.1 · Best for everyday tasks\n   \
        3. Sonnet 5.5                Sonnet 5.5 · Fastest\n\n \
        ● High effort (default) ← → to adjust\n\n \
        Enter to confirm · s to use this session only · Esc to cancel\n", "▔".repeat(40)),
        cursor: (0, 0), faint_tail: false }
}

#[test]
fn a_model_id_selects_the_row_naming_it() {
    assert_eq!(read(&model_rows().text).map(|view| view.choices.len()), Some(3));
    let goal = Goal::Select { model: "claude-fable-5-1".into(), effort: Some("high".into()) };
    let mut walk = Walk::default();
    assert!(matches!(step(&mut walk, &goal, &model_rows(), false), Step::Wait));
    assert!(matches!(step(&mut walk, &goal, &model_rows(), false), Step::Keys(keys) if matches!(keys.as_slice(), [Input::Key(Key::Down)])));
}

#[test]
fn an_unlisted_model_closes_the_menu_before_failing() {
    let goal = Goal::Select { model: "claude-nova-9".into(), effort: Some("high".into()) };
    let mut walk = Walk::default();
    assert!(matches!(step(&mut walk, &goal, &model_rows(), false), Step::Wait));
    assert!(matches!(step(&mut walk, &goal, &model_rows(), false), Step::Keys(keys) if matches!(keys.as_slice(), [Input::Key(Key::Escape)])));
    assert!(matches!(step(&mut walk, &goal, &model_rows(), true), Step::Wait));
    let rule = "─".repeat(60);
    let composer = Screen { text: format!("Claude Code\n{rule}\n❯ \n{rule}\n  ⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for\n"), cursor: (2,2), faint_tail: false };
    assert!(matches!(step(&mut walk, &goal, &composer, true), Step::Fail(error) if error.to_string().starts_with("changed:")));
}

/// The very message, pasted and never submitted (its helper was killed before the Return): only the Return is missing.
/// Words of the user's own, a command, or the same words beside others are left alone.
#[test]
fn a_message_left_in_the_prompt_is_submitted_and_not_pasted_again() {
    let goal = |text: &str, command| Goal::Send { text: text.into(), mode: messages::api::ChatMode::PROMPT, command };
    let mut walk = Walk::default();
    let shown = composer("run the tests and tell me");
    let message = goal("run the tests\nand tell me", false);
    assert!(matches!(step(&mut walk, &message, &shown, false), Step::Wait));
    let Step::Submit(keys) = step(&mut walk, &message, &shown, true) else { panic!("not submitted") };
    assert!(matches!(keys[..], [Input::Key(Key::Enter)]));
    assert!(matches!(step(&mut walk, &message, &composer(""), true), Step::Done(_)));
    for (goal, shown) in [(goal("run the tests", false), "run the tests and tell me"), (goal("/clear", true), "/clear")] {
        let refused = step(&mut Walk::default(), &goal, &composer(shown), true);
        assert!(matches!(&refused, Step::Fail(error) if error.to_string().starts_with("terminal_draft: ")));
    }
}

fn composer(content: &str) -> Screen {
    let rule = "─".repeat(60);
    let footer = "⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for";
    Screen {
        text: format!("Claude Code\n{rule}\n❯ {content}\n{rule}\n  {footer}\n"),
        cursor: (2 + content.chars().count() as u16, 2),
        faint_tail: false,
    }
}

/// A send refused only because Claude's own prompt already holds text names that text (`terminal_draft`, 0.1.9
/// 10df29d1e); a busy session or a faint suggestion is not blamed on the prompt.
#[test]
fn a_draft_already_in_claudes_prompt_refuses_the_send_as_a_terminal_draft() {
    let goal = Goal::Send { text: "hello".into(), mode: messages::api::ChatMode::PROMPT, command: false };
    let mut walk = Walk::default();
    // Right after a message the prompt still shows that one: text is believed once it has stayed.
    assert!(matches!(step(&mut walk, &goal, &composer("draft"), false), Step::Wait));
    let refused = step(&mut walk, &goal, &composer("draft"), true);
    let Step::Fail(error) = &refused else { panic!("not refused") };
    assert!(error.to_string().starts_with("terminal_draft: ") && error.to_string().contains("“draft”"), "{error}");
    let busy = Walk::default().next("s", "busy", None, &goal, &composer("draft"));
    let Step::Fail(error) = &busy else { panic!("busy not refused") };
    assert!(error.to_string().starts_with("input: "), "{error}");
    let mut suggestion = composer("try this");
    suggestion.faint_tail = true;
    suggestion.cursor = (2, 2);
    let shown = step(&mut Walk::default(), &goal, &suggestion, false);
    assert!(!matches!(&shown, Step::Fail(error) if error.to_string().starts_with("terminal_draft")), "a suggestion is not a draft");
}

/// A Stop that comes as the turn ends, or a second one, has nothing left to stop: done, no refusal and no Escape typed
/// into the idle prompt (agy's `stop`). While the footer still says a turn runs, it waits for the status to say so.
#[test]
fn a_stop_after_the_turn_ended_is_done() {
    let stop = |status: &str, shown: &Screen| Walk::default().next("s", status, None, &Goal::Stop, shown);
    assert!(matches!(stop("idle", &composer("")), Step::Done(_)));
    assert!(matches!(stop("idle", &composer("draft")), Step::Done(_)), "what the user typed stays");
    let mut running = composer("");
    running.text = running.text.replace("gh auth login for", "esc to interrupt");
    assert!(matches!(stop("idle", &running), Step::Wait));
    assert!(matches!(stop("busy", &running), Step::Submit(keys) if matches!(keys.as_slice(), [Input::Key(Key::Escape)])));
    let Step::Fail(error) = stop("waiting", &composer("")) else { panic!("a question waits for its answer") };
    assert!(error.to_string().starts_with("input: "), "{error}");
}

/// A queued message sent as the turn ends can find Claude's faint suggestion while the status still says busy: that is
/// no draft, so it waits for the turn's end like an empty prompt.
#[test]
fn a_queued_message_waits_past_a_suggestion_while_the_turn_ends() {
    let goal = Goal::Send { text: "hello".into(), mode: messages::api::ChatMode::PROMPT, command: false };
    let mut suggestion = composer("try this");
    (suggestion.faint_tail, suggestion.cursor) = (true, (2, 2));
    for shown in [composer(""), suggestion] {
        assert!(matches!(Walk::default().next("s", "busy", None, &goal, &shown), Step::Wait));
    }
}

/// A send while Claude is neither idle nor working (still starting) is refused as `input`, which the app sends once more
/// (0.1.9 Mobile/Tests/ChatSessionTests.swift:828 testAPromptRefusedWhileTheAgentStartsIsSentOnceMore, the helper's half).
#[test]
fn a_send_while_claude_starts_is_refused_as_input() {
    let goal = Goal::Send { text: "hello".into(), mode: messages::api::ChatMode::PROMPT, command: false };
    for status in ["starting", ""] {
        let Step::Fail(error) = Walk::default().next("s", status, None, &goal, &composer("")) else { panic!("{status:?}: not refused") };
        assert!(error.to_string().starts_with("input: "), "{status:?}: {error}");
    }
}

/// Claude Code 2.1.321's `/usage` panel at 72 columns (figures made up), under the conversation's banner (0.1.9 a20847a97).
fn panel(loading: bool) -> Screen {
    let limits = if loading {
        "   Loading usage…\n".to_owned()
    } else {
        [
            "   Current week (all models)",
            "   ████▌                                              9% used",
            "   Resets Jan 4 at 9am (Etc/UTC)",
            "",
            "   Current week (Example)",
            "   ██                                                 4% used",
            "   Resets Jan 4 at 9am (Etc/UTC)",
            "",
            "   What's contributing to your usage?",
            "   Approximate · sessions on this machine only",
            "",
            "   61%  Start fresh when you switch tasks · run /clear",
            "",
            "   f to fix 1 of 1 · d to day · w to week",
            "",
            "   Usage credits",
            "   Usage credits are off · /usage-credits to turn them on",
            "",
        ]
        .join("\n")
    };
    Screen {
        text: format!(
            " ▐▛███▜▌   Claude Code v2.1.321\n\n   Settings  Status   Config   Usage   Stats\n\n   Session\n\n   \
             Total cost:            $0.0000\n   Total duration (API):  0s\n\n{limits}\n   Esc to cancel\n\n\n"
        ),
        cursor: (0, 0),
        faint_tail: false,
    }
}

fn escape(step: &Step) -> bool {
    matches!(step, Step::Keys(keys) if matches!(keys.as_slice(), [Input::Key(Key::Escape)]))
}

#[test]
fn usage_panel_reads_as_its_report() {
    let (report, loading) = usage(&panel(false).text).expect("the usage panel");
    assert!(!loading);
    assert_eq!(
        report,
        "Session\n\nTotal cost: $0.0000\nTotal duration (API): 0s\n\nCurrent week (all models)\n9% used\n\
         Resets Jan 4 at 9am (Etc/UTC)\n\nCurrent week (Example)\n4% used\nResets Jan 4 at 9am (Etc/UTC)\n\n\
         What's contributing to your usage?\nApproximate · sessions on this machine only\n\n\
         61% Start fresh when you switch tasks · run /clear\n\nUsage credits\n\
         Usage credits are off · /usage-credits to turn them on"
    );
    assert!(usage(&panel(true).text).is_some_and(|(_, loading)| loading));
    // A composer is no settings panel.
    assert_eq!(usage(&composer("").text), None);
}

/// After Enter: the settled, loaded panel is read, Escape closes it (the only key), and the report is the result once
/// the composer is back; a frame between changes waits.
#[test]
fn usage_is_read_then_closed() {
    let mut reading = Usage::default();
    assert!(matches!(reading.step(None, &panel(false), false), Step::Wait));
    assert!(matches!(reading.step(None, &panel(true), true), Step::Wait), "loading");
    assert!(escape(&reading.step(None, &panel(false), true)));
    assert!(matches!(reading.step(None, &panel(false), false), Step::Wait), "Escape not drawn yet");
    assert!(escape(&reading.step(None, &panel(false), true)), "Escape again on a settled panel");
    let Step::Done(menu) = reading.step(None, &composer(""), false) else { panic!("done once the composer is back") };
    let (title, text) = menu.result.expect("the report");
    assert_eq!(title, "Usage");
    assert!(text.starts_with("Session\n\nTotal cost: $0.0000") && text.contains("9% used"));
    // Escape that never closes it: the report is the result all the same, after three.
    let mut stuck = Usage::default();
    for _ in 0..3 {
        assert!(escape(&stuck.step(None, &panel(false), true)));
    }
    assert!(matches!(stuck.step(None, &panel(false), true), Step::Done(Menu { result: Some(_), .. })));
}

/// A typed `/usage` goes through the walk: Enter, then the panel is read and its report is the walk's result; a
/// `/usage` that opens no panel is a typed command like any other.
#[test]
fn a_typed_usage_reads_its_panel() {
    let goal = Goal::Send { text: "/usage".into(), mode: messages::api::ChatMode::PROMPT, command: true };
    let mut walk = Walk::default();
    assert!(matches!(step(&mut walk, &goal, &composer(""), true), Step::Keys(_)), "paste");
    assert!(matches!(step(&mut walk, &goal, &composer("/usage"), true), Step::Keys(_)), "Enter, not a submit");
    assert!(escape(&step(&mut walk, &goal, &panel(false), true)));
    assert!(matches!(step(&mut walk, &goal, &composer(""), false), Step::Done(Menu { result: Some(_), .. })));
    let mut walk = Walk::default();
    step(&mut walk, &goal, &composer(""), true);
    step(&mut walk, &goal, &composer("/usage"), true);
    let mut last = step(&mut walk, &goal, &composer(""), true);
    for _ in 0..3 {
        if matches!(last, Step::Done(_)) { break }
        last = step(&mut walk, &goal, &composer(""), true);
    }
    assert!(matches!(last, Step::Done(Menu { result: None, .. })), "no panel: a typed command");
}

/// Same in 0.1.9: the app's next queued prompt can reach Claude while it is still busy
/// with the prompt before (the app's state lags Claude's screen by a frame). It waits for that turn to end, then goes,
/// as Claude would take it typed then; a draft in Claude's own prompt still refuses it.
#[test]
fn a_queued_prompt_reaching_a_busy_claude_waits_for_its_turn_to_end() {
    let goal = Goal::Send { text: "next".into(), mode: messages::api::ChatMode::PROMPT, command: false };
    let mut walk = Walk::default();
    assert!(matches!(walk.next("", "busy", None, &goal, &composer("")), Step::Wait));
    assert!(matches!(walk.next("", "idle", None, &goal, &composer("")), Step::Keys(_)));
}


/// Claude 2.1.352's /model: a line under the title, lowercase hints, the custom model last.
#[test]
fn claude_21352_model_menu_reads_with_lowercase_hints() {
    let text = format!("{}\n  Select model\n  Your pick is the default for new sessions. For other models, use --model.\n\n    \
        1. Default (recommended)  Use the default model (currently Opus 5.5) · $4/$20 per Mtok\n    \
        2. Opus                   Opus 5.5 · For complex work and everyday tasks · $4/$20 per Mtok\n  \
        ❯ 3. dispatch-fixture ✔     Custom model\n\n  \
        ● High effort (default) ←/→ to adjust\n\n  \
        ↑/↓ to navigate · s to use this session only · enter to save · esc to cancel\n", "▔".repeat(40));
    let view = read(&text).expect("Claude 2.1.352 model menu");
    assert_eq!(view.choices.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Default", "Opus", "dispatch-fixture"]);
    assert_eq!(view.selected, "dispatch-fixture");
    assert_eq!(view.effort.as_deref(), Some("high"));
    assert!(view.choices[2].current && view.choices[0].default);
}

#[test]
fn claude_21331_confirmation_accepts_exactly_one_footer() {
    let (screen, _) = switch();
    let footer = "Enter to confirm · Esc to cancel";
    let accepted = format!("{}\n{footer}", screen.text.trim_end());
    assert_eq!(confirmation(&accepted).expect("Claude confirmation").choices.len(), 2);
    assert!(confirmation(&format!("{accepted}\n{footer}")).is_none());
}

#[test]
fn claude_21332_usage_accepts_a_footer_with_multiple_key_hints() {
    let panel = "Settings  Status  Config  Usage  Stats\n\nSession\nEstimated cost: $0.0040\n←/→ to switch · Esc to close";
    assert_eq!(usage(panel), Some(("Session\nEstimated cost: $0.0040".into(), false)));
    assert!(usage(&panel.replace("Esc to close", "d to day")).is_none());
    assert_eq!(usage(&panel.replace("Esc to close", "esc to close")), Some(("Session\nEstimated cost: $0.0040".into(), false)), "Claude 2.1.352");
}

/// A fresh session's screen (Claude Code 2.1.352's banner, composer and footer); `second` is its banner's second row.
fn fresh(second: &str, footer: &str) -> String {
    let rule = "─".repeat(60);
    format!(" ▐▛███▜▌   Claude Code v2.1.352\n▝▜█████▛▘  {second}\n  ▘▘ ▝▝    ~/work\n\n{rule}\n❯ \n{rule}\n  {footer}\n")
}

#[test]
fn a_fresh_session_names_its_model_and_effort_on_screen() {
    let read = |second: &str, footer: &str| startup(&fresh(second, footer)).map(|s| (s.model, s.effort));
    let some = |model: &str, effort: Option<&str>| Some((model.to_owned(), effort.map(str::to_owned)));
    assert_eq!(read("Fable 5.2 · Claude Max", "? for shortcuts"), some("claude-fable-5-2", None));
    assert_eq!(read("Opus 5.5 with high effort · Claude Max", "? for shortcuts"), some("claude-opus-5-5", Some("high")));
    assert_eq!(read("Sonnet 5.5 (1M context) · API Usage Billing", "? for shortcuts"), some("claude-sonnet-5-5", None));
    assert_eq!(read("Opus 5.5 (1M context) with xhigh effort · Claude Max", "? for shortcuts"), some("claude-opus-5-5", Some("xhigh")));
    // The live footer's effort wins over the banner's.
    assert_eq!(read("Opus 5.5 with high effort · Claude Max", "● low · /effort"), some("claude-opus-5-5", Some("low")));
    // A model named in other words is not read, nor its footer's effort alone.
    assert_eq!(read("dispatch-fixture · API Usage Billing", "? for shortcuts"), None);
    assert_eq!(read("dispatch-fixture · API Usage Billing", "● high · /effort"), None);
}

#[test]
fn the_banner_is_read_only_while_nothing_was_sent() {
    let rule = "─".repeat(60);
    let banner = " ▐▛███▜▌   Claude Code v2.1.352\n▝▜█████▛▘  Fable 5.2 · Claude Max\n  ▘▘ ▝▝    ~/work\n";
    // A sent message between the banner and the composer: a /model since would be in the transcript.
    let sent = format!("{banner}\n❯ hello\n\n● Hi.\n\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n");
    assert_eq!(startup(&sent), None);
    // No composer (a dialog, a menu), or no banner on screen any more.
    assert_eq!(startup(&format!("{banner}\n Do you trust the files in this folder?\n ❯ 1. Yes, proceed\n   2. No, exit\n")), None);
    assert_eq!(startup(&format!("● Hi.\n\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n")), None);
    assert_eq!(startup(""), None);
}
