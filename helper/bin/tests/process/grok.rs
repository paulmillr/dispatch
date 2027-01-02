//! Real Grok Build in tmux against its loopback model, a feature at a time (test/chat-torture.py grok).
use super::*;

fn chat(device: &Device) -> u32 { device.chat.unwrap() }
fn written(answer: &Option<Outcome>) -> bool {
    matches!(answer, Some(Outcome::Ok(bytes)) if api::ChatSent::decode(bytes).is_some_and(|sent| sent.written))
}

/// The Grok under test: 1.x, or 2.0 as `grok-unified`.
fn unified() -> bool { std::env::var("DISPATCH_TEST_GROK").is_ok_and(|tool| tool == "grok-unified") }
fn tool() -> PathBuf { checkout().join("build/test-tools/bin").join(std::env::var("DISPATCH_TEST_GROK").unwrap_or_else(|_| "grok".into())) }

/// Whether Grok runs in its minimal mode.
fn minimal() -> bool { std::env::var("DISPATCH_TEST_SCREEN").is_ok_and(|screen| screen == "minimal") }
/// Starts Grok in the account's pane again, with an option of the fixture's launcher.
fn relaunch(account: &Account, option: &str, grok: &std::path::Path) {
    let script = checkout().join("scripts/grok_fixture.py");
    let mut words: Vec<&std::ffi::OsStr> = vec!["respawn-pane".as_ref(), "-k".as_ref(), "-t".as_ref(), "torture".as_ref(), PYTHON.as_ref(),
        script.as_ref(), "launch".as_ref(), option.as_ref(), "--state".as_ref(), account.state.as_ref(), "--grok".as_ref(), grok.as_ref()];
    if minimal() { words.push("--minimal".as_ref()); }
    account.terminal.run(&words);
}

pub(super) struct Case { pub(super) account: Account, pub(super) device: Device }
impl Case {
    fn new() -> Self { Self::of(Account::new("grok")) }
    pub(super) fn of(account: Account) -> Self {
        let mut device = Device::start(&account.root);
        assert!(device.open(Duration::from_secs(60)), "the chat did not open:\n{}", account.terminal.screen());
        let mut case = Self { account, device };
        case.records();
        case
    }
    fn records(&mut self) {
        let key = api::ChatKey::Open(api::ChatKeyOpen { chat: chat(&self.device) });
        let _opened = self.device.done(commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object: 4, key }.encoded());
    }
    /// Waits until `done`, following the chat its pane shows: another conversation is another chat.
    pub(super) fn until(&mut self, what: &str, done: impl Fn(&Device, &Account) -> bool) {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let before = self.device.chat;
            self.device.pump(Duration::from_millis(30));
            if self.device.chat != before { self.follow(); }
            if done(&self.device, &self.account) { return }
            assert!(Instant::now() < until && !self.device.ended, "{what}: chat {:?}, {:?}\n{:#?}\n{}", self.device.chat,
                self.device.value.as_ref().map(|v| (v.busy, &v.model, &v.effort, &v.attention, &v.interactions)),
                self.device.records.iter().rev().take(5).map(|r| format!("{} {} {:.80}", r.kind.0, r.title, r.text)).collect::<Vec<_>>(), self.account.terminal.screen());
        }
    }
    fn follow(&mut self) {
        for object in [2, 4] {
            let _closed = self.device.done(commands::ChatClose::PART, commands::ChatClose::ID, api::ChatCloseParams { object }.encoded());
        }
        self.device.value = None;
        self.device.records.clear();
        let key = api::ChatKey::Chat(api::ChatKeyChat { chat: chat(&self.device) });
        let _opened = self.device.done(commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object: 2, key }.encoded());
        self.records();
    }
    fn keys(&self, keys: &[&str]) {
        for key in keys {
            self.account.terminal.run(&["send-keys".as_ref(), "-t".as_ref(), "torture".as_ref(), key.as_ref()]);
            std::thread::sleep(Duration::from_millis(400));
        }
    }
    pub(super) fn send(&mut self, text: &str) { self.say(text, api::ChatMode::PROMPT) }
    fn say(&mut self, text: &str, mode: api::ChatMode) {
        let call = self.device.send(text.into(), mode);
        let answer = self.device.answer(call, Duration::from_secs(30));
        assert!(written(&answer), "{text}: {answer:?}\n{}", self.account.terminal.screen());
    }
    fn command(&mut self, text: &str) {
        let params = api::ChatCommandParams { chat: chat(&self.device), text: text.into() };
        let call = self.device.ask(commands::ChatCommand::PART, commands::ChatCommand::ID, params.encoded());
        let answer = self.device.answer(call, Duration::from_secs(30));
        assert!(matches!(answer, Some(Outcome::Ok(_))), "{text}: {answer:?}\n{}", self.account.terminal.screen());
    }
    fn replied(&mut self, text: &str) {
        self.until(text, |device, _| !busy(device) && device.records.iter().any(|r| r.kind == api::ChatKind::ASSISTANT && r.text.contains(text)));
    }
    /// The card chat shows now.
    fn asked(&mut self) -> api::ChatInteraction {
        self.until("a card", |device, _| device.value.as_ref().is_some_and(|v| !v.interactions.is_empty()));
        self.device.value.as_ref().unwrap().interactions[0].clone()
    }
    fn answer(&mut self, card: &api::ChatInteraction, reply: api::ChatReply) {
        let params = api::ChatAnswerParams { chat: chat(&self.device), interaction: card.id.clone(),
            answers: vec![api::ChatAnswer { question: card.questions[0].id.clone(), reply }] };
        let call = self.device.ask(commands::ChatAnswer::PART, commands::ChatAnswer::ID, params.encoded());
        let answer = self.device.answer(call, Duration::from_secs(20));
        assert!(written(&answer), "{answer:?}\n{}", self.account.terminal.screen());
    }
    fn catalog(&mut self, model: Option<&str>) -> api::ChatCatalog {
        self.device.catalog = None;
        let key = api::ChatKey::Catalog(api::ChatKeyCatalog { chat: chat(&self.device), model: model.map(str::to_owned) });
        self.device.done(commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object: 3, key }.encoded()).unwrap();
        self.until("the menu", |device, _| device.catalog.as_ref().is_some_and(|c| c.error.is_some() || !c.models.is_empty() || !c.efforts.is_empty()));
        let _closed = self.device.done(commands::ChatClose::PART, commands::ChatClose::ID, api::ChatCloseParams { object: 3 }.encoded());
        self.device.catalog.clone().unwrap()
    }
    /// Every message the model was asked, in the conversation `text` is in.
    fn conversation(&self, text: &str) -> String {
        let log = std::fs::read_to_string(self.account.state.join("requests.jsonl")).unwrap();
        log.lines().rev().find(|line| line.contains("\"kind\": \"post\"") && line.contains(text)).unwrap_or_default().to_owned()
    }
}
fn busy(device: &Device) -> bool { device.value.as_ref().is_none_or(|value| value.busy) }
fn pick(indices: &[u16]) -> api::ChatReply { api::ChatReply::Options(api::ChatReplyOptions { indices: indices.to_vec() }) }
fn tools(device: &Device) -> Vec<(String, String, Option<i32>, bool)> {
    device.records.iter().filter(|r| r.kind == api::ChatKind::TOOL).filter_map(|r| {
        let tool = r.tool.as_ref()?;
        Some((tool.title.clone(), tool.summary.clone(), r.exit_code, r.completed))
    }).collect()
}

#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn chat_does_what_the_terminal_can() {
    let mut case = Case::new();
    let work = case.account.state.join("work");
    case.until("its model and its name", |device, _| device.value.as_ref().is_some_and(|v| v.key == "grok" && v.conversation.is_some() && v.model.as_deref() == Some("Fixture One")));
    case.send("hello thinking");
    case.replied("Grok fixture reply: hello thinking");
    assert!(case.device.records.iter().any(|r| r.kind == api::ChatKind::REASONING && r.text.contains("checking the request")));
    case.until("its title", |device, _| device.value.as_ref().is_some_and(|v| v.title.as_deref() == Some("hello thinking")));

    // Typed as it is: Grok would run text that begins with '/', and shows a paste of many lines as their count.
    case.send("/model nothing\nsecond line");
    case.replied("/model nothing");
    let long = (1..=30).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
    case.send(&long);
    case.replied("row 30");
    case.send(&"many words ".repeat(200));
    case.replied("many words many words");

    // Allowed once, turned down, and each only what it says.
    case.send("run the tool");
    let card = case.asked();
    assert!(card.approval && card.questions[0].text.contains("echo fixture-tool-ran"), "{card:?}");
    assert!(!work.join("fixture-tool.txt").exists());
    case.answer(&card, pick(&[0]));
    case.replied("The tool finished.");
    assert!(work.join("fixture-tool.txt").exists());
    case.send("write file");
    let card = case.asked();
    assert!(card.approval && card.questions[0].text.contains("fixture-written.txt"), "{card:?}");
    case.answer(&card, pick(&[1]));
    case.until("the turn's end", |device, _| !busy(device));
    assert!(!work.join("fixture-written.txt").exists(), "turned down");
    case.send("write file");
    let card = case.asked();
    case.answer(&card, pick(&[0]));
    case.until("the file", |device, _| !busy(device) && work.join("fixture-written.txt").exists());
    case.send("steps");
    case.until("the checklist", |device, _| !busy(device) && tools(device).iter().any(|(title, ..)| title == "Tasks"));
    let shown = tools(&case.device);
    println!("TOOLS {shown:?}");
    assert!(shown.iter().any(|(title, summary, ..)| title == "Patch" && summary.contains("fixture-written.txt")), "{shown:?}");

    // A choice, words of one's own, and two questions of which one takes several.
    case.send("question one");
    let card = case.asked();
    assert!(!card.approval && card.questions[0].custom);
    case.answer(&card, pick(&[1]));
    case.replied(if unified() { "Selected option(s) blue" } else { "\"Which colour should the fixture use?\"=\"Blue\"" });
    case.send("question two");
    let card = case.asked();
    case.answer(&card, api::ChatReply::Text(api::ChatReplyText { text: "Green, please".into() }));
    case.replied("Green, please");
    case.send("two questions");
    let card = case.asked();
    case.answer(&card, pick(&[0]));
    case.until("the second question", |device, _| device.value.as_ref().is_some_and(|v| v.interactions.first().is_some_and(|i| i.questions[0].multiple)));
    let card = case.asked();
    case.answer(&card, pick(&[0, 1]));
    case.replied(if unified() { "Selected option(s) small, large" } else { "\"Which sizes should it make?\"=\"Small, Large\"" });
    case.send("question three");
    let card = case.asked();
    case.answer(&card, api::ChatReply::Skip);
    case.replied("declined to answer");

    // Stop, then a message into a running turn.
    case.send("slow one");
    // Its reply reaches the transcript, and chat, only once it is whole.
    case.until("a running turn", |device, account| busy(device) && account.terminal.screen().contains("tick 2"));
    let call = case.device.ask(commands::ChatStop::PART, commands::ChatStop::ID, api::ChatRef { chat: chat(&case.device) }.encoded());
    assert!(matches!(case.device.answer(call, Duration::from_secs(20)), Some(Outcome::Ok(_))));
    case.until("the turn's end", |device, account| !busy(device) && account.terminal.screen().contains("Turn cancelled by user"));
    case.send("slow two");
    case.until("a running turn", |device, _| busy(device) && device.records.iter().any(|r| r.text.contains("slow two")));
    case.say("steer me", api::ChatMode::STEER);
    // 1.x's minimal mode does not say whether it waits: it goes when the turn ends, here by a Stop.
    if minimal() && !unified() {
        case.until("the message in Grok's queue", |_, account| account.terminal.screen().contains("1 queued"));
        case.keys(&["C-c"]);
    }
    case.replied("Grok fixture reply: steer me");

    // The model picker, which reads without choosing.
    let models = case.catalog(None);
    assert_eq!((models.models.iter().map(|m| m.choice.label.as_str()).collect::<Vec<_>>(), models.current.as_deref(), &models.error),
        (vec!["Fixture One", "Fixture Two", "Fixture Deep"], Some("Fixture One"), &None));
    let efforts = case.catalog(Some("Fixture Deep"));
    assert_eq!(efforts.efforts.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["low", "medium", "high"], "{efforts:?}");
    let screen = case.account.terminal.screen();
    assert!(screen.contains(if minimal() { "Fixture One · " } else { "Fixture One ─╯" }) && !screen.contains("/model"), "only read:\n{}", case.account.terminal.screen());
    for (model, effort) in [("Fixture Deep", Some("high")), ("Fixture Two", None)] {
        let params = api::ChatModelParams { chat: chat(&case.device), model: model.into(), effort: effort.map(str::to_owned) };
        let call = case.device.ask(commands::ChatModel::PART, commands::ChatModel::ID, params.encoded());
        let answer = case.device.answer(call, Duration::from_secs(30));
        assert!(written(&answer), "{model}: {answer:?}\n{}", case.account.terminal.screen());
        case.until(model, |device, _| device.value.as_ref().is_some_and(|v| v.model.as_deref() == Some(model) && v.effort.as_deref() == effort));
    }

    // Work left running, and the turn of Grok's own once it ends.
    case.send("background task");
    let card = case.asked();
    case.answer(&card, pick(&[0]));
    case.until("a background command", |device, _| !busy(device) && device.value.as_ref().is_some_and(|v| v.shells.iter().any(|s| s.command.as_deref().is_some_and(|c| c.contains("sleep 90")))));
    case.send("error 400");
    case.until("the error", |device, _| !busy(device) && device.records.iter().any(|r| r.kind == api::ChatKind::NOTICE && r.title == "Error" && r.text.contains("Fixture HTTP 400")));

    // No more questions, until it is turned off: the state says so all the while, and Grok saved it.
    let mode = |device: &Device| device.value.as_ref().and_then(|v| v.mode.clone());
    assert_eq!(mode(&case.device), None);
    case.send("tool once more");
    let card = case.asked();
    let always = card.questions[0].options.iter().position(|option| option.id == "always-approve").unwrap();
    assert!(always >= 2, "never Allow or Deny: {card:?}");
    case.answer(&card, pick(&[always as u16]));
    case.until("the mode", |device, _| !busy(device) && mode(device).as_deref() == Some("always-approve"));
    std::fs::remove_file(work.join("fixture-tool.txt")).unwrap();
    case.send("tool unasked");
    case.until("a command nobody was asked about", |device, _| !busy(device) && work.join("fixture-tool.txt").exists());
    case.command("/always-approve");
    case.until("the mode off", |device, _| mode(device).is_none());
    case.send("tool asked again");
    let card = case.asked();
    case.answer(&card, pick(&[1]));
    case.until("the turn's end", |device, _| !busy(device));
    let config = std::fs::read_to_string(case.account.state.join("grok-home/.grok/config.toml")).unwrap();
    assert!(!config.contains("permission_mode = \"always-approve\""), "turned off for later sessions too:\n{config}");
    case.device.end(false);
}

fn said(device: &Device, text: &str) -> bool {
    device.records.iter().any(|r| r.kind == api::ChatKind::ASSISTANT && r.text.contains(text))
}

/// A plan: changed, dropped and built, each time with its text in the conversation.
#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn a_plan_is_decided_in_chat() {
    let mut case = Case::new();
    let mode = |device: &Device| device.value.as_ref().and_then(|v| v.mode.clone());
    case.send("make a plan");
    let card = case.asked();
    assert_eq!((card.approval, card.questions[0].options.len(), card.questions[0].custom), (false, 2, true), "{card:?}");
    case.until("the plan", |device, _| said(device, "# Harbour plan") && mode(device).as_deref() == Some("plan"));
    let call = case.device.send("not for the plan".into(), api::ChatMode::PROMPT);
    let answer = case.device.answer(call, Duration::from_secs(20));
    assert!(!written(&answer) && !case.account.terminal.screen().contains("not for the plan"), "{answer:?}\n{}", case.account.terminal.screen());
    case.answer(&card, api::ChatReply::Text(api::ChatReplyText { text: "/shorter please\nand in one step".into() }));
    if unified() {
        // 2.0 takes them as a message of their own, and asks again about the plan that stands.
        case.until("the words", |device, _| said(device, "and in one step"));
        let card = case.asked();
        case.answer(&card, pick(&[1]));
        case.until("the plan dropped", |device, _| !busy(device) && mode(device).is_none());
    } else {
        case.replied("and in one step");
        assert_eq!(mode(&case.device).as_deref(), Some("plan"), "still planning");
    }
    for (pick_at, outcome) in [(1, "chose to abandon the plan"), (0, "Your plan has been approved")] {
        case.send("make a plan");
        let card = case.asked();
        // Left in the box under the plan, as a click there does.
        if pick_at == 0 { case.keys(&["Tab"]); }
        case.answer(&card, pick(&[pick_at]));
        // 2.0's turn ended with its plan: the one that builds it is another, which begins with the plan.
        if unified() { case.until(outcome, |device, _| !busy(device) && (pick_at == 1 || said(device, "Implement the plan as specified"))); } else { case.replied(outcome); }
        case.until("plan mode off", |device, _| mode(device).is_none());
    }
    case.send("make a plan");
    case.asked();
    let call = case.device.ask(commands::ChatStop::PART, commands::ChatStop::ID, api::ChatRef { chat: chat(&case.device) }.encoded());
    assert!(matches!(case.device.answer(call, Duration::from_secs(20)), Some(Outcome::Ok(_))));
    case.until("the turn's end", |device, _| !busy(device));
    case.device.end(false);
}

/// What is known beside the words: the context used, a subagent's task and tokens, the plan's limits.
#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn tokens_subagents_and_limits_are_known() {
    let mut case = Case::new();
    let usage = |device: &Device| device.value.as_ref().and_then(|v| v.usage.clone()).map(|usage| (usage.last, usage.window));
    case.send("hello");
    case.replied("Grok fixture reply: hello");
    case.until("the context used", |device, _| usage(device) == Some((Some(180), Some(200_000))));

    case.send("subagent");
    let card = case.asked();
    case.answer(&card, pick(&[0]));
    case.until("the subagent", |device, _| device.value.as_ref().is_some_and(|v| v.agents == ["general-purpose"]
        && matches!(&v.subagents[..], [agent] if agent.name.as_deref() == Some("Fixture research") && agent.started_ms.is_some())));
    case.until("its end", |device, _| !busy(device) && device.value.as_ref().is_some_and(|v| v.agents.is_empty() && v.subagents.is_empty()));

    // Without a sign-in Grok has no plan of its own to tell of, and says so.
    let call = case.device.ask(commands::ChatLimits::PART, commands::ChatLimits::ID, api::ChatLimitsParams { chat: chat(&case.device) }.encoded());
    let answer = case.device.answer(call, Duration::from_secs(25));
    println!("LIMITS {answer:?}");
    assert!(matches!(&answer, Some(Outcome::Error(why)) if why.starts_with("unavailable: ")) || matches!(&answer, Some(Outcome::Ok(bytes)) if api::ChatLimits::decode(bytes).is_some_and(|limits| limits.windows.is_empty())), "{answer:?}");
    case.device.end(false);
}

#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn a_goal_is_paused_and_cleared_at_once() {
    let mut case = Case::new();
    let goal = |device: &Device| device.value.as_ref().and_then(|v| v.goal.clone()).map(|goal| (goal.objective, goal.status));
    case.command("/goal Tidy the notes with a sleepy tool");
    // 1.x has a subagent plan it first, which asks to write its file.
    let card = case.asked();
    assert_eq!(goal(&case.device), Some(("Tidy the notes with a sleepy tool".into(), "active".into())));
    if unified() { case.answer(&card, pick(&[0])); return paused(case) }
    case.until("its planner's tokens", |device, _| device.value.as_ref().is_some_and(|v| {
        matches!(&v.subagents[..], [agent] if agent.name.as_deref() == Some("goal plan writer") && agent.tokens.is_some())
    }));
    case.answer(&card, pick(&[0]));
    let card = case.asked();
    case.answer(&card, pick(&[0]));
    paused(case)
}
fn paused(mut case: Case) {
    let goal = |device: &Device| device.value.as_ref().and_then(|v| v.goal.clone()).map(|goal| (goal.objective, goal.status));
    case.until("its work", |_, account| account.terminal.screen().contains("Fixture command…"));
    let begun = Instant::now();
    case.command("/goal pause");
    case.until("a pause", |device, _| !busy(device) && goal(device).is_some_and(|(_, status)| status == "paused"));
    assert!(begun.elapsed() < Duration::from_secs(6), "at once, not when its work is done: {:?}", begun.elapsed());
    assert!(case.device.records.iter().any(|r| r.text == "Working on the goal: Tidy the notes with a sleepy tool"));
    if unified() {
        let params = api::ChatCommandParams { chat: chat(&case.device), text: "/goal clear".into() };
        let call = case.device.ask(commands::ChatCommand::PART, commands::ChatCommand::ID, params.encoded());
        let answer = case.device.answer(call, Duration::from_secs(20));
        assert!(matches!(&answer, Some(Outcome::Error(why)) if why.contains("cannot clear a goal")), "{answer:?}");
        return case.device.end(false)
    }
    case.command("/goal clear");
    case.until("no goal", |device, _| goal(device).is_none() && said(device, "Goal cleared."));
    case.device.end(false);
}

/// After each turn Grok shows a next message of its own in the empty prompt: nobody typed it, so Chat's messages go, one that
/// begins as it does too, sent or queued. What is typed there still holds them. With a status line of the user's own below.
#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn a_suggestion_in_the_prompt_holds_no_message_back() {
    let account = Account::new("grok");
    relaunch(&account, "--status-line", &tool());
    let mut device = Device::start(&account.root);
    assert!(device.open(Duration::from_secs(60)), "the chat did not open:\n{}", account.terminal.screen());
    let mut case = Case { account, device };
    case.records();
    let offered = |_: &Device, account: &Account| account.terminal.screen().contains("❯ review the staged changes") && account.terminal.screen().contains("% ctx");
    case.send("hello");
    case.replied("Grok fixture reply: hello");
    case.until("the suggestion", offered);
    case.send("review");
    case.replied("Grok fixture reply: review");
    case.until("the next suggestion", offered);
    let call = case.device.queue("from the queue".into());
    assert!(matches!(case.device.answer(call, Duration::from_secs(20)), Some(Outcome::Ok(_))));
    case.replied("Grok fixture reply: from the queue");
    case.until("another suggestion", offered);
    case.send("review the staged changes");
    case.replied("Grok fixture reply: review the staged changes");

    case.until("the last suggestion", offered);
    case.account.terminal.run(&["send-keys".as_ref(), "-t".as_ref(), "torture".as_ref(), "-l".as_ref(), "half a thought".as_ref()]);
    case.until("what is typed", |_, account| account.terminal.screen().contains("❯ half a thought"));
    let call = case.device.send("not now".into(), api::ChatMode::PROMPT);
    let answer = case.device.answer(call, Duration::from_secs(20));
    assert!(matches!(&answer, Some(Outcome::Error(why)) if why.starts_with("terminal_draft") && why.contains("half a thought")), "{answer:?}");
    case.device.end(false);
}

/// A steer where Grok is set to take it into the turn: nothing is cut off.
#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn a_steer_goes_where_groks_own_setting_puts_it() {
    let account = Account::new("grok");
    relaunch(&account, "--steer", &tool());
    let mut device = Device::start(&account.root);
    assert!(device.open(Duration::from_secs(60)), "the chat did not open:\n{}", account.terminal.screen());
    let mut case = Case { account, device };
    case.records();
    case.send("sleepy tool");
    let card = case.asked();
    case.answer(&card, pick(&[0]));
    case.until("a running command", |_, account| account.terminal.screen().contains("Fixture command…"));
    case.say("look at the sky too", api::ChatMode::STEER);
    case.until("the message in the turn", |device, _| !busy(device) && device.records.iter().any(|r| r.kind == api::ChatKind::USER && r.text == "look at the sky too"));
    let turns = case.device.records.iter().filter(|r| r.kind == api::ChatKind::TURN_STARTED).count();
    assert_eq!(turns, 1, "{}", case.account.terminal.screen());
    assert!(case.account.state.join("work/fixture-slow.txt").exists(), "its command ran to its end");
    case.device.end(false);
}

/// One Grok keeps several conversations open, and `/resume` of an open one tells nobody: a message goes where the screen
/// shows it will, or nowhere.
#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn messages_go_to_the_conversation_shown() {
    let mut case = Case::new();
    let conversation = |device: &Device| device.value.as_ref().and_then(|v| v.conversation.clone());
    case.send("first talk");
    case.replied("Grok fixture reply: first talk");
    let first = conversation(&case.device).unwrap();
    case.command("/new");
    case.until("a new conversation", |device, _| conversation(device).is_some_and(|id| id != first));
    case.send("second talk");
    case.replied("Grok fixture reply: second talk");
    assert!(!case.conversation("second talk").contains("first talk"));
    let second = conversation(&case.device).unwrap();

    // Typed in the terminal, back to the first: chat goes with it, with what was said there.
    case.keys(&[&format!("/resume {first}"), "Enter"]);
    case.until("the first again", |device, _| conversation(device).as_ref() == Some(&first) && device.records.iter().any(|r| r.text.contains("first talk")));
    case.send("more of the first");
    case.replied("Grok fixture reply: more of the first");
    let asked = case.conversation("more of the first");
    assert!(asked.contains("first talk") && !asked.contains("second talk"), "{asked}");

    // Minimal mode has no dashboard.
    if minimal() { return case.device.end(false) }
    // The dashboard's box starts another agent: nothing is typed into it.
    case.keys(&["C-\\"]);
    case.until("the dashboard", |_, account| account.terminal.screen().contains("+ New Agent"));
    let call = case.device.send("not for a new agent".into(), api::ChatMode::PROMPT);
    let answer = case.device.answer(call, Duration::from_secs(20));
    assert!(matches!(&answer, Some(Outcome::Error(why)) if why.starts_with("not_ready")) || matches!(&answer, Some(Outcome::Ok(_)) if !written(&answer)), "{answer:?}");
    assert!(!case.account.terminal.screen().contains("not for a new agent"), "{}", case.account.terminal.screen());
    case.keys(&["Down", "Down", "Enter"]);
    case.until("one opened from the dashboard", |device, account| account.terminal.screen().contains('‹') && conversation(device).is_some());
    let shown = account_shows(&case);
    println!("SHOWN {shown}, first {first}, second {second}");
    let id = if shown == "first" { first } else { second };
    case.until("its chat", |device, _| conversation(device).as_ref() == Some(&id));
    case.send("from the dashboard");
    case.replied("Grok fixture reply: from the dashboard");
    assert!(case.conversation("from the dashboard").contains(&format!("{shown} talk")));
    case.device.end(false);
}
fn account_shows(case: &Case) -> &'static str {
    if case.account.terminal.screen().lines().find(|line| !line.trim().is_empty()).is_some_and(|line| line.contains("first talk")) { "first" } else { "second" }
}

/// `/minimal` and `/fullscreen` change how the same Grok draws, in the middle of a conversation: chat goes on in either.
#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn a_switch_of_modes_keeps_the_chat() {
    let mut case = Case::new();
    case.send("hello");
    case.replied("Grok fixture reply: hello");
    let first = chat(&case.device);
    for (there, text) in [(!minimal(), "in the other"), (minimal(), "and back")] {
        case.keys(&[if there { "/minimal" } else { "/fullscreen" }, "Enter"]);
        case.until("the other mode", |_, account| account.terminal.screen().contains(if there { "Switched to minimal mode" } else { "[Dashboard]" }));
        case.send(text);
        case.replied(&format!("Grok fixture reply: {text}"));
        // Taller than the prompt's room.
        let long = (1..=900).map(|n| format!("word{n}")).collect::<Vec<_>>().join(" ");
        case.send(&format!("{long} {text} at last"));
        case.replied(&format!("{text} at last"));
    }
    assert_eq!(chat(&case.device), first);
    case.device.end(false);
}

/// As Grok's installer leaves it: `grok` is a link to a file named for the machine, which is its process's name. In a
/// folder not trusted yet it asks first: there is no chat until that is answered in the terminal.
#[test] #[ignore = "real Grok: test/chat-torture.py"]
fn an_installed_grok_is_found_past_its_first_question() {
    let account = Account::new("grok");
    let installed = account.root.join("grok-install");
    std::fs::create_dir_all(installed.join("bin")).unwrap();
    std::fs::create_dir_all(installed.join("downloads")).unwrap();
    let binary = tool().canonicalize().unwrap();
    let system = if cfg!(target_os = "macos") { "macos" } else { "linux" };
    let file = if unified() { format!("agent-host-2.0.31-{system}-aarch64") } else { format!("grok-{system}-aarch64") };
    // A clone where the disk has them: the program is hundreds of megabytes.
    assert!(Command::new("/bin/cp").arg(if cfg!(target_os = "macos") { "-c" } else { "--reflink=auto" }).arg(&binary).arg(installed.join("downloads").join(&file)).status().unwrap().success());
    std::os::unix::fs::symlink(PathBuf::from("../downloads").join(file), installed.join("bin/grok")).unwrap();
    relaunch(&account, "--untrusted", &installed.join("bin/grok"));
    let until = Instant::now() + Duration::from_secs(30);
    while !account.terminal.screen().contains("Do you trust the contents of this directory?") {
        assert!(Instant::now() < until, "{}", account.terminal.screen());
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut device = Device::start(&account.root);
    assert!(!device.open(Duration::from_secs(4)), "a chat before the question was answered");
    account.terminal.run(&["send-keys".as_ref(), "-t".as_ref(), "torture".as_ref(), "y".as_ref()]);
    let mut case = Case { account, device };
    case.until("the chat", |device, _| device.chat.is_some());
    case.follow();
    case.until("its prompt", |device, _| device.value.as_ref().is_some_and(|v| v.key == "grok" && v.model.is_some()));
    case.send("hello");
    case.replied("Grok fixture reply: hello");
    case.device.end(false);
}
