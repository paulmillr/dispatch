//! Plan reviews as Grok Build 1.0.122 draws them at 110 columns, trailing spaces removed.
use super::*;
use crate::parts::chat::claude::menu::Goal;
use super::super::{card, composer, prompt, Mode, Walk};
use messages::api::{ChatReplyOptions, ChatReplyText};

const PLAN: &str = "  c:comment  │  y:copy plan  │  a:approve  │  q:quit plan  │  v:select  │  Tab:prompt";
const COMMENTED: &str = "  c:comment  │  y:copy plan  │  s:send  │  q:quit plan  │  v:select  │  Tab:prompt";
const PROMPT: &str = "  Tab:plan  │  Esc:back";
const NOTED: &str = "  Enter:request changes  │  Tab:plan  │  Esc:back";

fn review(text: &[&str], label: &str, hints: &str) -> Screen {
    let wide = "─".repeat(104);
    let mut rows = vec![String::new(), format!("  ╭─ plan.md {} [↗] ─╮", "─".repeat(88))];
    rows.extend(["1 Harbour plan", "2", "3 1. Read the notes", "4 2. Write the summary", ""].map(|row| format!("  │{row:<104}│")));
    rows.push(format!("  │{wide}│"));
    rows.push(format!("  │{:<104}│", "    a approve  |  s request changes  |  m build in ask  |  c comment  |  y copy plan  |  q quit plan"));
    rows.extend([format!("  ╰{wide}╯"), "    ◆ Waiting for plan approval".into(), String::new(), format!("  ╭{wide}╮")]);
    rows.extend(text.iter().enumerate().map(|(at, row)| format!("  │ {} {row:<102}│", if at == 0 { '❯' } else { ' ' })));
    rows.extend([format!("  ╰{} Fixture One · {label} ─╯", "─".repeat(87 - label.chars().count())), String::new(), hints.into()]);
    Screen { text: rows.join("\n") }
}
fn planned() -> Screen { review(&["Build anything"], "plan approval", PLAN) }
fn asked() -> Screen { review(&[""], "plan approval", PROMPT) }

fn said(step: Step) -> String {
    let keys = |keys: Vec<Input>| keys.into_iter().map(|key| match key {
        Input::Key(key) => format!("{key:?}"),
        Input::Raw(bytes) => String::from_utf8_lossy(&bytes).replace('\x03', "^C"),
        Input::Paste(text) => format!("paste {text:?}"),
        _ => "other".into(),
    }).collect::<Vec<_>>().join(" ");
    match step {
        Step::Keys(all) => keys(all),
        Step::Submit(all) => format!("{}!", keys(all)),
        Step::Wait => "wait".into(),
        Step::Fail(error) => error.to_string(),
        Step::Done(_) => "done".into(),
        Step::Ask(_) => "ask".into(),
    }
}
fn pick(index: u16) -> Reply { Reply::Options(ChatReplyOptions { indices: vec![index] }) }
fn write(text: &str) -> Reply { Reply::Text(ChatReplyText { text: text.into() }) }

/// A message pasted there would go to Grok as what to change in its plan.
#[test]
fn the_box_under_a_plan_is_no_prompt() {
    for screen in [planned(), asked(), review(&["Shorter please"], "plan approval", NOTED), review(&["q"], "commenting L1", "  Enter:save comment  │  Esc:cancel")] {
        assert_eq!((composer(&screen), card(&screen.text)), (None, None), "{}", screen.text);
        let form = prompt(&screen).unwrap();
        assert_eq!((form.approval, form.questions), (false, vec![question()]));
        let send = Goal::Send { text: "hello".into(), mode: Mode::PROMPT, command: false };
        assert_eq!(said(Walk::default().next(&send, &screen, false)), "wait");
        assert!(said(Walk::default().next(&send, &screen, true)).starts_with("not_ready: Grok is waiting for an answer"));
    }
    let working = review(&[""], "plan", "  Shift+Tab:mode  │  Ctrl+x:shortcuts");
    assert!(composer(&working).is_some() && prompt(&working).is_none(), "plan mode alone is no review");
}

#[test]
fn a_decision_is_one_letter_and_only_while_the_plan_has_the_keys() {
    let form = prompt(&planned()).unwrap();
    for (reply, letter) in [(pick(0), "a!"), (pick(1), "q!"), (Reply::Skip, "q!")] {
        assert_eq!(said(Walk::default().answer(&form, &reply, &planned(), false)), letter);
        let mut walk = Walk::default();
        assert_eq!(said(walk.answer(&form, &reply, &asked(), false)), "Tab", "in the box a letter is text");
        assert_eq!(said(walk.answer(&form, &reply, &asked(), false)), "wait");
        assert_eq!(said(walk.answer(&form, &reply, &review(&[""], "plan approval", COMMENTED), false)), letter);
    }
    let begun = review(&["my own"], "plan approval", NOTED);
    assert!(said(Walk::default().answer(&form, &pick(0), &begun, true)).starts_with("terminal_draft: "), "what is typed there stays");
    let commenting = review(&["q"], "commenting L1", "  Enter:save comment  │  Esc:cancel");
    assert!(said(Walk::default().answer(&form, &pick(0), &commenting, true)).starts_with("not_ready: "));
    assert!(said(Walk::default().answer(&form, &pick(2), &planned(), true)).starts_with("invalid_input: "));
}

#[test]
fn words_are_sent_from_the_box_as_what_to_change() {
    let form = prompt(&planned()).unwrap();
    let mut walk = Walk::default();
    let reply = write("Shorter please\n");
    assert_eq!(said(walk.answer(&form, &reply, &planned(), false)), "s");
    // A row above it was drawn anew: a second 's' would be a letter of the words.
    assert_eq!(said(walk.answer(&form, &reply, &planned(), false)), "wait");
    assert_eq!(said(walk.answer(&form, &reply, &asked(), false)), "paste \"Shorter please\"");
    assert_eq!(said(walk.answer(&form, &reply, &asked(), false)), "wait");
    assert_eq!(said(walk.answer(&form, &reply, &review(&["Shorter please"], "plan approval", NOTED), false)), "Enter!");
    // Grok would run a command there.
    let mut walk = Walk::default();
    assert_eq!(said(walk.answer(&form, &write("/new"), &asked(), false)), "paste \"```\\n/new\\n```\"");
    assert!(said(walk.answer(&form, &write("/new"), &review(&["else"], "plan approval", NOTED), true)).starts_with("input: "));
    let mut walk = Walk::default();
    assert_eq!(said(walk.answer(&form, &reply, &planned(), false)), "s");
    assert!(said(walk.answer(&form, &reply, &planned(), true)).starts_with("input: "), "the key did nothing");
    assert!(said(Walk::default().answer(&form, &write("  "), &planned(), true)).starts_with("invalid_input: "));
}

/// Ctrl+C does nothing there, so the plan goes first and then the turn.
#[test]
fn stop_gives_the_plan_up() {
    let stop = |screen: &Screen, settled| said(Walk::default().next(&Goal::Stop, screen, settled));
    assert_eq!((stop(&planned(), false), stop(&planned(), true), stop(&asked(), true)), ("wait".into(), "q".into(), "Tab".into()));
    assert!(stop(&review(&["my own"], "plan approval", NOTED), true).starts_with("terminal_draft: "));
}
