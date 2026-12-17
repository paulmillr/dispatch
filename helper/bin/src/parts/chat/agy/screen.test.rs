//! Antigravity CLI 1.5.23 screens as `tmux capture-pane -p` showed them (trailing spaces removed) in a 110-column
//! pane unless noted, with fictional paths. `---` stands for a full-width rule, `--60` for the 60-column rule
//! between turns, and `| <left>` for the footer: its left side and the model right-aligned.
use super::*;

const MODEL: &str = "Gemini 3.1 Pro · low";

fn at(width: usize, text: &str) -> Screen {
    let rows: Vec<String> = text
        .lines()
        .skip_while(|row| row.is_empty())
        .map(|row| match row {
            "---" => "─".repeat(width),
            "--60" => "─".repeat(60),
            _ => match row.strip_prefix('|') {
                Some(left) => {
                    let left = left.strip_prefix(' ').unwrap_or(left);
                    let pad = width - left.chars().count() - MODEL.chars().count();
                    format!("{left}{}{MODEL}", " ".repeat(pad))
                }
                None => row.to_owned(),
            },
        })
        .collect();
    Screen {
        text: rows.join("\n"),
    }
}

fn wide(text: &str) -> Screen {
    at(110, text)
}

const STARTUP: &str = "
      ▄▀▀▄        Antigravity CLI 1.5.23
     ▀▀▀▀▀▀       Gemini API key
    ▀▀▀▀▀▀▀▀      Gemini 3.1 Pro (Low)
   ▄▀▀    ▀▀▄     /Users/fixture/work
  ▄▀▀      ▀▀▄
---
>
---
| ? for shortcuts
";

const DRAFTED: &str = "
---
> hello from dispatch
---
|
";

const MULTILINE: &str = "
---
> first line
  second line
---
|
";

const AFTER: &str = "
--60
> hello from dispatch
  Fixture reply to: hello from dispatch
---
>
---
| ? for shortcuts
";

const GENERATING: &str = "
> slow please
  tick 0 tick 1 tick 2 tick 3
⣟  Generating...
---
>
---
| esc to cancel
";

const RUNNING: &str = "
⣯  Running command... 2s
---
>
---
| esc to cancel
";

const QUEUED_SCREEN: &str = "
> slow please
  tick 0 tick 1 tick 2 tick 3
⣟  Generating...
▸ sent while busy (alt+m to send immediately)
---
>
---
|   Press up to edit queued messages
";

/// A draft typed while a turn runs: the footer's left side is gone, the spinner is not.
const BUSY_DRAFT: &str = "
⣻  Generating...
---
> steer this way
---
|
";

const COMMAND: &str = "
> please use a tool
● Ran (echo fixture-tool-ran) (ctrl+o to expand)
Command
---
Requesting permission for:
   echo fixture-tool-ran
Run this command?
> 1. Yes, run command
  2. Yes, and always allow in this conversation for commands that start with 'echo'
  3. Yes, and always allow for commands that start with 'echo' (Persist to settings.json)
  4. No, cancel
  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command
| esc to cancel
";

/// The 44x30 capture (the heading row restored above its rule): option rows wrap without indentation.
const NARROW: &str = "
○ Running (echo two) (ctrl+o to expand)
Command
---
Requesting permission for:
   echo two
Run this command?
> 1. Yes, run command
  2. Yes, and always allow in this
conversation for commands that start with
'echo'
  3. Yes, and always allow for commands that
start with 'echo' (Persist to
settings.json)
  4. No, cancel
  ↑/↓ Navigate · tab Amend · ctrl+g edit/exp
| esc to cancel
";

const CREATE: &str = "
> writefile please
● Edited 1 file (written.txt) (ctrl+o to expand)
Create file
---
/Users/fixture/work/written.txt  +1
  1  +  hello
Allow creation of this file?
> 1. Yes, allow creation
  2. No, deny creation
  ↑/↓ Navigate · f full diff
| esc to cancel
";

const QUESTION: &str = "
> ask me something
? Pick a colour?
Question
---
Question 1/1: Pick a colour?
> 1. Red
  2. Blue
  3. Write-in...
  ↑/↓ Navigate · enter Select · esc Skip
| esc to cancel
";

const SLASH: &str = "
---
> /
---
> /add-dir             Add a directory to the workspace
  /agents              List available custom agents
  /artifact            View and review artifacts
  /btw                 Ask a side question without interrupting the current task
  /changelog           Show release notes and changes
   ↓ 39 more
  ↑/↓ Navigate · enter Select · tab Complete
| esc to cancel
";

const RESUME: &str = "
   CLI    Other   (tab to cycle)
  Conversations
  Type to search conversations...  (type title:<query> to filter by title)
> [CURRENT] Fixture reply to:                                                           32 steps      just now
Keyboard: ↑/↓ Navigate  ←/→ Page  enter Select  f2 Rename  f4 Delete  tab Switch Tab
  esc Go back / Clear search
|
";

const INTERRUPTED: &str = "
> tool with override
● Ran (echo fixture-tool-ran) (ctrl+o to expand)
  ⎿  Interrupted · What should Antigravity CLI do instead?
---
>
---
| ? for shortcuts
";

/// The conversation quotes a whole menu, the composer is idle below it.
const QUOTED: &str = "
> what does the approval look like?
  Command
  Requesting permission for:
     echo one
  Run this command?
> 1. Yes, run command
  2. No, cancel
  ↑/↓ Navigate · tab Amend
---
>
---
| ? for shortcuts
";

fn composed(text: &str, busy: bool, queued: bool) -> Option<Composer> {
    Some(Composer {
        text: text.into(),
        busy,
        queued,
    })
}

#[test]
fn composer_reads_the_bottom_frame() {
    assert_eq!(composer(&wide(STARTUP)), composed("", false, false));
    assert_eq!(
        composer(&wide(DRAFTED)),
        composed("hello from dispatch", false, false)
    );
    assert_eq!(
        composer(&wide(MULTILINE)),
        composed("first line second line", false, false)
    );
    // The conversation's '> hello from dispatch' is no composer.
    assert_eq!(composer(&wide(AFTER)), composed("", false, false));
    assert_eq!(composer(&wide(INTERRUPTED)), composed("", false, false));
    assert_eq!(composer(&wide(QUOTED)), composed("", false, false));
}

#[test]
fn composer_tells_a_running_turn_and_the_queue() {
    assert_eq!(composer(&wide(GENERATING)), composed("", true, false));
    assert_eq!(composer(&wide(RUNNING)), composed("", true, false));
    assert_eq!(composer(&wide(QUEUED_SCREEN)), composed("", true, true));
    assert_eq!(
        composer(&wide(BUSY_DRAFT)),
        composed("steer this way", true, false)
    );
    for glyph in ['⣯', '⣟', '⣻', '⢿', '⡿', '⣷', '⣾', '⣽'] {
        let screen = wide(&BUSY_DRAFT.replace('⣻', &glyph.to_string()));
        assert!(composer(&screen).unwrap().busy, "{glyph}");
    }
}

#[test]
fn composer_is_none_under_menus_pickers_and_odd_frames() {
    for text in [COMMAND, NARROW, CREATE, QUESTION, SLASH, RESUME] {
        assert_eq!(composer(&at(110, text)), None, "{text}");
    }
    assert_eq!(composer(&at(44, NARROW)), None);
    // A 60-column rule above is no frame's top.
    assert_eq!(composer(&wide("\n--60\n>\n---\n| ? for shortcuts\n")), None);
    // A frame not at the bottom, or a footer agy never draws.
    assert_eq!(
        composer(&wide("\n---\n>\n---\nsomething else\n| ? for shortcuts\n")),
        None
    );
    assert_eq!(composer(&wide("\n---\n>\n---\nplain shell text\n")), None);
    assert_eq!(composer(&wide("")), None);
    let huge = Screen {
        text: format!("{}\n{}", "x".repeat(LIMIT), wide(STARTUP).text),
    };
    assert_eq!(composer(&huge), None);
}

#[test]
fn slash_reads_the_composer_over_its_menu() {
    assert_eq!(slash(&wide(SLASH)).as_deref(), Some("/"));
    let typed = wide(&SLASH.replace("> /\n", "> /compact\n"));
    assert_eq!(slash(&typed).as_deref(), Some("/compact"));
    assert_eq!(
        slash(&wide(DRAFTED)).as_deref(),
        Some("hello from dispatch")
    );
    assert_eq!(slash(&wide(COMMAND)), None);
    assert_eq!(slash(&wide(QUESTION)), None);
}

fn options(interaction: &Interaction) -> Vec<(&str, &str)> {
    interaction.questions[0]
        .options
        .iter()
        .map(|choice| (choice.id.as_str(), choice.label.as_str()))
        .collect()
}

#[test]
fn prompt_reads_a_command_approval() {
    let found = prompt(&wide(COMMAND)).unwrap();
    assert_eq!(found.id, "prompt:Command");
    assert!(found.approval && found.blocking);
    let question = &found.questions[0];
    assert_eq!(question.id, "prompt");
    assert_eq!(question.header, "Command");
    assert_eq!(
        question.text,
        "Requesting permission for:\n   echo fixture-tool-ran\nRun this command?"
    );
    assert!(!question.custom && !question.multiple && !question.secret);
    // Allow, deny, then the rest: the approval card's option 0 allows and option 1 denies.
    assert_eq!(
        options(&found),
        [
            ("1", "Yes, run command"),
            ("4", "No, cancel"),
            (
                "2",
                "Yes, and always allow in this conversation for commands that start with 'echo'"
            ),
            (
                "3",
                "Yes, and always allow for commands that start with 'echo' (Persist to settings.json)"
            ),
        ]
    );
}

#[test]
fn prompt_joins_rows_wrapped_in_a_narrow_pane() {
    let narrow = prompt(&at(44, NARROW)).unwrap();
    let wide = prompt(&wide(
        &COMMAND.replace("echo fixture-tool-ran\n", "echo two\n"),
    ))
    .unwrap();
    assert_eq!(
        narrow.questions[0].text,
        "Requesting permission for:\n   echo two\nRun this command?"
    );
    assert_eq!(options(&narrow), options(&wide));
}

#[test]
fn prompt_reads_file_creation_and_questions() {
    let created = prompt(&wide(CREATE)).unwrap();
    assert_eq!(created.id, "prompt:Create file");
    assert!(created.approval);
    assert_eq!(
        created.questions[0].text,
        "/Users/fixture/work/written.txt  +1\n  1  +  hello\nAllow creation of this file?"
    );
    assert_eq!(
        options(&created),
        [("1", "Yes, allow creation"), ("2", "No, deny creation")]
    );

    let asked = prompt(&wide(QUESTION)).unwrap();
    assert_eq!(asked.id, "prompt:Question");
    assert!(!asked.approval && asked.blocking);
    assert_eq!(asked.questions[0].text, "Question 1/1: Pick a colour?");
    // Every numbered row, Write-in included.
    assert_eq!(
        options(&asked),
        [("1", "Red"), ("2", "Blue"), ("3", "Write-in...")]
    );
    // A question whose choices start with "No" is still no approval, and keeps its order.
    let polar = prompt(&wide(
        &QUESTION
            .replace("2. Blue", "2. Nope")
            .replace("3. Write-in...", "3. No"),
    ))
    .unwrap();
    assert!(!polar.approval);
    assert_eq!(options(&polar), [("1", "Red"), ("2", "Nope"), ("3", "No")]);
}

#[test]
fn prompt_is_none_without_a_menu_at_the_bottom() {
    for text in [
        STARTUP,
        DRAFTED,
        AFTER,
        GENERATING,
        QUEUED_SCREEN,
        SLASH,
        RESUME,
        INTERRUPTED,
        QUOTED,
    ] {
        assert_eq!(prompt(&wide(text)), None, "{text}");
    }
    // No highlighted row, two, or numbers out of order.
    assert_eq!(
        prompt(&wide(&COMMAND.replace("> 1. Yes", "  1. Yes"))),
        None
    );
    assert_eq!(prompt(&wide(&COMMAND.replace("  4. No", "> 4. No"))), None);
    assert_eq!(
        prompt(&wide(&COMMAND.replace("  3. Yes", "  5. Yes"))),
        None
    );
}

#[test]
fn footer_model_reads_the_right_side() {
    let expected = Some(("Gemini 3.1 Pro".to_owned(), Some("low".to_owned())));
    for text in [
        STARTUP,
        DRAFTED,
        GENERATING,
        QUEUED_SCREEN,
        COMMAND,
        SLASH,
        RESUME,
    ] {
        assert_eq!(footer_model(&wide(text)), expected, "{text}");
    }
    assert_eq!(footer_model(&at(44, NARROW)), expected);
    let plain = Screen {
        text: format!(
            "---\n>\n---\n? for shortcuts{}Fixture Model",
            " ".repeat(10)
        ),
    };
    assert_eq!(
        footer_model(&plain),
        Some(("Fixture Model".to_owned(), None))
    );
    // Parts before the model are not the model, and the model is never the effort.
    for (side, expected) in [
        ("Fixture part · Gemini 4 Neon · high", ("Gemini 4 Neon", Some("high"))),
        // As a signed-in agy shows it.
        ("auto · Gemini 4 Neon · high", ("Gemini 4 Neon", Some("high"))),
        ("auto · Gemini 4 Carbon", ("Gemini 4 Carbon", None)),
        ("one · two · Gemini 4 Neon · xhigh", ("Gemini 4 Neon", Some("xhigh"))),
        ("Fixture part · Gemini 4 Carbon", ("Gemini 4 Carbon", None)),
        ("Gemini 4 Neon · high", ("Gemini 4 Neon", Some("high"))),
    ] {
        let extra = Screen {
            text: format!("---\n>\n---\n? for shortcuts{}{side}", " ".repeat(10)),
        };
        assert_eq!(
            footer_model(&extra),
            Some((expected.0.to_owned(), expected.1.map(str::to_owned))),
            "{side}"
        );
    }
    // No footer: a shell, the bare left side, an indented conversation row.
    let shell = Screen {
        text: "fixture@host work % ls".into(),
    };
    assert_eq!(footer_model(&shell), None);
    let bare = Screen {
        text: "---\n>\n---\n? for shortcuts".into(),
    };
    assert_eq!(footer_model(&bare), None);
    let row = Screen {
        text: "a much longer row above the last one\n  short reply".into(),
    };
    assert_eq!(footer_model(&row), None);
}

#[test]
fn decisions_survive_highlight_changes_but_never_a_new_prompt() {
    let first = wide(COMMAND);
    let mut active = ActivePrompt::default();
    let form = active.observe(&first).unwrap();
    let mut walk = Walk::default();
    assert!(matches!(
        walk.choose(&form, Some(1), &first, true),
        Step::Keys(_)
    ));
    assert!(active.observe(&wide(STARTUP)).is_none());
    assert_ne!(form.id, active.observe(&first).unwrap().id);
}
#[test]
fn refuses_a_changed_request_before_the_first_key() {
    let form = prompt(&wide(COMMAND)).unwrap();
    let changed = wide(&COMMAND.replace("echo fixture-tool-ran", "echo changed"));
    assert!(matches!(
        Walk::default().choose(&form, Some(0), &changed, true),
        Step::Fail(_)
    ));
}

#[test]
fn a_draft_is_preserved_and_a_steer_waits_for_the_paste() {
    let goal = Goal::Send {
        text: "steer this way".into(),
        mode: Mode::STEER,
        command: false,
    };
    let mut walk = Walk::default();
    assert!(matches!(
        walk.next(&goal, &wide(DRAFTED), true),
        Step::Fail(_)
    ));
    assert!(
        matches!(walk.next(&goal,&wide(GENERATING),true),Step::Keys(keys) if matches!(&keys[..],[Input::Paste(_)]))
    );
    assert!(
        matches!(walk.next(&goal,&wide(BUSY_DRAFT),true),Step::Submit(keys) if matches!(&keys[..],[Input::Raw(bytes)] if bytes==IMMEDIATELY))
    );
}

/// agy 1.5.23 shows a paste of more than 15 lines, or one line of more than 1000 characters, as a placeholder
/// that Return sends in full.
#[test]
fn a_collapsed_paste_is_sent_when_its_size_is_the_message() {
    let lines = (0..16).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    let long = "x".repeat(1001);
    let held = |placeholder: &str| wide(&DRAFTED.replace("hello from dispatch", placeholder));
    for (text, placeholder, sent) in [
        (lines.clone(), "[Pasted text #1 +16 lines]", true),
        // The line ends closing a paste are not counted; blank lines before it are.
        (format!("\n\n{lines}\n\n"), "[Pasted text #3 +18 lines]", true),
        (long.clone(), "[Pasted text #1 1001 chars]", true),
        (format!("{long}\n"), "[Pasted text #12 1001 chars]", true),
        ("é".repeat(1001), "[Pasted text #1 1001 chars]", true),
        // Another paste, or text beside the placeholder, is not this message.
        (lines.clone(), "[Pasted text #1 +17 lines]", false),
        (long.clone(), "[Pasted text #1 1002 chars]", false),
        (lines.clone(), "[Pasted text #1 +16 lines] and more", false),
        (lines.clone(), "[Pasted text #1 +16 lines] [Pasted text #2 +16 lines]", false),
        (lines.clone(), "[Pasted text # +16 lines]", false),
        (lines.clone(), "[Image #1]", false),
    ] {
        let goal = Goal::Send {
            text,
            mode: Mode::PROMPT,
            command: false,
        };
        let mut walk = Walk::default();
        assert!(
            matches!(walk.next(&goal,&wide(STARTUP),true),Step::Keys(keys) if matches!(&keys[..],[Input::Paste(_)])),
            "{placeholder}"
        );
        let step = walk.next(&goal, &held(placeholder), true);
        if sent {
            assert!(
                matches!(step,Step::Submit(keys) if matches!(&keys[..],[Input::Key(Key::Enter)])),
                "{placeholder}"
            );
        } else {
            assert!(matches!(step, Step::Fail(_)), "{placeholder}");
            // Still drawing: wait rather than fail.
            let mut walk = Walk::default();
            walk.next(&goal, &wide(STARTUP), true);
            assert!(matches!(walk.next(&goal, &held(placeholder), false), Step::Wait), "{placeholder}");
        }
    }
}

// agy 1.5.30. A short pane scrolls the rows, and wraps the keyboard hints.
fn picker(rows: &str, track: &str, range: &str) -> Screen {
    wide(&format!(
        "---\n>\n---\nSwitch Model\n\n  Search:\n          ────────────────────\n\n{rows}\n\n  Effort  ◂  {track}  ▸\n             low      high\n  [{range} of 3 items]\n\nKeyboard: ↑/↓ Navigate  ←/→ Effort\n  enter Select  esc Go Back\n\n|"
    ))
}

fn open_picker(goal: &Goal) -> Walk {
    let mut walk = Walk::default();
    assert!(
        matches!(walk.next(goal, &wide(STARTUP), true), Step::Keys(keys) if matches!(&keys[..], [Input::Raw(text)] if text == b"/model"))
    );
    let slash = wide(&SLASH.replace("> /\n", "> /model\n"));
    assert!(
        matches!(walk.next(goal, &slash, false), Step::Keys(keys) if matches!(&keys[..], [Input::Key(Key::Enter)]))
    );
    walk
}

const LAST_ROWS: &str = "  Gemini 4 Carbon\n> Gemini 3.1 Pro    (current · 512K)";
const FIRST_ROWS: &str = "> Gemini 4 Neon\n  Gemini 4 Carbon";

#[test]
fn catalog_collects_scrolled_models_then_dismisses_the_preview() {
    let mut walk = open_picker(&Goal::Models);
    let last = picker(LAST_ROWS, "◉────○", "2-3");
    let first = picker(FIRST_ROWS, "◉────○", "1-2");
    assert!(
        matches!(walk.next(&Goal::Models, &last, false), Step::Keys(keys) if matches!(keys[..], [Input::Key(Key::Down)]))
    );
    assert!(matches!(walk.next(&Goal::Models, &last, false), Step::Wait));
    assert!(
        matches!(walk.next(&Goal::Models, &first, false), Step::Keys(keys) if matches!(keys[..], [Input::Key(Key::Escape)]))
    );
    let Step::Done(menu) = walk.next(&Goal::Models, &wide(STARTUP), false) else {
        panic!("catalog")
    };
    assert_eq!(menu.current.as_deref(), Some("Gemini 3.1 Pro"));
    assert_eq!(
        menu.choices
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["Gemini 4 Neon", "Gemini 4 Carbon", "Gemini 3.1 Pro"]
    );
}

#[test]
fn selection_waits_for_both_the_effort_marker_and_the_new_footer() {
    let goal = Goal::Select {
        model: "Gemini 4 Neon".into(),
        effort: Some("high".into()),
    };
    let mut walk = open_picker(&goal);
    let low = picker(FIRST_ROWS, "◉────○", "1-2");
    let high = picker(FIRST_ROWS, "●━━━━◉", "1-2");
    assert!(
        matches!(walk.next(&goal, &low, false), Step::Keys(keys) if matches!(keys[..], [Input::Key(Key::Right)]))
    );
    assert!(matches!(walk.next(&goal, &low, false), Step::Wait));
    assert!(
        matches!(walk.next(&goal, &high, false), Step::Keys(keys) if matches!(keys[..], [Input::Key(Key::Enter)]))
    );
    let mut done = wide(STARTUP);
    assert!(matches!(walk.next(&goal, &done, false), Step::Wait));
    done.text = done.text.replace(MODEL, "Gemini 4 Neon · high");
    assert!(matches!(walk.next(&goal, &done, false), Step::Done(_)));
}

#[test]
fn picker_preserves_drafts_and_refuses_a_changed_menu() {
    assert!(
        matches!(Walk::default().next(&Goal::Models, &wide(DRAFTED), true), Step::Fail(e) if e.to_string().contains("terminal_draft"))
    );
    let goal = Goal::Efforts {
        model: "Gemini 4 Neon".into(),
    };
    let mut walk = open_picker(&goal);
    assert!(matches!(
        walk.next(&goal, &picker(LAST_ROWS, "◉────○", "2-3"), false),
        Step::Keys(_)
    ));
    let other = picker(&FIRST_ROWS.replace("Carbon", "Argon"), "◉────○", "1-2");
    assert!(matches!(walk.next(&goal, &other, true), Step::Fail(_)));
}

#[test]
fn a_partial_redraw_or_edited_slash_command_is_not_confirmed() {
    let mut walk = Walk::default();
    let goal = Goal::Models;
    assert!(matches!(
        walk.next(&goal, &wide(STARTUP), false),
        Step::Keys(_)
    ));
    let edited = wide(&SLASH.replace("> /\n", "> /mo del\n"));
    assert!(matches!(walk.next(&goal, &edited, true), Step::Fail(_)));
    let mut clipped = picker(FIRST_ROWS, "◉────○", "1-2");
    clipped.text = clipped
        .text
        .replace("1-2 of 3 items]", "1-2 of 3 items]\n  extra row");
    assert!(matches!(
        open_picker(&goal).next(&goal, &clipped, true),
        Step::Fail(_)
    ));
}

#[test]
fn an_unavailable_effort_dismisses_without_selecting() {
    let goal = Goal::Select {
        model: "Gemini 4 Neon".into(),
        effort: Some("absent".into()),
    };
    let mut walk = open_picker(&goal);
    let list = picker(FIRST_ROWS, "◉────○", "1-2");
    assert!(
        matches!(walk.next(&goal, &list, false), Step::Keys(keys) if matches!(keys[..], [Input::Key(Key::Escape)]))
    );
    assert!(matches!(
        walk.next(&goal, &wide(STARTUP), false),
        Step::Fail(_)
    ));
}
