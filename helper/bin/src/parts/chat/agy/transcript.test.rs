use super::*;

fn user(index: u64, text: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-04T01:18:18Z","content":"<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-04T02:18:18+01:00.\n</ADDITIONAL_METADATA>"}}"#
    )
}
fn reply(index: u64, text: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T01:18:19Z","model":"gemini-3.1-pro-low","input_tokens":10,"cache_read_tokens":0,"output_tokens":5,"content":"{text}"}}"#
    )
}
fn call(index: u64, commands: &[&str]) -> String {
    let calls = commands
        .iter()
        .map(|c| format!(r#"{{"name":"run_command","args":{{"CommandLine":"{c}","WaitMsBeforeAsync":5000,"toolSummary":"Fixture command"}}}}"#))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"step_index":{index},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T01:18:48Z","model":"gemini-3.1-pro-low","tool_calls":[{calls}]}}"#
    )
}
fn ran(index: u64, output: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T01:18:48Z","content":"Created At: 2026-12-04T02:18:48+01:00\nCompleted At: 2026-12-04T02:19:05+01:00\nCreated At: 2026-12-04T02:18:48+01:00\nCompleted At: 2026-12-04T02:19:05+01:00\nCommand exited with code 0.\n\nCommand output:\n{output}\r\n"}}"#
    )
}
fn feed(lines: &[String]) -> Parsed {
    read(
        lines
            .iter()
            .enumerate()
            .map(|(i, line)| (i as u64, line.as_bytes())),
        Place::default(),
        &AtomicBool::new(false),
    )
    .unwrap()
}

#[test]
fn user_turn_and_reply() {
    let page = feed(&[user(0, "hello from dispatch"), reply(1, "Fixture reply")]);
    let kinds = page
        .items
        .iter()
        .map(|(_, item)| item.record.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            RecordKind::TURN_STARTED,
            RecordKind::USER,
            RecordKind::ASSISTANT,
            RecordKind::TURN_ENDED
        ]
    );
    assert_eq!(page.items[1].1.record.text, "hello from dispatch");
    assert_eq!(page.items[1].1.record.time_ms, Some(1_796_347_098_000));
    assert_eq!(page.value.title.as_deref(), Some("hello from dispatch"));
    assert_eq!(page.value.model.as_deref(), Some("gemini-3.1-pro-low"));
    assert!(!page.value.busy);
}

#[test]
fn parallel_calls_take_results_in_order() {
    let page = feed(&[
        user(0, "parallel"),
        call(1, &["echo one", "echo two"]),
        ran(2, "one"),
        ran(3, "two"),
    ]);
    assert!(page.value.busy);
    let tools = page
        .items
        .iter()
        .filter(|(_, item)| item.record.kind == RecordKind::TOOL)
        .map(|(_, item)| {
            assert!(item.record.completed);
            assert_eq!(item.record.exit_code, Some(0));
            (
                item.record
                    .tool
                    .as_ref()
                    .unwrap()
                    .shell
                    .as_ref()
                    .unwrap()
                    .command
                    .as_str(),
                item.output.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(tools, [("echo one", "one"), ("echo two", "two")]);
}

#[test]
fn rewind_drops_the_old_suffix() {
    let page = feed(&[
        user(0, "first"),
        reply(1, "keep"),
        user(2, "second"),
        call(3, &["echo old"]),
        ran(4, "old"),
        user(2, "instead"),
        reply(3, "new"),
    ]);
    assert_eq!(
        page.items
            .iter()
            .map(|(_, item)| item.record.text.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>(),
        ["first", "keep", "instead", "new"]
    );
}

#[test]
fn failed_calls_and_inline_thoughts() {
    let page=feed(&[user(0,"tool"),call(1,&["echo one"]),r#"{"step_index":2,"type":"GENERIC","status":"INVALID","error":"Denied"}"#.into(),r#"{"step_index":3,"type":"PLANNER_RESPONSE","thinking":"thinking","content":"done","status":"DONE"}"#.into()]);
    assert_eq!(page.items[2].1.output, "Denied");
    assert!(page.items[2].1.record.tool.as_ref().unwrap().failed);
    assert!(page.items[3].1.record.inline_reasoning);
    assert_eq!(page.items[4].1.record.text, "done");
}

fn backgrounded(index: u64, id: &str, command: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"MODEL","type":"GENERIC","status":"RUNNING","created_at":"2026-12-04T01:18:48Z","content":"Created At: 2026-12-04T02:18:48+01:00\nTool is running as a background task with task id: {id}\nTask Description: {command}\nTask logs are available at: file:///Users/fixture/.gemini/antigravity-cli/brain/c/.system_generated/tasks/task-2.log"}}"#
    )
}
fn finished(index: u64, id: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-04T01:18:56Z","content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-04T01:18:56Z sender={id} priority=MESSAGE_PRIORITY_HIGH content=Task id \"{id}\" finished with result:\nDuration: 8s\nCommand exited with code 0.\n</SYSTEM_MESSAGE>"}}"#
    )
}

/// A command past its WaitMsBeforeAsync is a background task until a system message says it finished (agy 1.6.1).
#[test]
fn background_tasks_run_from_their_start_to_their_finish() {
    let start = [user(0, "sleepy tool please"), call(1, &["sleep 8"]), backgrounded(2, "c/task-2", "sleep 8"), reply(3, "Started.")];
    let running = feed(&start);
    assert_eq!(running.value.shells, vec![Task { id: "c/task-2".into(), name: None, command: Some("sleep 8".into()),
                                                started_ms: Some(1_796_347_128_000) }]);
    assert!(running.items.iter().any(|(_, item)| item.record.kind == RecordKind::TOOL && item.record.completed),
            "the call still takes its result");
    let mut done = start.to_vec();
    done.extend([finished(4, "c/task-2"), reply(5, "It finished.")]);
    assert!(feed(&done).value.shells.is_empty());
    // Another task's end leaves this one running.
    let mut other = start.to_vec();
    other.push(finished(4, "c/task-9"));
    assert_eq!(feed(&other).value.shells.len(), 1);
}

/// agy 1.6.1's report of a task stopped before it ended: the agent's `manage_task` kill returns it at once, and a
/// system message follows with the next turn's steps (the only report of one killed in /tasks).
fn killed(index: u64, id: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T01:19:10Z","content":"Created At: 2026-12-04T02:19:10+01:00\nCompleted At: 2026-12-04T02:19:10+01:00\nTask \"{id}\" cancelled."}}"#
    )
}
fn canceled(index: u64, id: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-04T01:19:30Z","content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-04T01:19:10Z sender={id} priority=MESSAGE_PRIORITY_LOW content=Task id \"{id}\" was canceled with result:\nTool execution was canceled\nLog: file:///Users/fixture/task.log\n</SYSTEM_MESSAGE>"}}"#
    )
}

/// A task stopped before it ended leaves the list too, however it was stopped: the helper waited for "finished" alone,
/// so every task the agent killed (a dev server it restarted) stayed a running shell in Chat for good.
#[test]
fn a_task_stopped_by_the_agent_or_in_the_tasks_panel_no_longer_runs() {
    let start = [
        user(0, "start two"), call(1, &["sleep 300"]), backgrounded(2, "c/task-2", "sleep 300"), reply(3, "Started."),
        user(4, "another"), call(5, &["sleep 301"]), backgrounded(6, "c/task-6", "sleep 301"), reply(7, "Started."),
    ];
    let running = feed(&start);
    assert_eq!(running.value.shells.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(), ["c/task-2", "c/task-6"]);
    // When each started, as agy's panel shows it (its local time): what tells them apart on screen.
    assert_eq!(running.clocks, [("c/task-2".to_owned(), "02:18:48".to_owned()), ("c/task-6".to_owned(), "02:18:48".to_owned())]);
    // The agent's own kill says so in its result, at once.
    let kill = r#"{"step_index":9,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T01:19:10Z","model":"gemini-3.1-pro-low","tool_calls":[{"name":"manage_task","args":{"Action":"kill","TaskId":"c/task-6"}}]}"#;
    let mut agent = start.to_vec();
    agent.extend([user(8, "stop the last"), kill.to_owned(), killed(10, "c/task-6"), reply(11, "Stopped.")]);
    let page = feed(&agent);
    assert_eq!(page.value.shells.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(), ["c/task-2"]);
    assert_eq!(page.clocks.len(), 1);
    // One killed in /tasks is reported with the next turn's steps.
    let mut panel = start.to_vec();
    panel.extend([user(8, "hello"), canceled(9, "c/task-2"), reply(10, "Hi.")]);
    assert_eq!(feed(&panel).value.shells.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(), ["c/task-6"]);
    // Another task's cancellation stops neither.
    let mut other = start.to_vec();
    other.extend([user(8, "stop"), kill.replace("c/task-6", "c/task-9"), killed(10, "c/task-9"), reply(11, "Stopped.")]);
    assert_eq!(feed(&other).value.shells.len(), 2);
}


/// Fictional conversation ids.
const RESEARCHER: &str = "11111111-2222-4333-8444-555555555555";
const WORKER: &str = "66666666-7777-4888-8999-aaaaaaaaaaaa";

fn invoke(index: u64, agents: &[(&str, &str)]) -> String {
    let calls = agents
        .iter()
        .map(|(kind, role)| format!(r#"{{"name":"invoke_subagent","args":{{"Prompt":"Look around and report","Role":"{role}","TypeName":"{kind}"}}}}"#))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"step_index":{index},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-20T04:23:20Z","model":"gemini-3.1-pro-low","tool_calls":[{calls}]}}"#
    )
}
/// agy 1.6.1's result of a launch, as the probe showed it (fictional paths).
fn created(index: u64, id: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-20T04:23:20Z","content":"Created At: 2026-12-20T05:23:20+01:00\nCompleted At: 2026-12-20T05:23:20+01:00\nCreated the following subagent:\n{{\n  \"conversationId\": \"{id}\",\n  \"logAbsoluteUri\": \"file:///Users/fixture/.gemini/antigravity-cli/brain/{id}/.system_generated/logs/transcript.jsonl\",\n  \"workspaceUris\": [\n    \"file:///Users/fixture/work\"\n  ]\n}}\nThe subagent will send you a message when it has completed its task or requires guidance. There is no need to poll for its response."}}"#
    )
}
fn system(index: u64, message: &str) -> String {
    format!(
        r#"{{"step_index":{index},"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-20T04:24:20Z","content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user. It is provided by the system as important information to pay attention to.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-20T04:24:20Z sender=system priority=MESSAGE_PRIORITY_HIGH content={message}\n</SYSTEM_MESSAGE>"}}"#
    )
}

/// A subagent runs from its launch's result until a system message says it went idle or was canceled (agy 1.6.1).
#[test]
fn subagents_run_from_their_launch_until_idle_or_canceled() {
    let start = [user(0, "spawn two"), invoke(1, &[("research", "Fixture Researcher"), ("self", "Fixture Worker")]),
                 created(2, RESEARCHER), created(3, WORKER), reply(4, "The tool finished.")];
    let running = feed(&start);
    let shown: Vec<_> = running.agents.iter().map(|agent| (agent.agent.as_deref(), agent.kind.as_str(), agent.started_ms)).collect();
    assert_eq!(shown, [(Some(RESEARCHER), "research", Some(1_797_740_600_000)), (Some(WORKER), "self", Some(1_797_740_600_000))]);
    assert!(running.items.iter().filter(|(_, item)| item.record.title == "invoke_subagent").all(|(_, item)| item.record.completed));
    // Idle (done or asking for guidance), then canceled in /agents: each ends only the one it names.
    let mut idle = start.to_vec();
    idle.extend([system(5, &format!("Subagent {RESEARCHER} has gone idle. This was the subagent's most recent response: Done.")),
                 reply(6, "Noted.")]);
    assert_eq!(feed(&idle).agents.iter().map(|agent| agent.kind.as_str()).collect::<Vec<_>>(), ["self"]);
    idle.push(system(7, &format!(r#"Subagent \"{WORKER}\" has been explicitly canceled by the user and will be idle until you send a message to it directly."#)));
    assert!(feed(&idle).agents.is_empty());
    // A failed launch starts none; a launch without a type is an "agent".
    let failed = [user(0, "spawn"), invoke(1, &[("general", "Fixture Researcher")]),
                  r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"ERROR","error":"subagent \"general\" not found or not allowed to be invoked","created_at":"2026-12-20T04:19:41Z","content":"Encountered error in step execution: subagent \"general\" not found or not allowed to be invoked"}"#.to_owned()];
    assert!(feed(&failed).agents.is_empty());
    let untyped = [user(0, "spawn"), invoke(1, &[("", "Fixture Researcher")]), created(2, RESEARCHER)];
    assert_eq!(feed(&untyped).agents[0].kind, "agent");
    // Another message naming a subagent ends nothing.
    let mut other = start.to_vec();
    other.push(system(5, &format!("Subagent {RESEARCHER} reported progress.")));
    assert_eq!(feed(&other).agents.len(), 2);
}

/// An edit's record names its document and carries its diff; a tool agy names in its own words gets a row's title.
#[test]
fn file_tools_carry_their_documents_and_diffs() {
    let edit = r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T01:18:48Z","model":"gemini-3.1-pro-low","tool_calls":[{"name":"read_file","args":{"Path":"/work/fixture.txt"}},{"name":"edit_file","args":{"Path":"/work/fixture.txt","Replacement":"probe","Target":"fixture"}}]}"#;
    let page = feed(&[user(0, "edit it"), edit.into(), ran(2, "Showing lines 1-1 of 1"), ran(3, "Made 1 replacement")]);
    let tools = page
        .items
        .iter()
        .filter(|(_, item)| item.record.kind == RecordKind::TOOL)
        .map(|(_, item)| item)
        .collect::<Vec<_>>();
    assert_eq!(tools.len(), 2);
    let read = tools[0];
    assert_eq!(read.record.title, "read_file");
    assert_eq!(read.record.tool.as_ref().map(|tool| (tool.title.as_str(), tool.summary.as_str())), Some(("Read", "fixture.txt")));
    assert!(read.record.documents.is_empty() && read.diffs.is_empty());
    let patch = tools[1];
    assert_eq!(patch.record.tool.as_ref().map(|tool| (tool.kind.as_str(), tool.summary.as_str())), Some(("patch", "fixture.txt")));
    assert_eq!(patch.record.documents.len(), 1);
    assert_eq!(patch.record.documents[0].path, b"/work/fixture.txt");
    assert_eq!(patch.diffs, ["@@ Replacement @@\n-fixture\n+probe"]);
    assert!(read.record.completed && patch.record.completed);
}

/// The fallback name is the conversation's first message: a page that starts later in the file has none to give, rather
/// than the first message it happens to hold.
#[test]
fn only_a_page_from_the_files_start_names_the_conversation() {
    let lines = [user(4, "a later question"), reply(5, "Later")];
    let page = |offset: u64| read(lines.iter().map(|line| (offset, line.as_bytes())), Place::default(), &AtomicBool::new(false)).unwrap().value.title;
    assert_eq!((page(0).as_deref(), page(9_000)), (Some("a later question"), None));
}

/// The page's records as (turn, kind, text), without the calls' arguments.
fn turns(page: &Parsed) -> Vec<(Option<&str>, RecordKind, &str)> {
    page.items.iter().map(|(_, item)| {
        let record = &item.record;
        (record.turn.as_deref(), record.kind, if record.kind == RecordKind::TOOL { "" } else { record.text.as_str() })
    }).collect()
}
fn thought(index: u64, text: &str) -> String {
    format!(r#"{{"step_index":{index},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T01:18:57Z","thinking":"{text}","tool_calls":[{{"name":"run_command","args":{{"CommandLine":"ls"}}}}]}}"#)
}

/// What agy does by itself once a background task ends is a turn of its own, opened by the task's report: added to the
/// turn that was over, its thoughts opened that turn's folded ones again minutes after it ended.
#[test]
fn work_after_a_reply_is_a_turn_of_its_own() {
    use RecordKind as K;
    let lines = [user(0, "build it"), call(1, &["make"]), backgrounded(2, "c/task-2", "make  all"), reply(3, "Started."),
                 finished(4, "c/task-2"), thought(5, "It is done"), ran(6, "out"), reply(7, "Built.")];
    let page = feed(&lines);
    assert_eq!(turns(&page), [
        (Some("s0"), K::TURN_STARTED, ""), (Some("s0"), K::USER, "build it"), (Some("s0"), K::TOOL, ""),
        (Some("s0"), K::ASSISTANT, "Started."), (Some("s0"), K::TURN_ENDED, ""),
        (Some("s5"), K::TURN_STARTED, ""), (Some("s5"), K::NOTICE, "Background command \"make all\" completed (exit code 0)"),
        (Some("s5"), K::REASONING, "It is done"), (Some("s5"), K::TOOL, ""), (Some("s5"), K::ASSISTANT, "Built."),
        (Some("s5"), K::TURN_ENDED, ""),
    ]);
    assert!(!page.value.busy);
    // It began when the task reported, and its result waits for no reply yet.
    assert_eq!(page.items[5].1.record.time_ms, page.items[6].1.record.time_ms);
    assert!(feed(&lines[..6]).value.busy);
    assert_eq!(turns(&feed(&lines[..5])).len(), 5, "the report alone opens nothing");
    // A task that ends while a turn runs reports nothing, and one stopped with the next message stays in no turn.
    let during = feed(&[user(0, "build it"), call(1, &["make"]), backgrounded(2, "c/task-2", "make"), finished(3, "c/task-2"), reply(4, "Built.")]);
    assert!(during.items.iter().all(|(_, item)| item.record.turn.as_deref() == Some("s0") && item.record.kind != K::NOTICE));
    // A reply cut short by an error and tried again is one turn.
    let retried = feed(&[user(0, "hi"), r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"ERROR","error":"overloaded"}"#.into(), reply(2, "Hello.")]);
    assert!(retried.items.iter().all(|(_, item)| item.record.turn.as_deref() == Some("s0")));
}

/// A subagent that went idle wakes agy too.
#[test]
fn a_subagents_report_opens_a_turn() {
    let page = feed(&[user(0, "look"), invoke(1, &[("research", "Fixture Researcher")]), created(2, RESEARCHER), reply(3, "Launched."),
                      system(4, &format!("Subagent {RESEARCHER} has gone idle. This was the subagent's most recent response: Done.")), reply(5, "It found it.")]);
    let last = turns(&page).split_off(5);
    assert_eq!(last.iter().map(|row| (row.0, row.2)).collect::<Vec<_>>(),
               [(Some("s5"), ""), (Some("s5"), "Agent \"research\" finished"), (Some("s5"), "It found it."), (Some("s5"), "")]);
}

/// A message sent into a running turn (alt+m) joins it, so the turn ends once, and its thoughts fold; one sent after
/// anything that stopped the turn opens its own. The steps are agy 1.6.2's, as it wrote them for each.
#[test]
fn a_steered_message_joins_the_running_turn() {
    use RecordKind as K;
    let page = feed(&[user(0, "build it"), thought(1, "First"), backgrounded(2, "c/task-2", "make"), user(3, "and test it"), user(4, "quickly"),
                      thought(5, "Then"), ran(6, "out"), reply(7, "Both done.")]);
    assert_eq!(turns(&page).iter().filter(|(_, kind, _)| *kind != K::TOOL).copied().collect::<Vec<_>>(), [
        (Some("s0"), K::TURN_STARTED, ""), (Some("s0"), K::USER, "build it"), (Some("s0"), K::REASONING, "First"),
        (Some("s0"), K::USER, "and test it"), (Some("s0"), K::USER, "quickly"), (Some("s0"), K::REASONING, "Then"),
        (Some("s0"), K::ASSISTANT, "Both done."), (Some("s0"), K::TURN_ENDED, ""),
    ]);
    let canceled = |index: u64| format!(r#"{{"step_index":{index},"type":"GENERIC","status":"CANCELED","content":"Step was canceled"}}"#);
    let cut = |index: u64| format!(r#"{{"step_index":{index},"type":"PLANNER_RESPONSE","status":"ERROR","content":"tick 1"}}"#);
    for stopped in [vec![reply(1, "Done.")], vec![cut(1)], vec![thought(1, "First"), canceled(2)]] {
        let mut lines = vec![user(0, "build it")];
        lines.extend(stopped);
        let next = lines.len() as u64;
        lines.extend([user(next, "another"), reply(next + 1, "Yes.")]);
        assert_eq!(turns(&feed(&lines)).last().unwrap().0, Some(format!("s{next}").as_str()));
    }
    // Two messages before any answer: nothing says the first is being worked on.
    assert_eq!(turns(&feed(&[user(0, "one"), user(1, "two"), reply(2, "Yes.")])).last().unwrap().0, Some("s1"));
}

/// Wherever a page begins, its records are in the turns the whole file puts them in.
#[test]
fn a_page_from_inside_a_turn_keeps_its_turns() {
    let lines = [
        user(0, "build it"), call(1, &["make"]), backgrounded(2, "c/task-2", "make"), reply(3, "Started."),
        finished(4, "c/task-2"), thought(5, "It is done"), ran(6, "out"), reply(7, "Built."),
        // Rewound to 5: the steps past it are gone, for a page that starts later too.
        thought(5, "Again"), ran(6, "out"), reply(7, "Built again."), reply(8, "And by itself."),
        user(9, "thanks"), thought(10, "Welcome"), ran(11, "out"), user(12, "steered"), thought(13, "Noted"), ran(14, "out"),
        user(15, "again"), reply(16, "Bye."), user(17, "stop"), thought(18, "Stopping"),
        r#"{"step_index":19,"type":"GENERIC","status":"CANCELED","content":"Step was canceled"}"#.into(),
        user(20, "next"), r#"{"step_index":21,"type":"PLANNER_RESPONSE","status":"ERROR","error":"overloaded"}"#.into(), reply(22, "Last."),
    ];
    let whole = feed(&lines);
    let turn = |id: &str| whole.items.iter().find(|(_, item)| item.record.id == id).map(|(_, item)| item.record.turn.clone());
    for from in 0..lines.len() {
        let page = lines[from..].iter().map(|line| line.as_bytes());
        let place = Context::new(page.clone()).map(|mut context| {
            lines[..from].iter().rev().find_map(|line| context.earlier(line.as_bytes())).unwrap_or_else(|| context.place())
        });
        let read = read(page.enumerate().map(|(i, line)| ((from + i) as u64, line)), place.unwrap_or_default(), &AtomicBool::new(false)).unwrap();
        for (_, item) in &read.items {
            if let Some(expected) = turn(&item.record.id) {
                assert_eq!(item.record.turn, expected, "{} in the page from line {from}", item.record.id);
            }
        }
    }
}
