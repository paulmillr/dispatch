//! Minimal mode as Grok Build 1.0.122 and 2.0.31 draw it at 100 columns, trailing spaces removed.
use super::super::{composer, context, halted, mode, model, pursued, prompt, shown, Conversation, Facts, Mode, Reply, Screen, Step, Walk};
use crate::parts::chat::{claude::menu::Goal, codex::native::menu::Input};

const WELCOME: &[&str] = &["╭──────────────────────────────╮", "│ Grok Build  2.0.31           │", "│ /help for commands           │", "╰──────────────────────────────╯", ""];
const IDLE: &str = "minimal · /help";
const FACTS: &str = "Fixture One · 180 / 200k (0%) · ctrl+o transcript";
const WORKING: &str = "⠴ Responding… 1.4s                                                                         1.5s ⇣180";
const ONE: &str = "01a2d098-0e7a-7360-9760-ffc66be6fbc4";
const TWO: &str = "01a2d098-3433-7a91-be8c-ee60e55bc40c";

fn screen(said: &[&str], live: &[&str]) -> Screen {
    Screen { text: [WELCOME, said, live, &["", ""]].concat().join("\n") }
}
fn live(rows: &[&str]) -> Screen { screen(&["❯ hello", "", "Grok fixture reply: hello", "Worked for 0.4s"], rows) }
fn read(screen: &Screen) -> Option<(String, bool, bool)> { composer(screen).map(|shown| (shown.text, shown.busy, shown.queued)) }
fn said(text: &str) -> Option<(String, bool, bool)> { Some((text.into(), false, false)) }
fn send(text: &str, mode: Mode, command: bool) -> Goal { Goal::Send { text: text.into(), mode, command } }
fn keys(step: Step) -> String {
    let keys = |all: Vec<Input>| all.into_iter().map(|key| match key {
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

#[test]
fn the_prompt_is_what_stands_between_groks_own_two_rows() {
    assert_eq!(read(&live(&[IDLE, "❯", FACTS])), said(""));
    assert_eq!(read(&live(&[IDLE, "❯ two", "", "  lines", FACTS])), said("two lines"));
    assert_eq!(read(&live(&["minimal · /fullscreen to go back · /help", "❯ typed", FACTS])), said("typed"), "after a switch");
    assert_eq!(read(&live(&["◎ 1 command still running", "❯", FACTS])), said(""), "a task left running is no turn");
    assert_eq!(read(&live(&[WORKING, "❯", FACTS])), Some((String::new(), true, false)));
    assert_eq!(read(&live(&[WORKING, "❯", "Fixture One · 1.3k / 200k (1%) · 1 queued · /queue · ctrl+o transcript"])), Some((String::new(), true, true)));
    // Cut on a narrow pane; before the first message; Ctrl+C pressed once; a status line of the user's own.
    for under in ["Fixture One · 180 / 200k (0%) · ctrl+o transc…", "Fixture One · ctrl+o transcript", "press Ctrl+c again to quit", "Fixture One · 180 / 200k (0%) · ctrl+o transcript\nwork │ 2% ctx\nmore"] {
        assert_eq!(read(&live(&[IDLE, "❯ typed", under])), said("typed"), "{under}");
    }
    // The list a command opens takes the facts' place.
    let rule = "─".repeat(100);
    let list = live(&[IDLE, "❯ /model Fixture Deep high", &rule, "❯ High", " ↑/↓ navigate · enter confirm · esc cancel"]);
    assert_eq!(read(&list), said("/model Fixture Deep high"));
}

/// A reply can hold whatever a prompt looks like: a message pasted for one would go anywhere.
#[test]
fn nothing_in_the_conversation_is_taken_for_the_prompt() {
    for rows in [&["a reply's last line", "❯ typed", FACTS][..], &[IDLE, "❯ typed", "words · of a reply"], &[IDLE, "❯ typed", "a reply", FACTS], &[IDLE, "❯ typed"], &["❯ typed", FACTS], &[FACTS]] {
        assert_eq!(read(&live(rows)), None, "{rows:?}");
    }
    assert_eq!(read(&live(&["sam@harbour ~/work", "❯ ls"])), None, "a shell's prompt once Grok is gone");
    let old = live(&[IDLE, "❯ an old prompt", FACTS, "a picker", "1", "2", "3", "4", "5"]);
    assert_eq!(read(&old), None, "not at the bottom");
}

/// Its first row has the mark though its beginning is out of sight, and a bar at the edge says so.
#[test]
fn a_prompt_longer_than_its_room_shows_a_part() {
    let text = (1..=60).map(|n| format!("word{n}")).collect::<Vec<_>>().join(" ");
    let rows = ["❯ word20 word21 word22", "  word23 word24 word25             ▄", "  word26 word27 word28             █", "  word29 word30                    █"];
    let part = live(&[&[IDLE][..], &rows, &[FACTS]].concat());
    let shown = composer(&part).unwrap();
    assert!(shown.cut && shown.text.starts_with("word20") && shown.text.ends_with("word30") && !shown.text.contains('█'), "{shown:?}");
    let mut walk = Walk::default();
    assert!(keys(walk.next(&send(&text, Mode::PROMPT, false), &live(&[IDLE, "❯", FACTS]), false)).starts_with("paste"));
    assert_eq!(keys(walk.next(&send(&text, Mode::PROMPT, false), &part, false)), "Enter!");
    assert!(!composer(&live(&[IDLE, "❯ a █", "  b", FACTS])).unwrap().cut, "a block that was typed");
}

#[test]
fn the_row_of_facts_names_the_model_the_mode_and_the_context() {
    let under = |facts: &str| live(&[IDLE, "❯", facts]);
    let plain = under(FACTS);
    assert_eq!((model(&plain), mode(&plain), context(&plain)), (Some(("Fixture One".into(), None)), None, Some((180, 200_000))));
    let deep = under("Fixture Deep (high) · always-approve · 1.3k / 1M (1%) · ctrl+o transcript");
    assert_eq!((model(&deep), mode(&deep), context(&deep)), (Some(("Fixture Deep".into(), Some("high".into()))), Some("always-approve".into()), Some((1300, 1_000_000))));
    assert_eq!(mode(&under("Fixture One · auto · 180 / 200k (0%) · ctrl+o transcript")).as_deref(), Some("auto-review"));
    assert_eq!(mode(&under("Fixture One · plan · 180 / 200k (0%) · ctrl+o transcript")).as_deref(), Some("plan"));
    // The first row is the conversation's, not Grok's.
    let words = Screen { text: format!("3 / 4 of it is done\n{}", live(&[WORKING, "❯", "Fixture One · ctrl+o transcript"]).text) };
    assert_eq!((context(&words), pursued(&words)), (None, None));
}

#[test]
fn cards_are_answered_without_hints_or_a_foot() {
    let command = live(&["◆ Fixture command… 2.7s                          3.0s ⇣180", "┃", "┃  ›  Fixture command", "┃  │ echo ran", "┃", "┃  2 (●) Yes, proceed", "┃  3 (○) No, reject (type to add feedback)", "┃"]);
    assert!(prompt(&command).unwrap().approval && composer(&command).is_none());
    let status = Screen { text: format!("{}\nwork │ 2% ctx", command.text.trim_end()) };
    assert!(prompt(&status).unwrap().approval, "over a status line of the user's own");
    let asked = |last: &str| live(&["◆ Waiting for answers: Which colour?… 0.2s ⇣180", "┃", "┃  Which colour?", "┃", "┃  1 (○) Red", "┃  2 (○) Blue", last]);
    let form = prompt(&asked("┃  z (○) Type your answer here")).unwrap();
    assert!(!form.approval && form.questions[0].custom && form.questions[0].options.len() == 2, "{form:?}");
    // In one's own words: the field has no bar before it.
    let words = Reply::Text(messages::api::ChatReplyText { text: "dark green".into() });
    let mut walk = Walk::default();
    assert_eq!(keys(walk.answer(&form, &words, &asked("┃  z (○) Type your answer here"), false)), "z");
    assert_eq!(keys(walk.answer(&form, &words, &asked("   z (●) ❯"), false)), "paste \"dark green\"");
    assert_eq!(keys(walk.answer(&form, &words, &asked("   z (●) ❯ dark green"), false)), "Enter!");
    assert!(prompt(&live(&["┃", "┃  Rewind to which turn?", "┃  · hello", "┃"])).is_none(), "no question of the agent's");
}

/// A card takes the prompt's place. One over a prompt is in a reply: answering it would type into that prompt.
#[test]
fn a_card_a_reply_quotes_is_no_card() {
    let card = ["┃", "┃  ›  Fixture command", "┃  2 (●) Yes, proceed", "┃  3 (○) No, reject (type to add feedback)", "┃"];
    let plan = [IDLE, "Waiting for plan approval", "a approve · s request changes · q quit plan"];
    for quoted in [&card[..], &plan] {
        for status in [IDLE, WORKING] {
            let over = live(&[quoted, &["Worked for 0.4s", status, "❯", FACTS]].concat());
            assert!(prompt(&over).is_none() && composer(&over).is_some(), "{}", over.text);
        }
    }
}

#[test]
fn a_plan_is_reviewed_by_its_letters_or_in_its_one_row() {
    let review = |rows: &[&str]| live(&[&["# Harbour plan", "", IDLE, "Waiting for plan approval"], rows].concat());
    let (planned, empty) = (review(&["a approve · s request changes · q quit plan"]), review(&["tab plan · esc back"]));
    let form = prompt(&planned).unwrap();
    assert!(composer(&planned).is_none() && composer(&empty).is_none());
    assert!(keys(Walk::default().next(&send("hello", Mode::PROMPT, false), &empty, true)).starts_with("not_ready: Grok is waiting for an answer"));
    let pick = |index| Reply::Options(messages::api::ChatReplyOptions { indices: vec![index] });
    assert_eq!(keys(Walk::default().answer(&form, &pick(0), &planned, false)), "a!");
    assert_eq!(keys(Walk::default().answer(&form, &pick(1), &planned, false)), "q!");
    for (notes, held) in [("use fewer words", "use fewer words"), ("one\ntwo\nthree\nfour", "[Pasted: 4 lines]")] {
        let reply = Reply::Text(messages::api::ChatReplyText { text: notes.into() });
        let mut walk = Walk::default();
        assert_eq!(keys(walk.answer(&form, &reply, &planned, false)), "s");
        assert_eq!(keys(walk.answer(&form, &reply, &empty, false)), format!("paste {notes:?}"));
        assert_eq!(keys(walk.answer(&form, &reply, &review(&["enter request changes · tab plan · esc back", held]), false)), "Enter!");
    }
    assert!(prompt(&live(&["Waiting for plan approval", "a approve · s request changes · q quit plan"])).is_none(), "words of a reply");
}

/// 2.0 says '1 queued' only of a message that waits for the turn's end; 1.x also of one it is about to take into the turn,
/// which a second Return would end.
#[test]
fn a_steer_presses_return_again_only_where_grok_would_wait() {
    for (unified, second) in [(true, "Enter!"), (false, "done")] {
        let mut walk = Walk { facts: Facts { unified, ..Default::default() }, ..Default::default() };
        let goal = send("look up", Mode::STEER, false);
        assert_eq!(keys(walk.next(&goal, &live(&[WORKING, "❯", FACTS]), false)), "paste \"look up\"");
        assert_eq!(keys(walk.next(&goal, &live(&[WORKING, "❯ look up", FACTS]), false)), "Enter");
        assert_eq!(keys(walk.next(&goal, &live(&[WORKING, "❯", "Fixture One · 1 queued · /queue · ctrl+o transcript"]), true)), second);
    }
}

#[test]
fn a_goals_turn_is_stopped_for_its_pause_and_no_other() {
    let (working, idle) = (live(&[WORKING, "❯", FACTS]), live(&[IDLE, "❯", FACTS]));
    let walk = |pursuing, unified| Walk { facts: Facts { pursuing, unified, ..Default::default() }, ..Default::default() };
    let mut goals = walk(true, false);
    assert_eq!(keys(goals.next(&send("/goal pause", Mode::PROMPT, true), &working, false)), "^C");
    assert_eq!(keys(goals.next(&send("/goal pause", Mode::PROMPT, true), &idle, false)), "done");
    assert_eq!(keys(walk(false, false).next(&send("/goal pause", Mode::PROMPT, true), &working, false)), "paste \"/goal pause\"");
    assert!(keys(walk(true, true).next(&send("/goal clear", Mode::PROMPT, true), &idle, false)).starts_with("unsupported: "));
    // 2.0 says on the screen alone that it paused.
    let paused = "Goal paused: Tidy the notes (worked 4.5s, 1 continuation). Run /goal resume to continue it.";
    assert_eq!(halted(&screen(&["❯ /goal Tidy the notes", "", paused], &[IDLE, "❯", FACTS])), Some(true));
    assert_eq!(halted(&screen(&["❯ /goal Tidy the notes", "", paused], &[WORKING, "❯", FACTS])), Some(false));
    assert_eq!(halted(&screen(&[paused, "", "❯ hello", "", "done"], &[IDLE, "❯", FACTS])), None);
}

/// Every conversation is in one scrollback, the one shown last.
#[test]
fn the_last_conversation_in_the_scrollback_is_the_one_shown() {
    let named = format!("Session {TWO}, use /resume to switch between sessions");
    let open = |second: &str| [(ONE, "first talk"), (TWO, second)].map(|(session, prompt)| Conversation {
        session: session.into(), prompt: (!prompt.is_empty()).then(|| prompt.to_owned()), ..Default::default()
    });
    let at = |rows: &[&str], second: &str| shown(&screen(rows, &[IDLE, "❯ typed", FACTS]), &open(second));
    assert_eq!(at(&["❯ first talk", "", "a reply"], "second talk"), Some(0));
    assert_eq!(at(&["❯ first talk", "", "a reply", &named], ""), Some(1), "a new one, before its first message");
    assert_eq!(at(&["❯ first talk", "", &named, "❯ second talk", "", "a reply"], "second talk"), Some(1));
    assert_eq!(at(&["❯ first talk", "", &named, "❯ second talk", "", "❯ first talk", "", "a reply"], "second talk"), Some(0), "resumed");
    assert_eq!(at(&["❯ something older"], "second talk"), None);
}
