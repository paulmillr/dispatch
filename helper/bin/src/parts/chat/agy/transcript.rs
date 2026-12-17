//! agy's transcript (`transcript_full.jsonl`, the file its hooks name as `transcriptPath`) as chat
//! records. One JSON line per step: `step_index`, `source` (USER_EXPLICIT, MODEL, SYSTEM), `type`
//! (USER_INPUT, PLANNER_RESPONSE, GENERIC, ERROR_MESSAGE, SYSTEM_MESSAGE), `status` (DONE, ERROR,
//! CANCELED, INVALID), `created_at` (UTC), and per type `content`, `thinking`, `tool_calls`
//! (`[{name, args}]`, no ids), `error`, `model`. Observed with agy 1.5.23:
//! - A model reply is written once it is complete; nothing streams into the file.
//! - Tool calls carry no id: the GENERIC steps that follow a PLANNER_RESPONSE are its calls'
//!   results, in call order.
//! - `/rewind` appends: the steps after it reuse the rewound indices, so a step index at or below
//!   one already read replaces that step and everything after it.
//! - A `/fork` starts a new conversation whose file begins at the fork's step index; the earlier
//!   steps stay in the parent's file only.
//! - `transcript.jsonl` beside it holds the same steps with tool arguments as JSON-encoded strings.
use super::super::{
    date,
    tool::{self, text},
};
use crate::chat::Parsed;
use codegen::json::Json;
use messages::api::{ChatKind as RecordKind, ChatRecord as Record, ChatTool as Tool};
use std::{
    collections::VecDeque,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// One transcript step, as much of it as chat shows.
#[derive(Clone, Debug, Default)]
pub struct Step {
    pub index: u64,
    pub kind: String,
    pub status: String,
    pub time_ms: Option<i64>,
    pub content: String,
    pub thinking: String,
    pub error: String,
    pub model: Option<String>,
    pub calls: Vec<Call>,
}

/// One tool call of a reply: its name, its arguments as pretty JSON, and what chat shows of it.
#[derive(Clone, Debug, Default)]
pub struct Call {
    pub name: String,
    pub arguments: String,
    pub tool: Tool,
}

/// A step that ends its turn: a final reply (text, no calls), or a reply or tool cut short.
fn ended(step: &Step) -> bool {
    match (step.kind.as_str(), step.status.as_str()) {
        ("PLANNER_RESPONSE", "DONE") => step.calls.is_empty() && !step.content.trim().is_empty(),
        ("PLANNER_RESPONSE" | "GENERIC", "CANCELED") => true,
        ("PLANNER_RESPONSE", "ERROR") => true,
        _ => false,
    }
}

/// One transcript line; None for anything that is not a step.
pub fn parse(line: &[u8]) -> Option<Step> {
    let doc = Json::parse(std::str::from_utf8(line).ok()?).ok()?;
    let root = &doc;
    let index = root.get("step_index")?.number()?.try_into().ok()?;
    let kind = text(root, "type")?.to_owned();
    let calls = root
        .get("tool_calls")
        .and_then(|v| v.list())
        .into_iter()
        .flatten()
        .filter_map(|call| {
            let name = text(call, "name")?.to_owned();
            let args = call.get("args");
            let arguments = args.map(|v| v.write_pretty(false)).unwrap_or_default();
            let tool = args
                .map(|args| project_tool(&name, args, &arguments))
                .unwrap_or_default();
            Some(Call {
                name,
                arguments,
                tool,
            })
        })
        .collect();
    Some(Step {
        index,
        kind,
        status: text(root, "status").unwrap_or("").into(),
        time_ms: text(root, "created_at").and_then(date::parse),
        content: text(root, "content").unwrap_or("").into(),
        thinking: text(root, "thinking").unwrap_or("").into(),
        error: text(root, "error").unwrap_or("").into(),
        model: text(root, "model")
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        calls,
    })
}

/// What the user typed: the `<USER_REQUEST>` agy wraps it in, without the blocks it adds
/// (`<ADDITIONAL_METADATA>` with the local time, `<USER_SETTINGS_CHANGE>`).
pub fn request(content: &str) -> String {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    if let Some(start) = content.find(OPEN)
        && let Some(end) = content.rfind(CLOSE)
        && end >= start + OPEN.len()
    {
        let inner = &content[start + OPEN.len()..end];
        let inner = inner.strip_prefix('\n').unwrap_or(inner);
        return inner.strip_suffix('\n').unwrap_or(inner).to_owned();
    }
    let mut out = content.to_owned();
    for tag in ["ADDITIONAL_METADATA", "USER_SETTINGS_CHANGE"] {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        while let Some(start) = out.find(&open) {
            let Some(end) = out[start..].find(&close) else {
                break;
            };
            out.replace_range(start..start + end + close.len(), "");
        }
    }
    out.trim().to_owned()
}

/// A tool result's text without the "Created At:"/"Completed At:" lines agy puts first, and the
/// exit code a command reports ("Command exited with code N."; its output follows
/// "Command output:").
pub fn result(content: &str) -> (String, Option<i32>) {
    let body = content
        .lines()
        .skip_while(|line| line.starts_with("Created At: ") || line.starts_with("Completed At: "))
        .collect::<Vec<_>>()
        .join("\n");
    let code = body.lines().find_map(|line| {
        line.strip_prefix("Command exited with code ")?
            .trim_end_matches('.')
            .parse::<i32>()
            .ok()
    });
    let shown = match body.split_once("Command output:\n") {
        Some((_, output)) if code.is_some() => output,
        _ => &body,
    };
    (shown.replace("\r\n", "\n").trim_end().to_owned(), code)
}

fn project_tool(name: &str, args: &Json, arguments: &str) -> Tool {
    match name {
        "run_command" if text(args, "CommandLine").is_some() => {
            let command = text(args, "CommandLine").unwrap_or("");
            let directory = text(args, "Cwd").unwrap_or("");
            let mut tool = tool::shell(command, Path::new(directory));
            if !directory.is_empty() {
                tool.directory = Some(directory.as_bytes().to_vec());
            }
            tool
        }
        "ask_question" => {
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
        _ => Tool {
            kind: "tool".into(),
            title: name.into(),
            symbol: "wrench.and.screwdriver".into(),
            summary: text(args, "toolSummary")
                .filter(|s| !s.is_empty())
                .or_else(|| text(args, "Path"))
                .or_else(|| text(args, "TargetFile"))
                .unwrap_or("")
                .into(),
            input: arguments.into(),
            language: "json".into(),
            ..Tool::default()
        },
    }
}

/// A rewind appends a replacement suffix. Resolve the visible steps before matching
/// results to calls, so discarded calls cannot consume results from the new branch.
pub fn read<'a>(
    lines: impl Iterator<Item = (u64, &'a [u8])>,
    stop: &AtomicBool,
) -> std::io::Result<Parsed> {
    let mut steps = Vec::new();
    for (offset, bytes) in lines {
        if stop.load(Ordering::Acquire) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let Some(step) = parse(bytes) else { continue };
        while steps
            .last()
            .is_some_and(|(_, old): &(u64, Step)| old.index >= step.index)
        {
            steps.pop();
        }
        steps.push((offset, step));
    }
    let mut out = Parsed::default();
    let mut pending = VecDeque::<usize>::new();
    let mut turn = None;
    for (offset, step) in steps {
        let id = format!("s{}", step.index);
        if step.kind == "USER_INPUT" {
            turn = Some(id.clone());
        }
        let record = Record {
            turn: turn.clone(),
            time_ms: step.time_ms,
            ..Default::default()
        };
        let mut shown = Vec::new();
        if let Some(model) = &step.model {
            out.value.model = Some(model.clone());
        }
        match step.kind.as_str() {
            "USER_INPUT" => {
                pending.clear();
                let text = request(&step.content);
                out.value.title.get_or_insert_with(|| {
                    text.split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(100)
                        .collect()
                });
                out.value.busy = true;
                shown.push(Record {
                    id: format!("{id}:started"),
                    kind: RecordKind::TURN_STARTED,
                    ..record.clone()
                });
                shown.push(Record {
                    id: format!("user-{id}"),
                    kind: RecordKind::USER,
                    text,
                    ..record.clone()
                });
            }
            "PLANNER_RESPONSE" => {
                if !step.thinking.trim().is_empty() {
                    shown.push(Record {
                        id: format!("agy-{id}-thinking"),
                        kind: RecordKind::REASONING,
                        title: "Thinking".into(),
                        text: step.thinking.clone(),
                        inline_reasoning: true,
                        ..record.clone()
                    });
                }
                if !step.content.trim().is_empty() {
                    shown.push(Record {
                        id: format!("agy-{id}"),
                        kind: RecordKind::ASSISTANT,
                        text: step.content.clone(),
                        ..record.clone()
                    });
                }
                pending.clear();
                for (k, call) in step.calls.iter().enumerate() {
                    pending.push_back(out.items.len() + shown.len());
                    shown.push(Record {
                        id: format!("tool-{id}-{k}"),
                        kind: RecordKind::TOOL,
                        title: call.name.clone(),
                        text: call.arguments.clone(),
                        tool: Some(call.tool.clone()),
                        ..record.clone()
                    });
                }
                if step.status == "ERROR" && !step.error.is_empty() {
                    shown.push(Record {
                        id: format!("notice-{id}"),
                        kind: RecordKind::NOTICE,
                        text: step.error.clone(),
                        ..record.clone()
                    });
                }
            }
            "GENERIC" => {
                if let Some(index) = pending.pop_front() {
                    let item = &mut out.items[index].1;
                    let (output, code) = result(&step.content);
                    let failed = matches!(step.status.as_str(), "ERROR" | "INVALID");
                    if let Some(tool) = &mut item.record.tool {
                        tool.failed = failed;
                    }
                    item.record.completed = true;
                    item.record.exit_code = code.or(failed.then_some(1));
                    item.output = if failed && !step.error.is_empty() {
                        step.error.clone()
                    } else {
                        output
                    };
                }
            }
            "ERROR_MESSAGE" => {
                let text = if step.error.trim().is_empty() {
                    step.content.trim()
                } else {
                    step.error.trim()
                };
                if !text.is_empty() {
                    shown.push(Record {
                        id: format!("notice-{id}"),
                        kind: RecordKind::NOTICE,
                        text: text.strip_prefix("Error: ").unwrap_or(text).into(),
                        ..record.clone()
                    });
                }
            }
            _ => {}
        }
        if ended(&step) {
            out.value.busy = false;
            pending.clear();
            shown.push(Record {
                id: format!("{id}:ended"),
                kind: RecordKind::TURN_ENDED,
                ..record
            });
        }
        for record in shown {
            if !matches!(
                record.kind,
                RecordKind::TURN_STARTED | RecordKind::TURN_ENDED
            ) {
                out.visible += 1;
            }
            out.items.push((
                offset,
                chat::Item {
                    record,
                    ..Default::default()
                },
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "transcript.test.rs"]
mod tests;
