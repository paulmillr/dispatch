use super::*;

/// The row of a call, its arguments as agy 1.6.1 wrote them (a Gemini API key session; `transcript_full.jsonl`).
fn shown(name: &str, args: &str) -> (Tool, Vec<Document>) {
    let args = Json::parse(args).unwrap();
    project(name, &args, &args.write_pretty(false))
}

fn line(name: &str, args: &str) -> (String, String, String) {
    let (tool, _) = shown(name, args);
    (tool.title, tool.symbol, tool.summary)
}

fn expect(name: &str, args: &str, title: &str, symbol: &str, summary: &str) {
    assert_eq!(
        line(name, args),
        (title.into(), symbol.into(), summary.into()),
        "{name} {args}"
    );
}

#[test]
fn a_read_names_the_file_and_its_lines() {
    expect("read_file", r#"{"Path":"/work/notes/fixture.txt"}"#, "Read", "doc.text", "fixture.txt");
    expect(
        "read_file",
        r#"{"EndLine":40,"Path":"/work/fixture.txt","StartLine":21}"#,
        "Read",
        "doc.text",
        "fixture.txt · lines 21–40",
    );
    expect("read_file", r#"{"Path":"/work/fixture.txt","StartLine":1}"#, "Read", "doc.text", "fixture.txt");
    expect("read_file", r#"{"Path":"/work/fixture.txt","StartLine":9}"#, "Read", "doc.text", "fixture.txt · from line 9");
    expect("read_file", r#"{"Path":"/work/fixture.txt","EndLine":3}"#, "Read", "doc.text", "fixture.txt · lines 1–3");
    expect(
        "read_file",
        r#"{"Path":"/work/paper.pdf","DocumentOptions":{"StartPage":2,"EndPage":5}}"#,
        "Read",
        "doc.text",
        "paper.pdf · pages 2–5",
    );
    // The older tool and its key.
    expect("view_file", r#"{"AbsolutePath":"/work/fixture.txt","StartLine":1,"EndLine":1}"#, "Read", "doc.text", "fixture.txt · line 1");
    let (tool, documents) = shown("read_file", r#"{"Path":"/work/fixture.txt"}"#);
    assert_eq!((tool.kind.as_str(), tool.directory, documents.len()), ("read", None, 0));
}

#[test]
fn an_edit_is_a_patch_with_its_diff() {
    let (tool, documents) = shown("edit_file", r#"{"Path":"/work/fixture.txt","Replacement":"probe\nline","Target":"fixture"}"#);
    assert_eq!((tool.kind.as_str(), tool.title.as_str(), tool.summary.as_str()), ("patch", "Patch", "fixture.txt"));
    assert!(tool.patch);
    assert_eq!((tool.additions, tool.deletions), (2, 1));
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].0.path, b"/work/fixture.txt");
    assert_eq!(documents[0].0.change, Some(api::ChatChange::UPDATE));
    assert_eq!(documents[0].1, "@@ Replacement @@\n-fixture\n+probe\n+line");

    let (tool, documents) = shown(
        "edit_file",
        r#"{"Edits":[{"Replacement":"AGY","Target":"Antigravity"},{"Replacement":"","Target":"file"}],"Path":"/work/fixture.txt"}"#,
    );
    assert_eq!((tool.kind.as_str(), tool.additions, tool.deletions), ("patch", 1, 2));
    assert_eq!(documents[0].1, "@@ Replacement @@\n-Antigravity\n+AGY\n@@ Replacement @@\n-file");

    // The older tools and their keys.
    let (tool, documents) = shown(
        "replace_file_content",
        r#"{"TargetFile":"/work/a.rs","TargetContent":"old","ReplacementContent":"new"}"#,
    );
    assert_eq!((tool.kind.as_str(), tool.summary.as_str()), ("patch", "a.rs"));
    assert_eq!(documents[0].1, "@@ Replacement @@\n-old\n+new");
    let (tool, documents) = shown(
        "multi_replace_file_content",
        r#"{"TargetFile":"/work/a.rs","ReplacementChunks":[{"TargetContent":"one","ReplacementContent":"1"}]}"#,
    );
    assert_eq!((tool.kind.as_str(), documents.len()), ("patch", 1));
}

#[test]
fn a_written_file_is_a_patch_of_its_content() {
    let (tool, documents) = shown("write_file", r#"{"Content":"Antigravity fixture file\n","Path":"/work/fixture-written.txt"}"#);
    assert_eq!((tool.kind.as_str(), tool.summary.as_str(), tool.additions), ("patch", "fixture-written.txt", 1));
    assert_eq!(documents[0].0.change, None);
    assert_eq!(documents[0].1, "@@ Written content @@\n+Antigravity fixture file");

    let (tool, documents) = shown("write_file", r#"{"Append":true,"Content":"appended line\n","Path":"/work/fixture-written.txt"}"#);
    assert_eq!(tool.summary, "fixture-written.txt · append");
    assert_eq!(documents[0].0.change, Some(api::ChatChange::UPDATE));

    let (tool, _) = shown("write_to_file", r#"{"TargetFile":"/work/new.txt","CodeContent":"x\n","EmptyFile":false}"#);
    assert_eq!((tool.kind.as_str(), tool.summary.as_str()), ("patch", "new.txt"));
}

#[test]
fn the_steps_checklist_names_the_step_under_way() {
    let (tool, _) = shown(
        "update_steps",
        r#"{"steps":[{"status":"done","title":"Read the notes"},{"status":"in_progress","title":"Write the summary"},{"status":"pending","title":"Check the result"}]}"#,
    );
    assert_eq!((tool.title.as_str(), tool.symbol.as_str()), ("Steps", "checklist"));
    assert_eq!(tool.summary, "Write the summary · 1 of 3 done");
    assert_eq!(tool.input, "[done] Read the notes\n[in progress] Write the summary\n[pending] Check the result");
    assert_eq!(tool.language, "text");
    expect(
        "update_steps",
        r#"{"steps":[{"status":"done","title":"One"},{"status":"skipped","title":"Two"}]}"#,
        "Steps",
        "checklist",
        "2 of 2 done",
    );
}

#[test]
fn the_other_tools_have_names_of_their_own() {
    expect("search_web", r#"{"query":"dispatch terminal fixture"}"#, "Web", "magnifyingglass", "dispatch terminal fixture");
    expect("search_web", r#"{"query":"fixture","domain":"example.com"}"#, "Web", "magnifyingglass", "fixture · example.com");
    expect("read_url_content", r#"{"Url":"https://example.com/page"}"#, "Open page", "globe", "https://example.com/page");
    expect("grep_search", r#"{"Query":"needle","SearchPath":"/work/src"}"#, "Search", "magnifyingglass", "needle · in /work/src");
    expect("find_by_name", r#"{"Pattern":"*.rs","SearchDirectory":"/work"}"#, "Locate", "magnifyingglass", "*.rs · in /work");
    expect("list_dir", r#"{"DirectoryPath":"/work/src"}"#, "List", "folder", "src");
    expect(
        "invoke_subagent",
        r#"{"Prompt":"Look at the fixture.","Role":"Fixture Researcher","TypeName":"research"}"#,
        "Agent",
        "person.2",
        "Fixture Researcher",
    );
    expect("manage_subagents", r#"{"Action":"list"}"#, "List agents", "person.2", "");
    expect("manage_subagents", r#"{"Action":"kill","ConversationIds":["a","b"]}"#, "Stop agents", "stop.circle", "2 agents");
    expect("manage_task", r#"{"Action":"list"}"#, "List tasks", "checklist", "");
    expect("manage_task", r#"{"Action":"status","TaskId":"task-7"}"#, "Task output", "checklist", "task-7");
    expect("manage_task", r#"{"Action":"kill","TaskId":"task-7"}"#, "Stop task", "stop.circle", "task-7");
    expect("manage_task", r#"{"Action":"send_input","TaskId":"task-7","Input":"y\n"}"#, "Terminal input", "terminal", "task-7");
    expect("schedule", r#"{"DurationSeconds":120,"Prompt":"check the build"}"#, "Schedule", "clock", "in 120 s");
    expect("schedule", r#"{"CronExpression":"*/5 * * * *","Prompt":"check"}"#, "Schedule", "clock", "*/5 * * * *");
    expect("run_workflow", r#"{"Description":"Review each file","Script":"print(1)"}"#, "Workflow", "arrow.triangle.branch", "Review each file");
    expect("send_message", r#"{"Message":"done","Recipient":"abc"}"#, "Message agent", "person.2", "");
    let (tool, _) = shown("invoke_subagent", r#"{"Prompt":"Look at the fixture.","Role":"Fixture Researcher","TypeName":"research"}"#);
    assert_eq!((tool.input.as_str(), tool.language.as_str()), ("Look at the fixture.", "text"));
}

#[test]
fn a_command_and_a_question_stay_as_they_were() {
    let (tool, _) = shown("run_command", r#"{"CommandLine":"echo fixture-tool-ran","WaitMsBeforeAsync":5000,"toolSummary":"Fixture command"}"#);
    assert_eq!((tool.kind.as_str(), tool.input.as_str()), ("shell", "echo fixture-tool-ran"));
    assert_eq!((tool.title.as_str(), tool.summary.as_str()), ("Shell", "Fixture command"), "named by what agy says it is for");
    let (tool, _) = shown("ask_question", r#"{"questions":[{"question":"Which colour?","options":["Red","Blue"]}]}"#);
    assert_eq!((tool.kind.as_str(), tool.input.as_str()), ("questions", "Which colour?\n• Red\n• Blue"));
}

#[test]
fn an_unknown_tool_keeps_its_name_as_words() {
    let (tool, documents) = shown("some_new_tool", r#"{"toolSummary":"Checking things","Value":3}"#);
    assert_eq!((tool.title.as_str(), tool.symbol.as_str(), tool.summary.as_str()), ("Some new tool", "wrench.and.screwdriver", "Checking things"));
    assert_eq!((tool.language.as_str(), documents.len()), ("json", 0));
    assert!(tool.input.contains("\"Value\" : 3"), "{}", tool.input);
    // A known tool missing what its row needs is shown the same way, never dropped.
    expect("read_file", r#"{"StartLine":3}"#, "Read file", "wrench.and.screwdriver", "");
    expect("edit_file", r#"{"Path":"/work/a.txt"}"#, "Edit file", "wrench.and.screwdriver", "a.txt");
}
