//! Lines as Grok Build 1.0.122 wrote them, without the facts chat does not read.
use super::*;

const SESSION: &str = "01a2d098-0e7a-7173-b99a-69b7848a053c";

/// One line: its seconds past the hour, its update, and the model call it is from.
fn line(seconds: i64, update: &str, stream: i64) -> String {
    let at = 1_798_795_900 + seconds;
    format!("{{\"timestamp\":{at},\"timestamp_us\":{at}500000,\"method\":\"session/update\",\"params\":{{\"sessionId\":\"{SESSION}\",\"update\":{update},\"_meta\":{{\"streamStartMs\":{stream}}}}}}}\n")
}
fn user(seconds: i64, index: i64, text: &str) -> String {
    line(seconds, &format!(r#"{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"{text}"}},"_meta":{{"modelId":"fixture-one","promptIndex":{index}}}}}"#), 0)
}
fn woken(seconds: i64, index: i64) -> String {
    line(seconds, &format!(r#"{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"<system-reminder>…"}},"_meta":{{"modelId":"fixture-one","promptIndex":{index},"hideFromScrollback":true,"syntheticPrompt":true}}}}"#), 0)
}
fn says(seconds: i64, stream: i64, text: &str) -> String {
    line(seconds, &format!(r#"{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{text}"}}}}"#), stream)
}
fn ends(seconds: i64, reason: &str) -> String {
    line(seconds, &format!(r#"{{"sessionUpdate":"turn_completed","prompt_id":"p","stop_reason":"{reason}","agent_result":"API error (status 400)","elapsed_ms":9}}"#), 0)
}

fn parse(lines: &[String], turn: Option<&str>, from: u64) -> Parsed {
    let mut offset = from;
    let placed: Vec<_> = lines.iter().map(|line| {
        let at = offset;
        offset += line.len() as u64;
        (at, line.as_bytes())
    }).collect();
    read(placed.into_iter(), turn.map(str::to_owned), &AtomicBool::new(false)).unwrap()
}
/// The records in short: kind, title, text.
fn rows(parsed: &Parsed) -> Vec<String> {
    parsed.items.iter().map(|(_, item)| {
        let record = &item.record;
        match record.kind {
            Kind::TURN_STARTED => "[".into(),
            Kind::TURN_ENDED => "]".into(),
            Kind::USER => format!("> {}", record.text),
            Kind::ASSISTANT => record.text.clone(),
            Kind::REASONING => format!("({})", record.text),
            Kind::NOTICE => format!("! {}{}", if record.title.is_empty() { String::new() } else { format!("{}: ", record.title) }, record.text),
            _ => format!("{} {} -> {:?} {:?}", record.title, record.tool.as_ref().map_or("", |tool| tool.summary.as_str()), item.output, record.exit_code),
        }
    }).collect()
}

#[test]
fn a_reply_in_pieces_is_one_text() {
    let thought = line(1, r#"{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Looking."}}"#, 7);
    let parsed = parse(&[user(0, 0, "hello"), thought, says(1, 7, "tick 1 "), says(2, 7, "tick 2"), ends(3, "end_turn")], None, 0);
    assert_eq!(rows(&parsed), ["[", "> hello", "(Looking.)", "tick 1 tick 2", "]"]);
    assert_eq!((parsed.value.busy, parsed.value.title.as_deref(), parsed.value.model.as_deref()), (false, Some("hello"), Some("fixture-one")));
    assert_eq!(parsed.visible, 3);
    assert!(parsed.items.iter().all(|(_, item)| item.record.turn.as_deref() == Some("t0")));
    assert_eq!(parsed.items[1].1.record.time_ms, Some(1_798_795_900_500));
    let two = parse(&[user(0, 0, "hello"), says(1, 7, "First."), says(2, 8, "Second.")], None, 0);
    assert_eq!(rows(&two), ["[", "> hello", "First.", "Second."], "two model calls");
    assert!(two.value.busy);
}

#[test]
fn a_tool_keeps_its_call_and_takes_its_result() {
    let call = line(1, r#"{"sessionUpdate":"tool_call","toolCallId":"c1","title":"run_terminal_command","rawInput":{"command":"make test","description":"Run the tests"}}"#, 1);
    let retold = line(1, r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","kind":"execute","title":"Execute `make test`","content":[{"type":"content","content":{"type":"text","text":"Run the tests"}}]}"#, 1);
    let result = line(2, r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"1 failed\n"}}],"rawOutput":{"type":"Bash","exit_code":2}}"#, 1);
    let parsed = parse(&[user(0, 0, "test"), call.clone(), retold.clone()], None, 0);
    assert!(!parsed.items[2].1.record.completed, "asking first, or running");
    let parsed = parse(&[user(0, 0, "test"), call.clone(), retold, result], None, 0);
    let item = &parsed.items[2].1;
    assert_eq!((item.record.id.as_str(), item.output.as_str(), item.record.exit_code, item.record.completed), ("tool-c1", "1 failed", Some(2), true));
    let refused = line(2, r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"failed","content":[{"type":"content","content":{"type":"text","text":"User rejected the execution"}}],"_meta":{"toolNotRun":"rejected"}}"#, 1);
    let parsed = parse(&[user(0, 0, "test"), call, refused, ends(3, "cancelled")], None, 0);
    let item = &parsed.items[2].1;
    assert_eq!((item.record.exit_code, item.record.tool.as_ref().unwrap().failed), (Some(1), true));
    assert_eq!(rows(&parsed).last().unwrap(), "]", "a turn stopped says nothing more");
}

#[test]
fn an_edit_shows_as_a_patch_and_a_first_text_as_a_new_file() {
    let edit = |old: &str| line(1, &format!(r#"{{"sessionUpdate":"tool_call","toolCallId":"c1","title":"search_replace","rawInput":{{"file_path":"/work/notes.txt","old_string":"{old}","new_string":"new"}}}}"#), 1);
    let item = |old: &str| parse(&[user(0, 0, "edit"), edit(old)], None, 0).items[2].1.clone();
    for (old, change) in [("old", messages::api::ChatChange::UPDATE), ("", messages::api::ChatChange::ADD)] {
        let item = item(old);
        assert_eq!((item.record.documents.len(), item.diffs.len()), (1, 1), "{old}");
        assert_eq!(item.record.documents[0].path, b"/work/notes.txt");
        assert!(item.diffs[0].contains("+new"), "{}", item.diffs[0]);
        if old.is_empty() {
            assert!(!item.diffs[0].contains("-"), "{}", item.diffs[0]);
        }
        let _ = change;
    }
}

#[test]
fn a_checklist_is_the_plan_grok_makes_of_it() {
    let call = line(1, r#"{"sessionUpdate":"tool_call","toolCallId":"c1","title":"todo_write","rawInput":{"merge":true,"todos":[{"id":"2","status":"completed"}]}}"#, 1);
    let plan = line(1, r#"{"sessionUpdate":"plan","entries":[{"content":"Read the notes","priority":"medium","status":"completed"},{"content":"Write the summary","priority":"medium","status":"completed"}]}"#, 1);
    let parsed = parse(&[user(0, 0, "steps"), call, plan], None, 0);
    let tool = parsed.items[2].1.record.tool.as_ref().unwrap();
    assert_eq!((tool.title.as_str(), tool.input.as_str()), ("Tasks", "[completed] Read the notes\n[completed] Write the summary"));
}

/// `/rewind` only appends: what it took back must not show, nor count as the newest message.
#[test]
fn a_rewind_takes_back_its_message_and_all_after_it() {
    let marker = |target: i64| line(9, &format!(r#"{{"sessionUpdate":"rewind_marker","target_prompt_index":{target},"created_at":"2027-01-01T09:32:51Z"}}"#), 0);
    let before = [user(0, 0, "one"), says(1, 1, "First."), ends(2, "end_turn"), user(3, 1, "two"), says(4, 2, "Second."), ends(5, "end_turn")];
    let with = |more: &[String]| [&before[..], more].concat();
    let parsed = parse(&with(&[marker(1), user(10, 1, "three")]), None, 0);
    assert_eq!(rows(&parsed), ["[", "> one", "First.", "]", "[", "> three"]);
    assert_eq!(prompt(with(&[marker(1)]).concat().as_bytes()).as_deref(), Some("one"));
    assert_eq!(rows(&parse(&with(&[marker(0)]), None, 0)), [""; 0]);
    // A page that starts after the message it was rewound to keeps nothing of what was taken back.
    assert_eq!(rows(&parse(&[&before[3..], &[marker(0), user(10, 0, "again")]].concat(), None, 900)), ["[", "> again"]);
    assert_eq!(rows(&parse(&[before[4].clone(), marker(1)], Some("t700"), 900)), [""; 0]);
}

/// A page cut inside a turn keeps its records in that turn, and a message of Grok's own opens one too.
#[test]
fn a_page_goes_on_with_the_turn_it_starts_in() {
    let parsed = parse(&[says(1, 1, "Still here."), ends(2, "end_turn")], Some("t40"), 900);
    assert!(parsed.items.iter().all(|(_, item)| item.record.turn.as_deref() == Some("t40")));
    assert_eq!(parsed.value.title, None);
    assert!(opens(user(0, 3, "x").as_bytes()) && opens(woken(0, 3).as_bytes()) && !opens(says(0, 1, "x").as_bytes()) && !opens(b"garbage"));
}

#[test]
fn work_left_running_is_listed_and_reports_as_a_turn_of_its_own() {
    let started = line(2, r#"{"sessionUpdate":"task_backgrounded","tool_call_id":"c1","task_id":"c1","command":"make serve","cwd":"/work","description":"Serve the site"}"#, 0);
    let agent = line(2, r#"{"sessionUpdate":"subagent_spawned","subagent_id":"a1","parent_session_id":"s","child_session_id":"a1","subagent_type":"explore","description":"Look around"}"#, 0);
    let turn = [user(0, 0, "serve"), started.clone(), agent, ends(3, "end_turn")];
    let parsed = parse(&turn, None, 0);
    assert_eq!(parsed.value.shells.iter().map(|task| (task.id.as_str(), task.name.as_deref(), task.command.as_deref(), task.started_ms)).collect::<Vec<_>>(),
        [("c1", Some("Serve the site"), Some("make serve"), Some(1_798_795_902_500))]);
    assert_eq!(parsed.value.subagents.iter().map(|agent| agent.kind.as_str()).collect::<Vec<_>>(), ["explore"]);
    let task = line(9, r#"{"sessionUpdate":"task_completed","task_snapshot":{"task_id":"c1","command":"make serve","description":"Serve the site","exit_code":2},"will_wake":true}"#, 0);
    let done = line(9, r#"{"sessionUpdate":"subagent_finished","subagent_id":"a1","child_session_id":"a1","status":"completed","tool_calls":0,"turns":1,"duration_ms":9}"#, 0);
    let parsed = parse(&[&turn[..], &[task, done, woken(9, 1), says(10, 5, "Both are done."), ends(11, "end_turn")]].concat(), None, 0);
    assert_eq!(rows(&parsed)[3..], ["[", "! Background command \"Serve the site\" failed with exit code 2", "! Agent \"explore\" finished", "Both are done.", "]"]);
    assert!(parsed.value.shells.is_empty() && parsed.value.subagents.is_empty());
    // The whole list wins over single events, unless it was cut.
    let list = |cut: &str| line(4, &format!(r#"{{"sessionUpdate":"background_tasks","tasks":[{{"task_id":"c2","command":"sleep 9","status":"running","started_at":"2027-01-01T09:32:44.255136+00:00"}},{{"task_id":"c1","command":"make serve","status":"completed"}}]{cut}}}"#), 0);
    let ids = |lines: &[String]| parse(lines, None, 0).value.shells.into_iter().map(|task| task.id).collect::<Vec<_>>();
    assert_eq!(ids(&[user(0, 0, "x"), started.clone(), list("")]), ["c2"]);
    assert_eq!(ids(&[user(0, 0, "x"), started, list(r#","truncated":true"#)]), ["c1"]);
}

#[test]
fn errors_and_compactions_are_notices() {
    let parsed = parse(&[user(0, 0, "x"), ends(1, "error"), user(2, 1, "y"), ends(3, "max_turns")], None, 0);
    assert_eq!(rows(&parsed), ["[", "> x", "! Error: API error (status 400)", "]", "[", "> y", "! Grok stopped: max turns", "]"]);
    let started = line(4, r#"{"sessionUpdate":"auto_compact_started","tokens_used":9,"context_window":10,"percentage":90,"reason":"full"}"#, 0);
    let completed = line(5, r#"{"sessionUpdate":"auto_compact_completed","tokens_after":2,"summary_preview":null}"#, 0);
    assert!(parse(&[user(0, 0, "x"), started.clone()], None, 0).value.compacting);
    let parsed = parse(&[user(0, 0, "x"), started, completed], None, 0);
    assert_eq!((parsed.value.compacting, rows(&parsed).pop().unwrap()), (false, "! Conversation compacted".into()));
}

/// The file is another program's: whatever a line holds is read or passed over, never a crash (a release helper aborts).
#[test]
fn strange_lines_are_passed_over() {
    let strange = ["", "{", "[]", "null", r#"{"params":{}}"#, r#"{"params":{"update":{"sessionUpdate":7}}}"#,
        r#"{"params":{"update":{"sessionUpdate":"user_message_chunk"}}}"#, r#"{"params":{"update":{"sessionUpdate":"rewind_marker"}}}"#,
        r#"{"params":{"update":{"sessionUpdate":"tool_call"}}}"#, r#"{"params":{"update":{"sessionUpdate":"tool_call","toolCallId":"c","rawInput":3}}}"#,
        r#"{"params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"gone","status":"completed"}}}"#,
        r#"{"timestamp":9223372036854775807,"params":{"update":{"sessionUpdate":"task_completed"}}}"#, r#"{"params":{"update":{"sessionUpdate":"plan","entries":4}}}"#,
        r#"{"params":{"update":{"sessionUpdate":"background_tasks","tasks":[1,{}]}}}"#, r#"{"params":{"update":{"sessionUpdate":"something_new"}}}"#]
        .map(|line| format!("{line}\n"));
    parse(&strange, None, 0);
    let _ = prompt(strange.concat().as_bytes());
    assert_eq!(prompt(&[0xff, b'\n', 0xc3]), None);
}

/// A message Grok took into the running turn is logged wrapped in words for the model.
#[test]
fn a_message_taken_into_a_turn_stays_in_it() {
    let taken = line(1, r#"{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"The user sent a message while you were working:\n<user_query>\nalso check\n</user_query>\nAnswer.","_meta":{"displayText":"also check"}},"_meta":{"modelId":"fixture-one","interjection":true}}"#, 0);
    let lines = [user(0, 0, "hello"), says(1, 7, "First."), taken, says(2, 8, "Second."), ends(3, "end_turn")];
    let parsed = parse(&lines, None, 0);
    assert_eq!(rows(&parsed), ["[", "> hello", "First.", "> also check", "Second.", "]"]);
    assert!(parsed.items.iter().all(|(_, item)| item.record.turn.as_deref() == Some("t0")));
    assert!(opens(lines[0].as_bytes()) && !opens(lines[2].as_bytes()), "a page that begins there looks further back");
    assert_eq!(prompt(lines.concat().as_bytes()).as_deref(), Some("also check"));
}

fn goal(seconds: i64, objective: &str, status: &str, rest: &str) -> String {
    line(seconds, &format!(r#"{{"sessionUpdate":"goal_updated","goal_id":"g","objective":"{objective}","status":"{status}","phase":"executing","tokens_used":6750,"elapsed_ms":3260{rest}}}"#), 0)
}
fn host(seconds: i64, text: &str) -> String {
    line(seconds, &format!(r#"{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":"{text}"}},"_meta":{{"hostTurn":true}}}}"#), 0)
}

#[test]
fn a_goal_is_where_its_last_event_left_it() {
    let read = |status: &str, rest: &str| parse(&[goal(0, "Tidy the\\nnotes", "active", ""), goal(1, "Tidy the\\nnotes", status, rest)], None, 0).value.goal
        .map(|goal| (goal.objective, goal.status, goal.tokens, goal.seconds, goal.budget));
    let goal_of = |status: &str, budget| Some(("Tidy the notes".to_owned(), status.to_owned(), Some(6750), Some(3), budget));
    assert_eq!(read("active", r#","token_budget":9000"#), goal_of("active", Some(9000)));
    for paused in ["user_paused", "back_off_paused", "no_progress_paused", "infra_paused"] {
        assert_eq!(read(paused, ""), goal_of("paused", None));
    }
    assert_eq!((read("budget_limited", ""), read("complete", "")), (goal_of("budgetLimited", None), goal_of("complete", None)));
    let cleared = parse(&[goal(0, "Tidy", "active", ""), goal(1, "", "cleared", "")], None, 0);
    assert!(cleared.goal.is_some() && cleared.value.goal.is_none());
    assert!(parse(&[user(0, 0, "hello")], None, 0).goal.is_none(), "a page without one says nothing of it");
}

/// The turn of a goal's round begins with Grok's words to itself, and its commands have no place in the count of messages.
#[test]
fn a_goals_turns_name_the_goal_and_its_commands_are_taken_back_with_the_message_before() {
    let round = user(2, 1, r"<system-reminder>\nA goal has been set: Tidy the notes\n\nYou are working on it.\n</system-reminder>");
    let other = user(4, 2, r"<system-reminder>\nKeep going.\n</system-reminder>");
    let lines = [user(0, 0, "hello"), ends(1, "end_turn"), round, ends(3, "end_turn"), other, ends(5, "end_turn"), host(6, "/goal clear"), says(6, 0, "Goal cleared."), ends(6, "end_turn")];
    assert_eq!(rows(&parse(&lines, None, 0)), ["[", "> hello", "]", "[", "! Working on the goal: Tidy the notes", "]", "[", "]", "[", "> /goal clear", "Goal cleared.", "]"]);
    assert_eq!(prompt(lines[..6].concat().as_bytes()).as_deref(), Some("/goal Tidy the notes"));
    let rewound = |target: i64| {
        let mut lines = lines.to_vec();
        lines.push(line(7, &format!(r#"{{"sessionUpdate":"rewind_marker","target_prompt_index":{target}}}"#), 0));
        (rows(&parse(&lines, None, 0)).len(), prompt(lines.concat().as_bytes()))
    };
    assert_eq!(rewound(3), (12, Some("/goal clear".into())), "nothing so new");
    assert_eq!(rewound(2), (6, Some("/goal Tidy the notes".into())));
    assert_eq!(rewound(1), (3, Some("hello".into())));
}

#[test]
fn a_plan_under_review_is_shown_as_its_file_stands() {
    let call = |id: &str, name: &str, input: &str| line(1, &format!(r#"{{"sessionUpdate":"tool_call","toolCallId":"{id}","title":"{name}","rawInput":{input}}}"#), 0);
    let file = format!("/Users/sam/.grok/sessions/%2Fwork/{SESSION}/plan.md");
    let write = |path: &str| call("1", "search_replace", &format!(r##"{{"file_path":"{path}","old_string":"","new_string":"# Plan\n1. Read\n1. Read"}}"##));
    let edit = |all: bool| call("2", "search_replace", &format!(r#"{{"file_path":"{file}","old_string":"Read","new_string":"Write","replace_all":{all}}}"#));
    let plan = |lines: &[String]| {
        let parsed = parse(&[lines, &[call("3", "exit_plan_mode", "{}")]].concat(), Some("t0"), 9);
        parsed.items.iter().find(|(_, item)| item.record.kind == Kind::ASSISTANT).map(|(_, item)| item.record.text.clone())
    };
    assert_eq!(plan(&[write(&file), edit(false)]).as_deref(), Some("# Plan\n1. Write\n1. Read"));
    assert_eq!(plan(&[write(&file), edit(true)]).as_deref(), Some("# Plan\n1. Write\n1. Write"));
    assert_eq!(plan(&[write("/work/plan.md")]), None, "a file of the project's");
    assert_eq!(plan(&[edit(true)]), None, "the page begins after it was written");
}

#[test]
fn a_subagent_has_its_task_and_the_last_count_of_its_tokens() {
    let spawned = line(4, r#"{"sessionUpdate":"subagent_spawned","subagent_id":"a1","subagent_type":"explore","description":"Look  around"}"#, 0);
    let parsed = parse(&[user(0, 0, "hello"), spawned], None, 0);
    assert_eq!(parsed.value.subagents, [Agent { id: "a1".into(), kind: "explore".into(), name: Some("Look around".into()), tokens: None, started_ms: Some(1_798_795_904_500) }]);
    let counted = |tokens: &str| says(1, 1, "x").replace("\"streamStartMs\":1", &format!("\"totalTokens\":{tokens}"));
    let lines = [counted("180"), counted("1337"), counted("0"), user(2, 1, "more")].concat();
    assert_eq!((tokens(lines.as_bytes()), tokens(user(0, 0, "hello").as_bytes())), (Some(1337), None));
    assert_eq!(parse(&[counted("1337")], None, 0).value.usage.and_then(|usage| usage.last), Some(1337));
}
