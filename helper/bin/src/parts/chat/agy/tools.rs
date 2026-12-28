//! agy's tool calls as chat's tool rows. Its tools have their own names and argument keys (`read_file` with `Path`,
//! `edit_file` with `Target`/`Replacement`; agy 1.6.1 with a Gemini API key), and its binary still carries an older
//! set (`view_file` with `AbsolutePath`, `replace_file_content` with `TargetContent`), so both are read. Those that do
//! what another agent's native tool does are shown as that tool is (`tool::native`: Read, Patch with its diff, Web,
//! Search, Agent); the rest get a name of their own; a tool unknown here keeps its name, spelled as words.
//!
//! The transcript does not say where agy runs, so a file's row names the file alone, as agy's own does ('Explored 1
//! file (notes.txt)'); the expanded row and the diff keep the whole path.
use super::super::tool::{self, text};
use json::Json;
use messages::api::{self, ChatTool as Tool};
use std::path::Path;

pub type Document = (api::ChatDocument, String);

/// The first of `keys` the call sets to a non-empty string.
fn first<'a>(args: &'a Json, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| text(args, key).filter(|s| !s.is_empty()))
}

fn string(s: &str) -> Json {
    Json::Text(s.to_owned())
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn flag(args: &Json, key: &str) -> bool {
    matches!(args.get(key), Some(Json::Bool(true)))
}

/// A path's last part ('/work/notes.txt' -> 'notes.txt'; a folder's own name), else the path.
fn leaf(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

/// A file tool as the shared native one (`Read`, `Edit`, `MultiEdit`, `Write`) on `path`.
fn file(native: &str, path: &str, mut fields: Vec<(&str, Json)>) -> Option<(Tool, Vec<Document>)> {
    fields.push(("file_path", string(path)));
    // Its own folder as the working directory makes the row name the file alone.
    let folder = Path::new(path).parent().and_then(Path::to_str);
    let (mut tool, documents) = tool::native(native, &object(fields), folder)?;
    tool.directory = None;
    Some((tool, documents))
}

/// A row of agy's own: a title, a symbol, what the row says after the title, and the text it expands to.
fn row(title: &str, symbol: &str, summary: String, input: &str, language: &str) -> Tool {
    Tool {
        kind: "tool".into(),
        title: title.into(),
        symbol: symbol.into(),
        summary,
        input: input.into(),
        language: language.into(),
        ..Tool::default()
    }
}

fn joined(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// `update_steps`: agy's live checklist, each call the whole list. The row names the steps under way (else how many
/// are done); the expanded row lists each with its status in words.
fn steps(args: &Json) -> Option<Tool> {
    let steps = args
        .get("steps")?
        .list()?
        .iter()
        .map(|step| {
            Some((
                text(step, "title")?,
                text(step, "status").unwrap_or("pending"),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let current = steps
        .iter()
        .filter(|(_, status)| *status == "in_progress")
        .map(|(title, _)| *title)
        .collect::<Vec<_>>();
    let done = steps
        .iter()
        .filter(|(_, status)| matches!(*status, "done" | "skipped"))
        .count();
    let progress = format!("{done} of {} done", steps.len());
    let summary = if current.is_empty() {
        progress
    } else {
        format!("{} · {progress}", current.join(", "))
    };
    let lines = steps
        .iter()
        .map(|(title, status)| format!("[{}] {title}", status.replace('_', " ")))
        .collect::<Vec<_>>();
    Some(row("Steps", "checklist", summary, &lines.join("\n"), "text"))
}

/// `ask_question`: each question and its options, as the other agents' question rows.
fn questions(args: &Json) -> Tool {
    let body = args
        .get("questions")
        .and_then(|v| v.list())
        .into_iter()
        .flatten()
        .map(|question| {
            let mut lines = vec![text(question, "question").unwrap_or("").to_owned()];
            lines.extend(
                question
                    .get("options")
                    .and_then(|v| v.list())
                    .into_iter()
                    .flatten()
                    .filter_map(|option| option.text().or_else(|| text(option, "label")))
                    .map(|label| format!("• {label}")),
            );
            lines.join("\n")
        })
        .collect::<Vec<_>>();
    Tool {
        kind: "questions".into(),
        title: "Questions".into(),
        symbol: "questionmark.bubble".into(),
        input: body.join("\n\n"),
        language: "text".into(),
        ..Tool::default()
    }
}

/// The tools shown as something of their own; None for a tool unknown here, or a call missing what its row needs.
fn known(name: &str, args: &Json) -> Option<(Tool, Vec<Document>)> {
    let field = |key| text(args, key).unwrap_or("");
    let number = |key| args.get(key).and_then(Json::number).filter(|n| *n > 0);
    let plain = |tool| Some((tool, Vec::new()));
    match name {
        "run_command" => {
            let command = text(args, "CommandLine")?;
            let directory = field("Cwd");
            let what = first(args, &["toolSummary", "toolAction"]);
            let mut tool = tool::described(command, Path::new(directory), what);
            if !directory.is_empty() {
                tool.directory = Some(directory.as_bytes().to_vec());
            }
            plain(tool)
        }
        "ask_question" => plain(questions(args)),
        "update_steps" => plain(steps(args)?),
        "read_file" | "view_file" | "view_file_outline" | "view_code_item" => {
            let path = first(args, &["Path", "AbsolutePath", "File"])?;
            let mut fields = Vec::new();
            match (number("StartLine"), number("EndLine")) {
                (start, Some(end)) if end >= start.unwrap_or(1) => {
                    let start = start.unwrap_or(1);
                    fields.push(("offset", Json::Number(start)));
                    fields.push(("limit", Json::Number(end - start + 1)));
                }
                (Some(start), _) if start > 1 => fields.push(("offset", Json::Number(start))),
                _ => {}
            }
            // A page-based document (pdf, docx): its pages instead.
            let page = |key| {
                args.get("DocumentOptions")
                    .and_then(|options| options.get(key))
                    .and_then(Json::number)
                    .filter(|n| *n > 0)
            };
            match (page("StartPage"), page("EndPage")) {
                (Some(start), Some(end)) if end > start => {
                    fields.push(("pages", string(&format!("{start}–{end}"))))
                }
                (Some(page), _) | (None, Some(page)) => {
                    fields.push(("pages", string(&page.to_string())))
                }
                _ => {}
            }
            file("Read", path, fields)
        }
        "write_file" | "write_to_file" => {
            let path = first(args, &["Path", "TargetFile"])?;
            let content = text(args, "Content")
                .or_else(|| text(args, "CodeContent"))
                .unwrap_or("");
            let (mut tool, mut documents) = file("Write", path, vec![("content", string(content))])?;
            if flag(args, "Append") {
                // Added to the end of a file that stays.
                tool.summary = joined(&[&tool.summary, "append"]);
                for (document, _) in &mut documents {
                    document.change = Some(api::ChatChange::UPDATE);
                }
            }
            Some((tool, documents))
        }
        "edit_file" | "replace_file_content" | "multi_replace_file_content" => {
            let path = first(args, &["Path", "TargetFile"])?;
            let edit = |value: &Json| {
                Some(vec![
                    (
                        "old_string",
                        string(first(value, &["Target", "TargetContent"])?),
                    ),
                    (
                        "new_string",
                        string(
                            text(value, "Replacement")
                                .or_else(|| text(value, "ReplacementContent"))
                                .unwrap_or(""),
                        ),
                    ),
                ])
            };
            let several = args
                .get("Edits")
                .or_else(|| args.get("ReplacementChunks"))
                .and_then(Json::list)
                .filter(|edits| !edits.is_empty());
            match several {
                Some(edits) => {
                    let edits = edits
                        .iter()
                        .map(|value| edit(value).map(object))
                        .collect::<Option<Vec<_>>>()?;
                    file("MultiEdit", path, vec![("edits", Json::List(edits))])
                }
                None => file("Edit", path, edit(args)?),
            }
        }
        "list_dir" => {
            let path = first(args, &["DirectoryPath", "Path"])?;
            plain(row("List", "folder", leaf(path).into(), path, "text"))
        }
        "search_web" => {
            let query = first(args, &["query", "Query"])?;
            let (mut tool, documents) =
                tool::native("WebSearch", &object(vec![("query", string(query))]), None)?;
            tool.summary = joined(&[query, first(args, &["domain", "Domain"]).unwrap_or("")]);
            Some((tool, documents))
        }
        "read_url_content" => {
            let url = first(args, &["Url", "url"])?;
            tool::native("WebFetch", &object(vec![("url", string(url))]), None)
        }
        "grep_search" | "codebase_search" | "find_by_name" => {
            let pattern = first(args, &["Query", "Pattern", "query"])?;
            let mut fields = vec![("pattern", string(pattern))];
            if let Some(path) = first(args, &["SearchPath", "SearchDirectory"]) {
                fields.push(("path", string(path)));
            }
            let native = if name == "find_by_name" { "Glob" } else { "Grep" };
            tool::native(native, &object(fields), None)
        }
        "invoke_subagent" => {
            let prompt = text(args, "Prompt")?;
            let role = first(args, &["Role", "TypeName"]).unwrap_or("");
            tool::native(
                "Agent",
                &object(vec![
                    ("description", string(role)),
                    ("prompt", string(prompt)),
                ]),
                None,
            )
        }
        "browser_subagent" => plain(row(
            "Browser",
            "globe",
            field("TaskName").into(),
            first(args, &["Task", "TaskSummary"]).unwrap_or(""),
            "text",
        )),
        "define_subagent" => plain(row(
            "Define agent",
            "person.2",
            field("Name").into(),
            field("Description"),
            "text",
        )),
        "manage_subagents" => {
            let stops = field("Action") == "kill";
            let count = args
                .get("ConversationIds")
                .and_then(Json::list)
                .map_or(0, <[Json]>::len);
            let summary = match count {
                0 => String::new(),
                1 => "1 agent".into(),
                n => format!("{n} agents"),
            };
            plain(row(
                if stops { "Stop agents" } else { "List agents" },
                if stops { "stop.circle" } else { "person.2" },
                if stops { summary } else { String::new() },
                "",
                "text",
            ))
        }
        "send_message" => plain(row(
            "Message agent",
            "person.2",
            String::new(),
            field("Message"),
            "text",
        )),
        "manage_task" | "command_status" | "send_command_input" => {
            let task = first(args, &["TaskId", "CommandId"]).unwrap_or("");
            let action = match name {
                "command_status" => "status",
                "send_command_input" => "send_input",
                _ => field("Action"),
            };
            let (title, symbol) = match action {
                "list" => ("List tasks", "checklist"),
                "kill" => ("Stop task", "stop.circle"),
                "send_input" => ("Terminal input", "terminal"),
                _ => ("Task output", "checklist"),
            };
            plain(row(title, symbol, task.into(), field("Input"), "text"))
        }
        "schedule" => {
            let when = match number("DurationSeconds") {
                Some(seconds) => format!("in {seconds} s"),
                None => field("CronExpression").into(),
            };
            plain(row("Schedule", "clock", when, field("Prompt"), "text"))
        }
        "run_workflow" => {
            let script = field("Script");
            let (body, language) = if script.is_empty() {
                (field("ScriptPath"), "text")
            } else {
                (script, "python")
            };
            plain(row(
                "Workflow",
                "arrow.triangle.branch",
                field("Description").into(),
                body,
                language,
            ))
        }
        "swarm" => plain(row(
            "Swarm",
            "person.3",
            joined(&[field("action"), field("name")]),
            field("brief"),
            "text",
        )),
        "generate_image" => plain(row(
            "Image",
            "photo",
            field("ImageName").into(),
            field("Prompt"),
            "text",
        )),
        "notify_user" => plain(row(
            "Message",
            "bell",
            String::new(),
            field("Message"),
            "text",
        )),
        "task_boundary" => plain(row(
            "Task",
            "checklist",
            joined(&[field("TaskName"), field("TaskStatus")]),
            field("TaskSummary"),
            "text",
        )),
        "list_resources" | "read_resource" => plain(row(
            "Resource",
            "shippingbox",
            first(args, &["Uri", "ServerName"]).unwrap_or("").into(),
            "",
            "text",
        )),
        _ => None,
    }
}

/// A tool's name as words: 'some_new_tool' -> 'Some new tool'.
fn words(name: &str) -> String {
    let spaced = name.replace(['_', '-'], " ");
    let spaced = spaced.trim();
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => name.into(),
    }
}

/// What chat shows of one call: `arguments` is its `args` as pretty JSON, the expanded text of a tool unknown here.
pub fn project(name: &str, args: &Json, arguments: &str) -> (Tool, Vec<Document>) {
    known(name, args).unwrap_or_else(|| {
        let summary = first(
            args,
            &[
                "toolSummary",
                "toolAction",
                "Path",
                "TargetFile",
                "AbsolutePath",
                "description",
                "query",
            ],
        )
        .unwrap_or("");
        // A path is named as a file's row names it.
        let summary = if summary.starts_with('/') {
            leaf(summary)
        } else {
            summary
        };
        (
            row(
                &words(name),
                "wrench.and.screwdriver",
                summary.into(),
                arguments,
                "json",
            ),
            Vec::new(),
        )
    })
}

#[cfg(test)]
#[path = "tools.test.rs"]
mod tests;
