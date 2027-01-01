//! Grok's tool calls as chat's tool rows. Those that do what another agent's native tool does show as that one does
//! (`tool::native`); the rest have a name of their own, and a tool unknown here keeps its name, spelled as words.
//! The transcript says only late where a command ran, so a file's row names the file alone; its diff keeps the whole path.
use super::super::tool::{self, text};
use json::Json;
use messages::api::{self, ChatTool as Tool};
use std::path::Path;

pub type Document = (api::ChatDocument, String);

fn string(text: &str) -> Json {
    Json::Text(text.to_owned())
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
}

/// A file tool as the shared native one on `path`, with those of `keys` the call has.
fn file(native: &str, path: &str, input: &Json, keys: &[(&str, &'static str)]) -> Option<(Tool, Vec<Document>)> {
    let mut fields: Vec<_> = keys.iter().filter_map(|(from, to)| Some((*to, input.get(from)?.clone()))).collect();
    fields.push(("file_path", string(path)));
    // Its own folder as the working directory makes the row name the file alone.
    let folder = Path::new(path).parent().and_then(Path::to_str);
    let (mut tool, documents) = tool::native(native, &object(fields), folder)?;
    tool.directory = None;
    Some((tool, documents))
}

fn row(title: &str, symbol: &str, summary: &str, input: &str, language: &str) -> Option<(Tool, Vec<Document>)> {
    Some((Tool {
        kind: "tool".into(),
        title: title.into(),
        symbol: symbol.into(),
        summary: summary.split_whitespace().collect::<Vec<_>>().join(" "),
        input: input.into(),
        language: language.into(),
        ..Tool::default()
    }, Vec::new()))
}

/// 'get_weather_report' -> 'Get weather report'.
fn spelled(name: &str) -> String {
    let words = name.split(['_', '-']).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    chars.next().map_or_else(|| "Tool".into(), |first| first.to_uppercase().chain(chars).collect())
}

fn known(name: &str, input: &Json) -> Option<(Tool, Vec<Document>)> {
    let field = |key| text(input, key).unwrap_or_default();
    let some = |key| text(input, key).filter(|text| !text.is_empty());
    match name {
        "run_terminal_command" | "Shell" => tool::native("Bash", input, None),
        "ask_user_question" => tool::native("AskUserQuestion", input, None),
        "todo_write" | "TodoWrite" => tool::native("TodoWrite", input, None),
        // Grok 2.0's own names and keys, from here to CallMcpTool.
        "AskQuestion" => {
            let questions = input.get("questions")?.list()?.iter().map(|question| object(vec![
                ("question", question.get("prompt").cloned().unwrap_or(Json::Null)), ("header", string("")), ("options", question.get("options").cloned().unwrap_or(Json::List(Vec::new())))]));
            tool::native("AskUserQuestion", &object(vec![("questions", Json::List(questions.collect()))]), None)
        }
        "Read" => file("Read", some("path")?, input, &[("offset", "offset"), ("limit", "limit")]),
        "Write" => file("Write", some("path")?, input, &[("contents", "content")]),
        "StrReplace" => file("Edit", some("path")?, input, &[("old_string", "old_string"), ("new_string", "new_string"), ("replace_all", "replace_all")]),
        "Delete" => row("Delete", "trash", Path::new(some("path")?).file_name()?.to_str()?, field("path"), "text"),
        "Grep" => tool::native("Grep", input, None),
        "Glob" => tool::native("Glob", &object(vec![("pattern", string(some("glob_pattern")?)), ("path", string(field("target_directory")))]), None),
        "Task" => tool::native("Agent", input, None),
        "Await" => row("Task output", "checklist", "", "", "text"),
        "SwitchMode" => row(if field("target_mode_id") == "plan" { "Plan mode" } else { "Mode" }, "map", field("explanation"), "", "text"),
        "CreatePlan" => row("Plan ready", "map", field("name"), "", "text"),
        "CreateGoal" => row("Goal", "flag", field("objective"), "", "text"),
        "UpdateGoal" => row("Goal", "flag", field("status"), "", "text"),
        "Execute" => row("Script", "curlybraces", "", field("code"), "javascript"),
        "CallMcpTool" => {
            let arguments = input.get("arguments").map(|value| value.write_pretty(false)).unwrap_or_default();
            row(&spelled(some("toolName")?), "puzzlepiece.extension", field("server"), &arguments, "json")
        }
        "read_file" => file("Read", some("target_file")?, input, &[("offset", "offset"), ("limit", "limit"), ("pages", "pages")]),
        // An empty text to replace makes the file.
        "search_replace" if field("old_string").is_empty() => file("Write", some("file_path")?, input, &[("new_string", "content")]),
        "search_replace" => file("Edit", some("file_path")?, input,
            &[("old_string", "old_string"), ("new_string", "new_string"), ("replace_all", "replace_all")]),
        "write" => file("Write", some("file_path")?, input, &[("content", "content")]),
        "grep" => tool::native("Grep", input, None),
        "web_search" => tool::native("WebSearch", input, None),
        "web_fetch" => tool::native("WebFetch", input, None),
        "spawn_subagent" => tool::native("Agent", input, None),
        "list_dir" => {
            let path = some("target_directory")?;
            row("List", "folder", Path::new(path).file_name().and_then(|name| name.to_str()).unwrap_or(path), path, "text")
        }
        "monitor" => row("Monitor", "waveform.path.ecg", field("description"), field("command"), "bash"),
        "get_command_or_subagent_output" => row("Task output", "checklist", "", "", "text"),
        "kill_command_or_subagent" => row("Stop task", "stop.circle", "", field("task_id"), "text"),
        "scheduler_create" => row("Schedule", "clock", field("interval"), field("prompt"), "text"),
        "scheduler_delete" => row("Cancel schedule", "clock", "", field("task_id"), "text"),
        "scheduler_list" => row("List schedules", "clock", "", "", "text"),
        "search_tool" => row("Find tools", "magnifyingglass", field("query"), "", "text"),
        // An MCP server's tool: 'server__tool'.
        "use_tool" => {
            let (server, tool) = some("tool_name")?.split_once("__").unwrap_or(("", field("tool_name")));
            let arguments = input.get("tool_input").map(|value| value.write_pretty(false)).unwrap_or_default();
            row(&spelled(tool), "puzzlepiece.extension", server, &arguments, "json")
        }
        "enter_plan_mode" => row("Plan mode", "map", "", "", "text"),
        "exit_plan_mode" => row("Plan ready", "map", "", "", "text"),
        "image_gen" | "image_edit" => row("Image", "photo", field("prompt"), field("prompt"), "text"),
        "image_to_video" | "reference_to_video" => row("Video", "film", field("prompt"), field("prompt"), "text"),
        _ => None,
    }
}

/// What chat shows of a call: its row and, for an edit or a written file, the documents it changes with their diffs.
pub fn project(name: &str, input: &Json) -> (Tool, Vec<Document>) {
    known(name, input).unwrap_or_else(|| {
        let (mut tool, documents) = tool::project(name, input, None);
        tool.title = spelled(name);
        (tool, documents)
    })
}
