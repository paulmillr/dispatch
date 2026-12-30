//! Codex 0.166 screens, as its TUI drew them in a 120-column terminal (personal values replaced).
use super::menu::{*, goal as goal_report};

const BANNER: &str = "
  >_ OpenAI Codex (v0.166.0)
     ~/work/example

";

const COMPOSER: &str = "
› Ask Codex to do anything

  Model-A high · ~/work/example · ← for agents
";

const PERMISSIONS: &str = "
  Update Model Permissions


  1. Ask for approval          Read and edit workspace files, and ask before network
                               access or edits outside the workspace
› 2. Approve for me (current)  Only ask for actions detected as potentially unsafe
  3. Full Access               Use with caution: Codex can edit files outside this workspace and access the internet
                               without approval
  4. Read Only                 Read workspace files only

  enter select · esc back
";

const USAGE: &str = "
  Usage
  Account example@example.invalid


› 1. View analytics  Usage history
  2. Redeem reset    Check availability

  enter open · esc back
";

const MODEL: &str = "
  Select Model and Effort

› 1. Model-A (current)  Everyday work.
  2. Model-B            Demanding work.
↓

  enter select · esc back
";

const HOOKS: &str = "
  Hooks
  Lifecycle hooks from config and enabled plugins.

  Event                 Installed   Active      Description
› PreToolUse            0           0           Before a tool executes
  PermissionRequest     0           0           When permission is requested
↓

  enter details · esc close
";

const CONFIG: &str = "
  Configuration
  Changes save automatically

   Appearance   Notifications   Input   Sessions   Text selection

› Theme                   example-theme ›      Choose a syntax color palette with a live preview
  Tips                    [x] On               Show helpful shortcuts and suggestions

  left/right group · / search · enter open · esc clear search/close
";

const EXPERIMENTAL: &str = "
  Experimental features
  Checked features are configured on.

› [ ] Prevent sleep while running    Keep your computer awake while Codex is running a thread.

  space toggle · enter save · esc save/close
";

const PAGER: &str = "
~
~
───────────────────────────────────────────────────────────────── 100% ─
 ↑/↓ to scroll · pgup/pgdn to page · home/end to jump
 q close
";

const PICKER: &str = "
    2d ago      Example conversation
  ↓ more
──────────────────────────────────────────────────────── 1 / 50 · 0% ─
 enter resume   ⌃a archive   esc exit   ⌃c exit   tab focus sort/filter   ←/→ change option
 ⌃o comfortable view   ⌃t transcript   ⌃e expand   ↑/↓ browse
";

fn screen(body: &str) -> String {
    format!("{BANNER}{body}")
}

#[test]
fn settings_menus_are_questions_with_their_descriptions() {
    let permissions = prompt(&screen(PERMISSIONS)).expect("/permissions is a question");
    assert_eq!(permissions.title, "Update Model Permissions");
    assert_eq!(permissions.selected, 2);
    assert_eq!(
        permissions.choices,
        vec![
            (1, "Ask for approval".to_owned()),
            (2, "Approve for me (current)".to_owned()),
            (3, "Full Access".to_owned()),
            (4, "Read Only".to_owned()),
        ]
    );
    assert_eq!(
        permissions.details[0].as_deref(),
        Some("Read and edit workspace files, and ask before network access or edits outside the workspace")
    );
    assert_eq!(
        permissions.details[2].as_deref(),
        Some("Use with caution: Codex can edit files outside this workspace and access the internet without approval")
    );
    let usage = prompt(&screen(USAGE)).expect("/usage is a question");
    assert_eq!(usage.title, "Usage\nAccount example@example.invalid");
    assert_eq!(usage.choices.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>(), ["View analytics", "Redeem reset"]);
    assert_eq!(usage.details[1].as_deref(), Some("Check availability"));
    // The interaction carries the description; ids stay the choice numbers.
    let interaction = interaction("session", &Screen { text: screen(PERMISSIONS) }).unwrap();
    assert_eq!(interaction.id, "prompt:session:Update Model Permissions");
    assert_eq!(interaction.questions[0].options[3].id, "4");
    assert_eq!(interaction.questions[0].options[3].detail.as_deref(), Some("Read workspace files only"));
}

#[test]
fn the_model_picker_is_walked_never_asked() {
    assert!(prompt(&screen(MODEL)).is_none());
    assert!(surface(&screen(MODEL)).is_none());
}

#[test]
fn menus_chat_cannot_drive_cover_the_composer() {
    for body in [HOOKS, CONFIG, EXPERIMENTAL, PAGER, PICKER] {
        assert!(prompt(&screen(body)).is_none(), "{body}");
        assert!(surface(&screen(body)).is_some(), "{body}");
    }
    // Questions are answered in Chat; the composer, a running turn and the goal editor are not menus.
    for body in [PERMISSIONS, USAGE, COMPOSER] {
        assert!(surface(&screen(body)).is_none(), "{body}");
    }
    let working = format!("{BANNER}\n• Working (3s • esc to interrupt)\n{COMPOSER}");
    assert!(surface(&working).is_none());
    // Esc pressed once at the composer offers to edit the previous message: still the composer.
    let hint = format!("{BANNER}{COMPOSER}  esc again to edit previous message\n");
    assert!(surface(&hint).is_none());
}

#[test]
fn reports_of_codex_0_166_are_read() {
    let before = screen(COMPOSER);
    let pwd = screen(&format!("\n• Current working directory: /work/example\n{COMPOSER}"));
    assert_eq!(report("/pwd", &before, &pwd).as_deref(), Some("/work/example"));
    let ps = screen(&format!("\n/ps\n\nBackground terminals\n\n  • No background terminals running.\n{COMPOSER}"));
    assert_eq!(report("/ps", &before, &ps).as_deref(), Some("• No background terminals running."));
    let mcp = screen(&format!(
        "\n/mcp\n\n🔌  MCP Tools\n\n  • example_tools: connected (3 tools)\n\n  Use /mcp verbose for tools and resources.\n{COMPOSER}"
    ));
    assert_eq!(
        report("/mcp", &before, &mcp).as_deref(),
        Some("• example_tools: connected (3 tools)\n\nUse /mcp verbose for tools and resources.")
    );
    let goal = screen(&format!("\n• Usage: /goal [<objective>|clear|edit|pause|resume] No goal is currently set.\n{COMPOSER}"));
    assert_eq!(goal_report(&goal), Some(("No goal is currently set.".to_owned(), false)));
}

#[test]
fn status_of_codex_0_166_is_read() {
    let text = screen(&format!(
        "
/status

  >_ OpenAI Codex (v0.166.0)

  Visit https://example.invalid/usage for up-to-date
  information on rate limits and credits

  Server:              Local background server
  Model:               Model-A (reasoning high)
  Model provider:      openai
  Directory:           ~/work/example
  Permissions:         Workspace write
  Agents.md:           AGENTS.md
  Account:             example@example.invalid (Example plan)
  Collaboration mode:  Default
  Session:             00000000-0000-4000-8000-000000000001

  Weekly limit:        [███████████░░░░░░░░░] 57% left (resets 7:49 PM)
{COMPOSER}"
    ));
    let status = status(&text).expect("/status");
    assert_eq!(status.session, "00000000-0000-4000-8000-000000000001");
    assert_eq!(status.mode.as_deref(), Some("default"));
    assert!(status.text.starts_with("Model:               Model-A (reasoning high)"));
}

fn walked(walk: &mut Walk, model: &str, body: &str) -> Step {
    let binding = Binding { session: "019a0000-0000-7000-8000-000000000001".into() };
    let goal = Selection { model: model.into(), effort: Some("low".into()) };
    step(&binding, &goal, &Screen { text: body.into() }, walk)
}

/// The one key a step presses, if that is all it does.
fn key(step: Step) -> Option<term::Key> {
    match step { Step::Keys(keys) => match keys.as_slice() { [Input::Key(key)] => Some(*key), _ => None }, _ => None }
}

#[test]
fn a_model_below_the_window_is_scrolled_to() {
    let scrolled = "
  Select Model and Effort

  2. Model-B            Demanding work.
› 3. Model-C            Security work.

  enter select · esc back
";
    let mut walk = Walk::default();
    assert_eq!(key(walked(&mut walk, "Model-C", MODEL)), Some(term::Key::Down));
    assert_eq!(key(walked(&mut walk, "Model-C", scrolled)), Some(term::Key::Enter));
}

/// Codex 0.180's menu, its window scrolled down: no number after the ninth row, and names spelled without the catalog's
/// hyphens.
const LONG: &str = "
  Select Model and Effort

↑
  7. GPT-6 Sol              Legacy model for coding and everyday work.
  8. GPT-6 Luna             Fast and affordable model for easier tasks.
  9. GPT-5.6 Sol (current)  Legacy model for coding and everyday work.
›     GPT-5.6 Terra         Legacy balanced model for agentic coding.
↓
  enter select · esc back
";

fn labelled(model: &str, label: &str) -> Walk {
    let mut walk = Walk::default();
    walk.labels = vec![(model.into(), label.into())];
    walk
}

#[test]
fn a_model_is_found_however_codex_spells_it() {
    let mut walk = labelled("gpt-5.6-sol", "GPT-5.6-Sol");
    assert_eq!(key(walked(&mut walk, "gpt-5.6-sol", LONG)), Some(term::Key::Up));
}

#[test]
fn models_after_the_ninth_have_no_number() {
    let mut walk = labelled("gpt-5.6-terra", "GPT-5.6-Terra");
    assert_eq!(key(walked(&mut walk, "gpt-5.6-terra", LONG)), Some(term::Key::Enter));
    // The one after it is still below the window.
    let mut walk = labelled("gpt-5.6-luna", "GPT-5.6-Luna");
    assert_eq!(key(walked(&mut walk, "gpt-5.6-luna", LONG)), Some(term::Key::Down));
    // A window in which no row has a number.
    let last = "
  Select Model and Effort

↑
      GPT-5.6 Terra         Legacy balanced model for agentic coding.
›     GPT-5.6 Luna          Fast and affordable model for easier tasks.

  enter select · esc back
";
    assert_eq!(key(walked(&mut walk, "gpt-5.6-luna", last)), Some(term::Key::Enter));
}

#[test]
fn a_model_codex_does_not_list_closes_the_menu_before_failing() {
    let whole = MODEL.replace("↓\n", "");
    let mut walk = Walk::default();
    assert_eq!(key(walked(&mut walk, "Model-Z", &whole)), Some(term::Key::Escape));
    // Until the composer is back the menu is still closing.
    assert_eq!(key(walked(&mut walk, "Model-Z", &whole)), Some(term::Key::Escape));
    assert!(matches!(walked(&mut walk, "Model-Z", COMPOSER), Step::Fail(error) if error.to_string().starts_with("menu:")));
}

/// Codex 0.178's /status panel, one tab at a time (as drawn over the transcript).
fn panel_tab(rows: &str) -> String {
    screen(&format!("
› hello

• Local fixture reply: hello

  >_ Session status                                                                v0.178.0

   Overview   Configuration   Session

{rows}

  ←/→ tabs · ↑/↓/j/k select · c copy all · esc close
"))
}

#[test]
fn status_panel_of_codex_0_178_is_read_over_its_tabs() {
    let overview = panel_tab("  Server:              unix:///tmp/example/control.sock (v0.178.0)
  Model:               dispatch-fixture (reasoning none)
  Token usage:         130 total  (100 input + 30 output)
  Limits:              not available for this account");
    let configuration = panel_tab("  Model:               dispatch-fixture (reasoning none)
  Model provider:      dispatch_fixture
  Directory:           ~/work/example
  Permissions:         Workspace (Ask for approval)
  Agents.md:           <none>");
    let session = panel_tab("  Thread name:         Dispatch fixture conversation
  Collaboration mode:  Default
  Session:             00000000-0000-4000-8000-000000000001");
    // Not the inline report older versions print.
    assert!(status(&session).is_none() && status(&configuration).is_none());
    let mut fields = Vec::new();
    for tab in [&overview, &configuration] {
        fields.extend(panel(tab).expect("a panel tab"));
        assert!(gathered(&fields).is_none(), "the session is on the last tab");
    }
    fields.extend(panel(&session).expect("the session tab"));
    let status = gathered(&fields).expect("/status over three tabs");
    assert_eq!(status.session, "00000000-0000-4000-8000-000000000001");
    assert_eq!(status.name.as_deref(), Some("Dispatch fixture conversation"));
    assert_eq!(status.mode.as_deref(), Some("default"));
    assert!(status.text.contains("Permissions: Workspace (Ask for approval)"));
    // The panel closed, the composer back: no panel.
    assert!(panel(&screen("\n› hello\n")).is_none());
}

#[test]
fn status_command_walks_the_panel_tabs_then_closes_it() {
    let binding = Binding { session: "00000000-0000-4000-8000-000000000001".into() };
    let mut reading = Reading::new("/status").expect("/status");
    let before = Screen { text: screen("\n› hello\n") };
    assert!(matches!(reading.step(&binding, &before, None, None), Step::Keys(_)));
    let tab = |rows: &str| Screen { text: panel_tab(rows) };
    let overview = tab("  Model:               dispatch-fixture (reasoning none)");
    let configuration = tab("  Permissions:         Workspace (Ask for approval)");
    let session = tab("  Thread name:         Named\n  Collaboration mode:  Default\n  Session:             00000000-0000-4000-8000-000000000001");
    assert!(matches!(key(reading.step(&binding, &overview, None, None)), Some(term::Key::Right)));
    assert!(matches!(reading.step(&binding, &overview, None, None), Step::Wait), "the same tab is not moved past twice");
    assert!(matches!(key(reading.step(&binding, &configuration, None, None)), Some(term::Key::Right)));
    assert!(matches!(key(reading.step(&binding, &session, None, None)), Some(term::Key::Escape)));
    assert!(matches!(reading.step(&binding, &session, None, None), Step::Wait), "closing");
    // Closed, the screen is the one before the command.
    let closed = Screen { text: screen("\n› hello\n") };
    match reading.step(&binding, &closed, None, None) {
        Step::Done(menu) => assert!(menu.result.expect("a result").1.contains("Session: 00000000-0000-4000-8000-000000000001")),
        _ => panic!("the status once the panel closed"),
    }
    assert_eq!(reading.reported().and_then(|status| status.name.as_deref()), Some("Named"));
}
