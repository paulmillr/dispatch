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
