//! Grok Build 1.0.122's screens as `tmux capture-pane -p` showed them (trailing spaces removed) at 110 columns unless noted,
//! with fictional folders. `over` and `carded` draw what they all share: the first row, the status row, the prompt's box
//! with its label and the hints under it, or a card in the box's place.
use super::*;
use messages::api::{ChatReplyOptions, ChatReplyText};

const HEADER: &str = "  main ~/work                                                                       180 / 200k │ [Dashboard]";
const IDLE: &str = "  Shift+Tab:mode  │  Ctrl+x:shortcuts";
const TYPED: &str = "  Enter:send  │  Opt+Enter:newline  │  Shift+Tab:mode  │  Ctrl+x:shortcuts";
const RUNNING: &str = "  Shift+Tab:mode  │  Ctrl+c:cancel  │  Ctrl+x:shortcuts";
const STATUS: &str = "    ⠧ Responding… 1.8s                                                                    2.0s ⇣1.34k [stop]";

fn screen(rows: &[&str]) -> Screen {
    Screen { text: rows.join("\n") }
}

/// The prompt's box holding `text`, with `above` over it.
fn over(above: &[&str], text: &[&str], label: &str, hints: &str) -> Screen {
    let mut rows = vec![String::new(), HEADER.into(), String::new()];
    rows.extend(above.iter().map(|row| row.to_string()));
    rows.extend([String::new(), format!("  ╭{}╮", "─".repeat(104))]);
    for (at, row) in text.iter().enumerate() {
        rows.push(format!("  │ {} {row:<102}│", if at == 0 { '❯' } else { ' ' }).replace("  │   ❯", "  │ ❯"));
    }
    rows.extend([format!("  ╰{} {label} ─╯", "─".repeat(101 - label.chars().count())), String::new(), hints.into(), String::new()]);
    Screen { text: rows.join("\n") }
}

fn idle(above: &[&str]) -> Screen {
    over(above, &[""], "Fixture One", IDLE)
}

fn carded(card: &[&str], hints: &str) -> Screen {
    let mut rows = vec!["", HEADER, "", "     ❯ run the tool                                                                               10:28 AM", "",
        "    ◆ Fixture command… 2.9s                                                              3.0s ⇣180 [↓][stop]", ""];
    rows.extend(card);
    rows.extend(["", hints, ""]);
    screen(&rows)
}

const COMMAND: &[&str] = &[
    "  ┃",
    "  ┃  ›  Fixture command",
    "  ┃  │ echo fixture-tool-ran > fixture-tool.txt; cat fixture-tool.txt",
    "  ┃  → narrow scope",
    "  ┃",
    "  ┃  2 (●) Yes, proceed",
    "  ┃  3 (○) No, reject (type to add feedback)",
    "  ┃  4 (○) Never allow: echo",
    "  ┃    (○) Yes, and don't ask again for anything (always-approve mode)",
    "  ┃",
];
const COMMAND_KEYS: &str = "  2/4:select  │  Tab:next option  │  →:scope  │  Ctrl+c:cancel  │  Esc:scrollback";
const EDIT: &[&str] = &[
    "  ┃",
    "  ┃  ›  Allow Edit to /Users/sam/work/notes.txt?",
    "  ┃",
    "  ┃  2 (○) Yes, allow edits in work/ and memory for this session",
    "  ┃  3 (●) Yes",
    "  ┃  4 (○) No, reject (type to add feedback)",
    "  ┃    (○) Yes, and don't ask again for anything (always-approve mode)",
    "  ┃",
];
const QUESTION: &[&str] = &[
    "  ┃",
    "  ┃  Which colour should the fixture use?",
    "  ┃",
    "  ┃",
    "  ┃  1 (○) Red   A warm colour",
    "  ┃  2 (○) Blue  A cold colour",
    "  ┃  z (○) Type your answer here",
    "  ┃",
    "  ┃  ↑/↓ navigate · y copy                                                                  Enter:submit",
    "  ┃",
];
const QUESTION_KEYS: &str = "  Tab:next answer  │  Esc:scrollback  │  Shift+x:dismiss  │  Ctrl+e:expand thinking";

fn swapped(rows: &[&str], from: &str, to: &str) -> Vec<String> {
    rows.iter().map(|row| row.replace(from, to)).collect()
}

fn shown(rows: &[String], hints: &str) -> Screen {
    carded(&rows.iter().map(String::as_str).collect::<Vec<_>>(), hints)
}

/// A step in words: what it types, or why it refuses.
fn step(step: Step) -> String {
    let keys = |keys: Vec<Input>| keys.into_iter().map(|key| match key {
        Input::Key(key) => format!("{key:?}"),
        Input::Raw(bytes) => String::from_utf8_lossy(&bytes).replace('\x03', "^C"),
        Input::Paste(text) => format!("paste {text:?}"),
        _ => "other".into(),
    }).collect::<Vec<_>>().join(" ");
    match step {
        Step::Keys(all) => keys(all),
        Step::Submit(all) => format!("{}!", keys(all)),
        Step::Done(menu) => format!("done {:?} {:?}", menu.choices.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>(), menu.current),
        Step::Wait => "wait".into(),
        Step::Fail(error) => error.to_string(),
        Step::Ask(_) => "ask".into(),
    }
}

fn send(text: &str, mode: Mode) -> Goal {
    Goal::Send { text: text.into(), mode, command: false }
}

#[test]
fn the_prompt_is_read_with_whether_a_turn_runs() {
    let read = |screen: &Screen| composer(screen).map(|shown| (shown.text, shown.busy, shown.queued));
    assert_eq!(read(&idle(&["     Worked for 0.5s"])), Some((String::new(), false, false)));
    assert_eq!(read(&over(&["     Worked for 0.5s"], &["hello thinking"], "Fixture One", TYPED)), Some(("hello thinking".into(), false, false)));
    assert_eq!(read(&over(&[STATUS], &[""], "Fixture One", RUNNING)), Some((String::new(), true, false)));
    // Hints cut on a narrow pane: the status row says it.
    assert_eq!(read(&over(&[STATUS], &["typed while busy"], "Fixture One", "  Enter:queue")), Some(("typed while busy".into(), true, false)));
    let queue = "                                                                                 Queued · Enter to send now";
    assert_eq!(read(&over(&["    #1 typed while busy", "", STATUS, "", queue], &[""], "Fixture One", RUNNING)), Some((String::new(), true, true)));
    // A task left running is no turn, nor are words of the conversation that end as the status row does.
    assert_eq!(read(&idle(&["    ◉ 1 command still running"])), Some((String::new(), false, false)));
    assert_eq!(read(&idle(&["     the button says [stop]", "", "     Worked for 0.3s"])), Some((String::new(), false, false)));
    assert_eq!(read(&over(&["     Worked for 0.3s"], &[""], "Fixture One", "  Ctrl+c:press again to quit")), Some((String::new(), false, false)));
}

/// `[ui.status_line]` puts up to five rows of the user's own between the prompt and the hints.
#[test]
fn a_status_line_of_ones_own_hides_neither_the_prompt_nor_a_turn() {
    let read = |screen: &Screen| composer(screen).map(|shown| (shown.text, shown.busy));
    let own = "  work │ Fixture One │ 2% ctx";
    let under = |hints: &str| format!("{own}\n\n{hints}");
    assert_eq!(read(&over(&["     Worked for 0.5s"], &[""], "Fixture One", &under(IDLE))), Some((String::new(), false)));
    assert_eq!(read(&over(&["     Worked for 0.5s"], &["typed"], "Fixture One", &under(TYPED))), Some(("typed".into(), false)));
    assert_eq!(read(&over(&["     thinking"], &[""], "Fixture One", &under(RUNNING))), Some((String::new(), true)));
    assert_eq!(read(&over(&[""], &[""], "Fixture One", &format!("{own}\n{}", under(IDLE)))), Some((String::new(), false)));
    assert_eq!(read(&over(&[""], &[""], "Fixture One", &under("  words of a conversation"))), None, "a box above something else");
    assert_eq!(read(&over(&[""], &[""], "Fixture One", &format!("  ┃  ›  Fixture command\n\n{COMMAND_KEYS}"))), None, "a box above a card");
}

/// The dashboard's box is drawn as the prompt's: a message typed there would start another agent.
/// Grok 2.0.31's rows between the status and the prompt, and its hints.
#[test]
fn lists_over_the_prompt_hide_neither_a_turn_nor_what_waits() {
    const STATUS: &str = "   ⠦ Fixture command… 8.7s                                                               8.7s ⇣180 [↓][stop]";
    const IDLE: &str = "  Shift+Tab:mode  │  Ctrl+x:shortcuts                                                              [unified]";
    const WAITS: &str = "  Enter:send now  │  Shift+Tab:mode  │  Ctrl+;:queue  │  Ctrl+x:shortcuts        [unified]";
    let read = |above: &[&str], hints: &str| composer(&over(above, &[""], "Fixture One", hints)).map(|shown| (shown.busy, shown.queued));
    let (tasks, queue) = (["   ▾ Tasks 1", "   ⁙ Run Fixture command                                        2s"], ["   ▾ Queued 1", "     #1 steer me now"]);
    assert_eq!(read(&[&[STATUS][..], &tasks, &queue].concat(), WAITS), Some((true, true)));
    assert_eq!(read(&[&[STATUS][..], &tasks].concat(), IDLE), Some((true, false)));
    assert_eq!(read(&[&["     Worked for 3.1s"][..], &tasks].concat(), IDLE), Some((false, false)));
    // The conversation's own words above are no list of Grok's.
    assert_eq!(read(&["   ▾ Queued 1", "     #1 said so", "     Worked for 0.1s"], "  Shift+Tab:mode  │  Ctrl+x:shortcuts"), Some((false, false)));
    let goal = |hint: &str| rests(&over(&[], &[""], "Fixture One", &format!("  Shift+Tab:mode  │  {hint}  │  Ctrl+x:shortcuts      [unified]")));
    assert_eq!((goal("/goal resume:resume goal"), goal("/goal pause:pause goal"), goal("Ctrl+c:cancel")), (Some(true), Some(false), None));
    let clear = Goal::Send { text: "/goal clear".into(), mode: Mode::PROMPT, command: true };
    assert!(step(Walk::default().next(&clear, &over(&[], &[""], "Fixture One", IDLE), false)).starts_with("unsupported: Grok 2.0 cannot clear a goal"));
}

#[test]
fn nothing_else_is_taken_for_the_prompt() {
    let dashboard = screen(&[
        "", "  + New Agent                                                       Resume Session /resume │ Enable Worktree", "",
        "  ▾ Idle 3 ─────────────────────────────────────────────────────────────────────────────────────────────────", "",
        "    ◇ second conversation · main work                                                              just now", "",
        "  ╭────────────────────────────────────────────────────────────────────────── main · ~/work · Ctrl+l ╮",
        "  │ ❯ Dispatch a new agent                                                                           │",
        "  ╰───────────────────────────────────────────────────────────────────────────────────── Fixture One ╯", "",
        "  Enter:create  │  Tab:input  │  Esc:back  │  ?:shortcuts",
    ]);
    assert_eq!(composer(&dashboard), None);
    assert_eq!(composer(&Screen { text: dashboard.text.replace("  + New", " ▏+ New").replace("Dispatch a new agent", "half a thought      ") }), None);
    // A window over it (/usage) breaks its edge.
    let usage = screen(&["", HEADER, "", "                   ┌────────────────────────── [✗] ─┐", "  ╭────────────────│                                │─────────────────╮",
        "  │ ❯              │    Tab switch  |  Esc close    │                 │", "  ╰────────────────└────────────────────────────────┘─── Fixture One ─╯"]);
    assert_eq!(composer(&usage), None);
    // A rewind's card is no question of the agent's, and nothing to type into.
    let rewind = screen(&["", HEADER, "", "  ┃", "  ┃  Rewind conversation to “two”?", "  ┃  y (●) Yes", "  ┃  a (○) Yes, and don't ask again", "  ┃  n (○) No", "  ┃", "", IDLE]);
    assert_eq!((composer(&rewind), prompt(&rewind)), (None, None));
    let trust = screen(&["", "  main ~/work", "", "            Do you trust the contents of this directory?", "            Yes, proceed                 y", "            No, quit                     n"]);
    assert_eq!((composer(&trust), prompt(&trust)), (None, None));
    assert_eq!(composer(&carded(COMMAND, COMMAND_KEYS)), None);
    assert_eq!(composer(&screen(&[])), None);
}

#[test]
fn the_lower_edge_names_the_model_and_its_effort() {
    let named = |label: &str| model(&over(&[], &[""], label, IDLE)).map(|(name, effort)| (name, effort.unwrap_or_default()));
    assert_eq!(named("Fixture One"), Some(("Fixture One".into(), "".into())));
    assert_eq!(named("Fixture One · always-approve"), Some(("Fixture One".into(), "".into())));
    assert_eq!(named("Fixture Deep (medium) · plan"), Some(("Fixture Deep".into(), "medium".into())));
    let mode = |label: &str| mode(&over(&[], &[""], label, IDLE));
    assert_eq!(mode("Fixture One"), None);
    assert_eq!(mode("Fixture Deep (medium) · plan").as_deref(), Some("plan"));
    assert_eq!(mode("Fixture One · always-approve").as_deref(), Some("always-approve"));
    assert_eq!(named("Fixture (beta)"), Some(("Fixture (beta)".into(), "".into())));
}

const ONE: &str = "01a2d098-0e7a-7360-9760-ffc66be6fbc4";
const TWO: &str = "01a2d098-3433-7a91-be8c-ee60e55bc40c";

fn open(rows: &[(&str, &str, &str)]) -> Vec<Conversation> {
    let some = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    rows.iter().map(|(session, title, prompt)| Conversation {
        session: session.to_string(), transcript: Default::default(), title: some(title), prompt: some(prompt),
    }).collect()
}

/// `/resume` of a conversation already open changes neither Grok's list nor the first row: only what the screen shows says
/// so, and a message must never go to another conversation than the one chat shows.
#[test]
fn the_screen_proves_which_of_several_conversations_it_shows() {
    let said = |text: &str| idle(&[&format!("     ❯ {text:<90} 10:36 AM"), "", "     Grok fixture reply: it is done                                10:36 AM", "", "     Worked for 0.5s"]);
    let two = open(&[(ONE, "First talk", "first conversation"), (TWO, "Second talk", "second conversation")]);
    assert_eq!(super::shown(&said("first conversation"), &two), Some(0));
    assert_eq!(super::shown(&said("second conversation"), &two), Some(1));
    assert_eq!(super::shown(&said("an older message, scrolled to"), &two), None);
    // A new one names itself until it has a message.
    let fresh = open(&[(ONE, "First talk", "first conversation"), (TWO, "", "")]);
    assert_eq!(super::shown(&idle(&[&format!("     Session {TWO}, use /dashboard to switch between sessions")]), &fresh), Some(1));
    // A fork shows the message both end on, and says nothing else that could not have scrolled away.
    let forked = open(&[(ONE, "Talk", "the same words"), (TWO, "Talk", "the same words")]);
    assert_eq!(super::shown(&said("the same words"), &forked), None);
    // One opened from the dashboard: its name, unless another has it too.
    let header = |name: &str| Screen { text: said("first conversation").text.replacen(HEADER, &format!("  {name} │ main ~/work                180 / 200k │ ‹ 2/3 › │ [Dashboard]"), 1) };
    assert_eq!(super::shown(&header("Second talk"), &two), Some(1));
    assert_eq!(super::shown(&header("Talk"), &forked), None);
    // A long message is cut at the pane's width; a short beginning is no proof.
    let long = open(&[(ONE, "", "rewrite the importer so that it reads both formats"), (TWO, "", "yes")]);
    assert_eq!(super::shown(&idle(&["     ❯ rewrite the importer so that it…"]), &long), Some(0));
    assert_eq!(super::shown(&idle(&["     ❯ re…"]), &long), None);
    assert_eq!(super::shown(&screen(&["nothing of Grok's"]), &two), None);
    // An approval's card covers the prompt, not the conversation.
    assert_eq!(super::shown(&carded(COMMAND, COMMAND_KEYS), &open(&[(ONE, "", "run the tool"), (TWO, "", "other")])), Some(0));
}

#[test]
fn an_approval_offers_allow_then_deny_and_last_to_stop_asking() {
    let labels = |card: &[&str], keys: &str| {
        let form = prompt(&carded(card, keys)).unwrap();
        let question = form.questions[0].clone();
        (form.approval, question.text, question.options.into_iter().map(|option| option.label).collect::<Vec<_>>())
    };
    let always = "Yes, and don't ask again for anything (always-approve mode)";
    assert_eq!(labels(COMMAND, COMMAND_KEYS), (true, "Fixture command\necho fixture-tool-ran > fixture-tool.txt; cat fixture-tool.txt".into(),
        vec!["Yes, proceed".into(), "No, reject (type to add feedback)".into(), "Never allow: echo".into(), always.into()]));
    // Here the first row allows for the whole session: the card's first answer is still the one that allows once.
    assert_eq!(labels(EDIT, COMMAND_KEYS), (true, "Allow Edit to /Users/sam/work/notes.txt?".into(),
        vec!["Yes".into(), "No, reject (type to add feedback)".into(), "Yes, allow edits in work/ and memory for this session".into(), always.into()]));
    // 58 columns: the command and the last row wrap.
    let narrow = screen(&[" …main ~/work  180 / 200k │ [Dashboard]", "    run the tool                               10:31 AM", "", "   ◆ Fixture command…                 3.0s ⇣180 [↓][stop]",
        " ┃", " ┃  ›  Fixture command", " ┃  │ echo fixture-tool-ran > fixture-tool.txt;·", " ┃  ┆ cat fixture-tool.txt", " ┃  → narrow scope", " ┃  2 (●) Yes, proceed",
        " ┃  3 (○) No, reject (type to add feedback)", " ┃  4 (○) Never allow: echo", " ┃    (○) Yes, and don't ask again for anything", " ┃        (always-approve mode)",
        " 2/4:select  │  Tab:next option  │  →:scope"]);
    let form = prompt(&narrow).unwrap();
    assert!(form.approval);
    assert_eq!(form.questions[0].text, "Fixture command\necho fixture-tool-ran > fixture-tool.txt;\ncat fixture-tool.txt");
    assert_eq!(form.questions[0].options.iter().map(|option| option.id == ALWAYS).collect::<Vec<_>>(), [false, false, false, true], "wrapped too");
}

#[test]
fn a_question_is_read_with_its_descriptions_and_its_text_field() {
    let form = prompt(&carded(QUESTION, QUESTION_KEYS)).unwrap();
    let question = &form.questions[0];
    assert_eq!((form.approval, question.multiple, question.custom), (false, false, true));
    assert_eq!(question.text, "Which colour should the fixture use?");
    assert_eq!(question.options.iter().map(|option| (option.label.as_str(), option.detail.as_deref())).collect::<Vec<_>>(),
        [("Red", Some("A warm colour")), ("Blue", Some("A cold colour"))]);
}

#[test]
fn each_card_has_a_decision_of_its_own_whatever_row_is_selected() {
    let mut active = ActivePrompt::default();
    let first = active.observe(&carded(COMMAND, COMMAND_KEYS)).unwrap().id;
    let moved = swapped(&swapped(COMMAND, "2 (●)", "2 (○)").iter().map(String::as_str).collect::<Vec<_>>(), "3 (○)", "3 (●)");
    assert_eq!(active.observe(&shown(&moved, COMMAND_KEYS)).unwrap().id, first);
    assert!(active.observe(&over(&[STATUS], &[""], "Fixture One", RUNNING)).is_none());
    assert_ne!(active.observe(&carded(COMMAND, COMMAND_KEYS)).unwrap().id, first, "the same command asked again");
}

#[test]
fn a_message_goes_once_the_prompt_holds_exactly_it() {
    let typed = |text: &[&str]| over(&[], text, "Fixture One", TYPED);
    let goal = send("hello there", Mode::PROMPT);
    let mut walk = Walk::default();
    assert_eq!(step(walk.next(&goal, &idle(&[]), false)), "paste \"hello there\"");
    assert_eq!(step(walk.next(&goal, &idle(&[]), false)), "wait");
    assert_eq!(step(walk.next(&goal, &typed(&["hello there"]), false)), "Enter!");
    // A card that came up instead would take the Return as its answer.
    let mut walk = Walk::default();
    walk.next(&goal, &idle(&[]), false);
    assert_eq!(step(walk.next(&goal, &carded(COMMAND, COMMAND_KEYS), false)), "wait");
    assert!(step(walk.next(&goal, &carded(COMMAND, COMMAND_KEYS), true)).starts_with("input:"));
    assert!(step(Walk::default().next(&goal, &carded(COMMAND, COMMAND_KEYS), true)).starts_with("not_ready:"));
    assert!(step(Walk::default().next(&goal, &typed(&["a draft"]), true)).starts_with("terminal_draft:"));
    assert_eq!(step(Walk::default().next(&goal, &typed(&["hello there"]), true)), "Enter!", "pasted before, never sent");
    // Several lines show as their count; another count is another paste.
    let lines = send("one\ntwo\nthree", Mode::PROMPT);
    let mut walk = Walk::default();
    walk.next(&lines, &idle(&[]), false);
    assert_eq!(step(walk.next(&lines, &typed(&["[Pasted: 4 lines]"]), false)), "wait");
    assert_eq!(step(walk.next(&lines, &typed(&["[Pasted: 3 lines]"]), false)), "Enter!");
    // A long one scrolls in its box, its first row out of sight.
    let long = "word ".repeat(300);
    let row = format!("  │   {:<102}│", "word ".repeat(20).trim_end());
    let scrolled = Screen { text: typed(&["x"]).text.replace(&format!("  │ ❯ {:<102}│", "x"), &[row.as_str(); 10].join("\n")) };
    assert!(composer(&scrolled).unwrap().cut);
    let mut walk = Walk::default();
    walk.next(&send(&long, Mode::PROMPT), &idle(&[]), false);
    assert_eq!(step(walk.next(&send(&long, Mode::PROMPT), &scrolled, false)), "Enter!");
}

/// Taller than the box lets it be, a message shows in part: its first row has the mark though its beginning is out of sight.
#[test]
fn a_message_longer_than_the_box_goes_too() {
    let text = (1..=40).map(|n| format!("word{n}")).collect::<Vec<_>>().join(" ");
    let wide = |row: &str, bar: &str| format!("{row:<99}{bar}");
    let rows = [wide("word20 word21", ""), wide("word22 word23", "▄"), wide("word24 word25", "█"), wide("word26 word27", "█")];
    let part = over(&[""], &rows.iter().map(String::as_str).collect::<Vec<_>>(), "Fixture One", TYPED);
    let shown = composer(&part).unwrap();
    assert!(shown.cut && shown.text == "word20 word21 word22 word23 word24 word25 word26 word27", "{shown:?}");
    let mut walk = Walk::default();
    assert!(step(walk.next(&send(&text, Mode::PROMPT), &idle(&[""]), false)).starts_with("paste"));
    assert_eq!(step(walk.next(&send(&text, Mode::PROMPT), &part, false)), "Enter!");
    assert!(step(walk.next(&send("other words", Mode::PROMPT), &part, true)).starts_with("Enter!"), "the walk's own text counts");
    assert!(step(Walk::default().next(&send("other words", Mode::PROMPT), &part, true)).starts_with("terminal_draft"));
}

/// Return queues what is typed while a turn runs; a second one on the emptied prompt sends it now.
#[test]
fn a_steer_is_queued_and_then_sent_now() {
    let goal = send("steer me", Mode::STEER);
    let busy = |text| over(&[STATUS], &[text], "Fixture One", RUNNING);
    let mut walk = Walk::default();
    walk.next(&goal, &busy(""), false);
    assert_eq!(step(walk.next(&goal, &busy("steer me"), false)), "Enter");
    assert_eq!(step(walk.next(&goal, &busy("steer me"), false)), "wait");
    let queue = "                                                                                 Queued · Enter to send now";
    assert_eq!(step(walk.next(&goal, &over(&["    #1 steer me", "", STATUS, "", queue], &[""], "Fixture One", RUNNING), false)), "Enter!");
    // The turn ended first: the message is the next one's already.
    let mut walk = Walk::default();
    walk.next(&goal, &busy(""), false);
    walk.next(&goal, &busy("steer me"), false);
    assert!(step(walk.next(&goal, &idle(&[]), true)).starts_with("done"));
    let mut walk = Walk::default();
    walk.next(&goal, &idle(&[]), false);
    assert_eq!(step(walk.next(&goal, &over(&[], &["steer me"], "Fixture One", TYPED), false)), "Enter!", "nothing runs");
}

/// Ctrl+C in an idle prompt is half of quitting, clears typed text, and on a question only declines it.
/// With `follow_up_behavior = "steer"` Grok takes it into the turn: a second Return would end that turn.
#[test]
fn a_steer_grok_takes_into_its_turn_gets_no_second_return() {
    let mut walk = Walk::default();
    let goal = send("also check", Mode::STEER);
    let running = |above: &[&str], text: &str| over(above, &[text], "Fixture One", "  Enter:send now  │  Ctrl+c:cancel");
    assert_eq!(step(walk.next(&goal, &running(&[STATUS], ""), false)), "paste \"also check\"");
    assert_eq!(step(walk.next(&goal, &running(&[STATUS], "also check"), false)), "Enter");
    let waiting = running(&["    #1 also check", "", STATUS], "");
    assert_eq!(step(walk.next(&goal, &waiting, false)), "wait");
    assert_eq!(step(walk.next(&goal, &waiting, true)), "done [] None");
}

#[test]
fn a_goals_pause_does_not_wait_for_its_work_to_end() {
    let command = |text: &str| Goal::Send { text: text.into(), mode: Mode::PROMPT, command: true };
    let goal = |state: &str, screen: Screen| Screen { text: screen.text.replacen("180 / 200k", &format!("{state}  6.8k tokens  7s │ 180 / 200k"), 1) };
    let working = || goal("[ ⸬ Goal: Executing]", over(&[STATUS], &[""], "Fixture One", RUNNING));
    let paused = || goal("[Goal: Paused]", idle(&[]));
    let mut walk = Walk::default();
    assert_eq!(step(walk.next(&command("/goal pause"), &working(), false)), "^C");
    assert_eq!(step(walk.next(&command("/goal pause"), &working(), false)), "wait", "a second one would begin to quit");
    assert_eq!(step(walk.next(&command("/goal pause"), &paused(), false)), "done [] None", "stopped, it is paused");
    let mut walk = Walk::default();
    assert_eq!(step(walk.next(&command("/goal clear"), &working(), false)), "^C");
    assert_eq!(step(walk.next(&command("/goal clear"), &paused(), false)), "paste \"/goal clear\"");
    assert_eq!(step(walk.next(&command("/goal clear"), &over(&[], &["/goal clear"], "Fixture One", TYPED), false)), "Enter!");
    // Another answer's turn is not the goal's to stop, and other commands wait their turn in Grok's queue.
    let other = goal("[Goal: Paused (error)]", over(&[STATUS], &[""], "Fixture One", RUNNING));
    for (text, screen) in [("/goal clear", &other), ("/goal pause", &over(&[STATUS], &[""], "Fixture One", RUNNING)), ("/goal status", &working())] {
        assert_eq!(step(Walk::default().next(&command(text), screen, false)), format!("paste {text:?}"));
    }
}

#[test]
fn the_first_row_tells_the_context_used() {
    let read = |row: &str| context(&over(&[], &[""], "Fixture One", IDLE).text.replacen(HEADER, row, 1).into_screen());
    for (row, figure) in [
        (HEADER, Some((180, 200_000))),
        ("  1228-work ~/work   ◆ 1 │ [ ⸬ Goal: Planning]  6.8k tokens  3s │ 1.3k / 200k │ [Dashboard]", Some((1300, 200_000))),
        ("  Talk 2 / 3k of it │ ~/work      plan │ 12.5k / 1M │ ‹ 2/3 › [Dashboard]", Some((12_500, 1_000_000))),
        ("  main ~/work / notes", None),
        ("  main ~/work      5 / 0 │ [Dashboard]", None),
    ] {
        assert_eq!(read(row), figure, "{row}");
    }
}
trait IntoScreen { fn into_screen(self) -> Screen; }
impl IntoScreen for String { fn into_screen(self) -> Screen { Screen { text: self } } }

#[test]
fn stop_presses_ctrl_c_only_where_it_stops_a_turn() {
    let stop = |screen: &Screen, settled| step(Walk::default().next(&Goal::Stop, screen, settled));
    assert_eq!(stop(&over(&[STATUS], &[""], "Fixture One", RUNNING), false), "^C!");
    assert_eq!(stop(&idle(&[]), false), "wait");
    assert!(stop(&idle(&[]), true).starts_with("done"));
    assert!(stop(&over(&[STATUS], &["a draft"], "Fixture One", RUNNING), true).starts_with("terminal_draft:"));
    assert_eq!(stop(&carded(COMMAND, COMMAND_KEYS), false), "^C!");
    assert_eq!(stop(&carded(QUESTION, QUESTION_KEYS), false), "^C", "the turn goes on, and another follows");
    assert!(stop(&screen(&["nothing"]), true).starts_with("not_ready:"));
}

#[test]
fn an_approval_moves_the_selection_and_then_presses_return() {
    let pick = |at: u16| Reply::Options(ChatReplyOptions { indices: vec![at] });
    let first = carded(COMMAND, COMMAND_KEYS);
    let form = prompt(&first).unwrap();
    assert_eq!(step(Walk::default().answer(&form, &pick(0), &first, false)), "Enter!");
    let mut walk = Walk::default();
    assert_eq!(step(walk.answer(&form, &pick(1), &first, false)), "Down");
    assert_eq!(step(walk.answer(&form, &pick(1), &first, false)), "wait", "not drawn yet");
    let moved = swapped(&swapped(COMMAND, "2 (●)", "2 (○)").iter().map(String::as_str).collect::<Vec<_>>(), "3 (○)", "3 (●)");
    assert_eq!(step(walk.answer(&form, &pick(1), &shown(&moved, COMMAND_KEYS), false)), "Enter!");
    // Skipped: turned down. Parked with Escape, the card takes the keys back first.
    assert_eq!(step(Walk::default().answer(&form, &Reply::Skip, &first, false)), "Down");
    assert_eq!(step(Walk::default().answer(&form, &pick(0), &carded(COMMAND, "  Tab:permission  │  Ctrl+c:cancel"), false)), "Tab");
    // Another command in its place, whatever its rows say, is another question.
    let other = shown(&swapped(COMMAND, "fixture-tool.txt", "other.txt"), COMMAND_KEYS);
    assert!(step(Walk::default().answer(&form, &pick(0), &other, false)).starts_with("question:"));
    // The row that ends all asking has no number: reached row by row, as any other, and no row after it.
    assert_eq!(step(Walk::default().answer(&form, &pick(3), &first, false)), "Down");
    let last = swapped(&swapped(COMMAND, "2 (●)", "2 (○)").iter().map(String::as_str).collect::<Vec<_>>(), "  (○) Yes, and", "  (●) Yes, and");
    assert_eq!(step(Walk::default().answer(&form, &pick(3), &shown(&last, COMMAND_KEYS), false)), "Enter!");
    assert!(step(Walk::default().answer(&form, &pick(4), &first, false)).starts_with("question:"));
    assert!(step(Walk::default().answer(&form, &pick(0), &idle(&[]), true)).starts_with("expired:"));
    // The edit's card selects its second row: allow once is there, and for the session above it.
    let edit = carded(EDIT, COMMAND_KEYS);
    let form = prompt(&edit).unwrap();
    assert_eq!(step(Walk::default().answer(&form, &pick(0), &edit, false)), "Enter!");
    assert_eq!(step(Walk::default().answer(&form, &pick(2), &edit, false)), "Up");
}

#[test]
fn questions_take_a_choice_several_or_words() {
    let pick = |indices: &[u16]| Reply::Options(ChatReplyOptions { indices: indices.to_vec() });
    let words = |text: &str| Reply::Text(ChatReplyText { text: text.into() });
    let first = carded(QUESTION, QUESTION_KEYS);
    let form = prompt(&first).unwrap();
    assert_eq!(step(Walk::default().answer(&form, &pick(&[1]), &first, false)), "2!");
    assert_eq!(step(Walk::default().answer(&form, &Reply::Skip, &first, false)), "X!");
    assert!(step(Walk::default().answer(&form, &pick(&[0, 1]), &first, false)).starts_with("question:"), "it takes one");
    assert!(step(Walk::default().answer(&form, &words("two\nlines"), &first, false)).starts_with("invalid_input:"));
    let mut walk = Walk::default();
    let green = words("Green, please");
    assert_eq!(step(walk.answer(&form, &green, &first, false)), "z");
    assert_eq!(step(walk.answer(&form, &green, &first, false)), "wait");
    let field = |text: &str| shown(&swapped(QUESTION, "z (○) Type your answer here", &format!("z (●) ❯{text}")), "  Enter:submit  │  Esc:back");
    assert_eq!(step(walk.answer(&form, &green, &field(""), false)), "paste \"Green, please\"");
    assert_eq!(step(walk.answer(&form, &green, &field(""), false)), "wait");
    assert_eq!(step(walk.answer(&form, &green, &field(" Green, please"), false)), "Enter!");

    let several = swapped(&swapped(QUESTION, "(○)", "[ ]").iter().map(String::as_str).collect::<Vec<_>>(), "↑/↓ navigate", "[2/2] ↑/↓ navigate");
    let none = shown(&several, QUESTION_KEYS);
    let form = prompt(&none).unwrap();
    assert!(form.questions[0].multiple);
    let mut walk = Walk::default();
    assert_eq!(step(walk.answer(&form, &pick(&[0, 1]), &none, false)), "1");
    let tick = |rows: &[String], row: &str| swapped(&rows.iter().map(String::as_str).collect::<Vec<_>>(), &format!("{row} [ ]"), &format!("{row} [x]"));
    let one = tick(&several, "1");
    assert_eq!(step(walk.answer(&form, &pick(&[0, 1]), &shown(&one, QUESTION_KEYS), false)), "2");
    assert_eq!(step(walk.answer(&form, &pick(&[0, 1]), &shown(&tick(&one, "2"), QUESTION_KEYS), false)), "Enter!");
}

fn listed(rows: &[&str], typed: &str, label: &str) -> Screen {
    let upper = format!("  {}{}─", "─".repeat(104), rows.len());
    let lower = format!("  {}", "─".repeat(106));
    let mut above = vec![upper.as_str()];
    above.extend(rows);
    above.push(&lower);
    let mut text = over(&above, &[typed], label, TYPED).text;
    // The list stands right on the box.
    text = text.replace(&format!("{lower}\n\n"), &format!("{lower}\n"));
    Screen { text }
}

#[test]
fn models_and_efforts_are_read_without_choosing_any() {
    let models = listed(&["    ❯ Fixture One (current)", "      Fixture Two", "      Fixture Deep"], "/model <model> [window] [effort]", "Fixture One");
    let mut walk = Walk::default();
    assert_eq!(step(walk.next(&Goal::Models, &idle(&[]), false)), "paste \"/model \"");
    assert_eq!(step(walk.next(&Goal::Models, &models, false)), "^C");
    assert_eq!(step(walk.next(&Goal::Models, &models, false)), "wait");
    assert_eq!(step(walk.next(&Goal::Models, &idle(&[]), false)), "done [\"Fixture One\", \"Fixture Two\", \"Fixture Deep\"] Some(\"Fixture One\")");

    let goal = Goal::Efforts { model: "Fixture Deep".into() };
    let efforts = listed(&["      Low", "    ❯ Medium", "      High"], "/model Fixture Deep", "Fixture One");
    let mut walk = Walk::default();
    assert_eq!(step(walk.next(&goal, &idle(&[]), false)), "paste \"/model Fixture Deep \"");
    assert_eq!(step(walk.next(&goal, &efforts, false)), "^C");
    assert_eq!(step(walk.next(&goal, &idle(&[]), false)), "done [\"low\", \"medium\", \"high\"] None");
    // A model without any lists nothing.
    let mut walk = Walk::default();
    let goal = Goal::Efforts { model: "Fixture Two".into() };
    walk.next(&goal, &idle(&[]), false);
    let bare = over(&[], &["/model Fixture Two"], "Fixture One", TYPED);
    assert_eq!(step(walk.next(&goal, &bare, false)), "wait");
    assert_eq!(step(walk.next(&goal, &bare, true)), "^C");
}

#[test]
fn a_model_is_chosen_by_name_and_confirmed_by_the_lower_edge() {
    let goal = Goal::Select { model: "Fixture Deep".into(), effort: Some("high".into()) };
    let typed = over(&[], &["/model Fixture Deep high"], "Fixture One", TYPED);
    let mut walk = Walk::default();
    assert_eq!(step(walk.next(&goal, &idle(&[]), false)), "paste \"/model Fixture Deep high\"");
    assert_eq!(step(walk.next(&goal, &typed, false)), "wait");
    assert_eq!(step(walk.next(&goal, &typed, true)), "Enter");
    assert_eq!(step(walk.next(&goal, &idle(&[]), false)), "wait", "not confirmed yet");
    assert!(step(walk.next(&goal, &over(&[], &[""], "Fixture Deep (high)", IDLE), false)).starts_with("done"));
    assert!(step(walk.next(&goal, &idle(&[]), true)).starts_with("model:"), "Grok kept its model");
    assert!(step(Walk::default().next(&goal, &over(&[STATUS], &[""], "Fixture One", RUNNING), true)).starts_with("busy:"));
}
