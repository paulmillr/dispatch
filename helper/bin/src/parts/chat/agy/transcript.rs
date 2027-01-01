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
//! - A command still running after its `WaitMsBeforeAsync` becomes a background task (agy 1.6.1): its GENERIC
//!   result says 'Tool is running as a background task with task id: <id>' and 'Task Description: <command>', and a
//!   SYSTEM_MESSAGE later says 'Task id "<id>" finished with result: …' (whatever its exit code), after which agy
//!   starts a turn by itself. A task stopped before that says so two ways: the agent's own `manage_task` kill returns
//!   'Task "<id>" cancelled.' at once, and a SYSTEM_MESSAGE 'Task id "<id>" was canceled with result: …' follows only
//!   with the next turn's steps, for one killed in /tasks too (nothing until then). The tasks started and not yet
//!   ended are the chat's background shells (`ChatValue::shells`); the screen tells which of them run now
//!   (`super::running`), since a task that died with its agy process says nothing at all.
//! - `invoke_subagent` launches a subagent in the background (agy 1.6.1), a conversation of its own: its GENERIC
//!   result says 'Created the following subagent:' and names its `conversationId`, the call's `TypeName` its type. A
//!   SYSTEM_MESSAGE later says 'Subagent <id> has gone idle.' (done, or waiting for guidance), or, for one the user
//!   canceled in /agents, 'Subagent "<id>" has been explicitly canceled by the user' (written only with the next
//!   turn's steps); agy then starts a turn by itself. Those started and not yet ended are `Parsed::agents`; the
//!   screen's panel tells which run now (`screen::subagents`).
//! - The turn agy starts by itself has no USER_INPUT: its steps follow the reply that ended the last turn, after the
//!   SYSTEM_MESSAGE that woke it. It is a turn of its own here, opened by a notice of what woke it (`report`), as
//!   Claude's are: added to the ended turn, its steps opened that turn's folded thinking again.
//! - A message sent into a running turn (alt+m) is a USER_INPUT right after the tool's step, with no word of the turn
//!   it goes on with: it joins that turn, as Pi's. Whatever stops a turn says so first (1.6.2: Escape while a reply
//!   streams an ERROR reply, Escape or No at a tool a CANCELED result). Sent while a reply streams, it follows the whole
//!   reply, and is the next turn.
use super::super::{claude::Launched, date, tool::text};
use crate::chat::Parsed;
use json::Json;
use messages::api::{ChatBackgroundShell as Task, ChatKind as RecordKind, ChatRecord as Record, ChatTool as Tool};
use std::{
    collections::VecDeque,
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

/// One tool call of a reply: its name, its arguments as pretty JSON, and what chat shows of it (`tools::project`):
/// its row and, for an edit or a written file, the documents it changes with their diffs.
#[derive(Clone, Debug, Default)]
pub struct Call {
    pub name: String,
    pub arguments: String,
    pub tool: Tool,
    pub documents: Vec<super::tools::Document>,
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

/// A final reply: what agy does after it, unasked, is another turn.
fn replied(step: &Step) -> bool {
    step.status == "DONE" && ended(step)
}

/// The turn the steps so far are in: what a page's first step goes on from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub turn: Option<String>,
    /// It ended on a reply: what agy does next, unasked, is another turn.
    pub over: bool,
    /// Its last reply went on with a tool call: a message sent now joins it.
    pub open: bool,
}

impl Place {
    /// Moves on past `step`; whether that one opens a turn.
    fn step(&mut self, step: &Step) -> bool {
        let reply = step.kind == "PLANNER_RESPONSE";
        let opens = if reply { self.over } else { step.kind == "USER_INPUT" && (!self.open || self.turn.is_none()) };
        if opens {
            *self = Self { turn: Some(format!("s{}", step.index)), over: false, open: false };
        }
        if ended(step) {
            (self.over, self.open) = (replied(step), false);
        } else if reply {
            self.open = !step.calls.is_empty();
        }
        opens
    }
}

/// Looks for a page's `Place` back through the lines before it, newest first.
pub struct Context {
    /// The lowest step index seen: a step before it at or past that one was rewound.
    lowest: u64,
    /// The page begins with a message.
    message: bool,
    /// The steps seen that say something about turns, newest first.
    steps: Vec<Step>,
    /// The oldest of them is known to open a turn.
    opens: bool,
}

impl Context {
    /// None for a page without steps.
    pub fn new<'a>(lines: impl DoubleEndedIterator<Item = &'a [u8]>) -> Option<Self> {
        let mut first = None::<Step>;
        for step in lines.rev().filter_map(parse) {
            if first.as_ref().is_none_or(|first| step.index < first.index) {
                first = Some(step);
            }
        }
        first.map(|step| Self { lowest: step.index, message: step.kind == "USER_INPUT", steps: Vec::new(), opens: false })
    }

    /// The place, once a step that surely opened a turn was seen: a message or a reply after the end of another turn.
    pub fn earlier(&mut self, line: &[u8]) -> Option<Place> {
        let step = parse(line).filter(|step| step.index < self.lowest)?;
        self.lowest = step.index;
        let end = ended(&step);
        if !end && !matches!(step.kind.as_str(), "USER_INPUT" | "PLANNER_RESPONSE") {
            return None;
        }
        let opened = match self.steps.last() {
            // The page's own first message opens a turn.
            None => end && self.message,
            Some(next) => if next.kind == "USER_INPUT" { end } else { next.kind == "PLANNER_RESPONSE" && replied(&step) },
        };
        if opened {
            self.opens = true;
            return Some(self.place());
        }
        self.steps.push(step);
        None
    }

    /// The place as far as the lines went: the file's start, or as far back as is looked.
    pub fn place(&self) -> Place {
        let mut steps = self.steps.iter().rev().peekable();
        // A reply opens a turn only after another's (`Place::over`).
        let mut place = Place { over: self.opens && steps.peek().is_some_and(|step| step.kind == "PLANNER_RESPONSE"), ..Default::default() };
        for step in steps {
            place.step(step);
        }
        place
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
            let (tool, documents) = args
                .map(|args| super::tools::project(&name, args, &arguments))
                .unwrap_or_default();
            Some(Call {
                name,
                arguments,
                tool,
                documents,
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

/// The background task a command's result says it became: its id, its command ('Task Description') and the time it
/// started as agy's panel shows it ('Created At: 2026-12-21T04:29:44+01:00' -> '04:29:44', agy's local time).
fn started_task(content: &str) -> Option<(String, Option<String>, Option<String>)> {
    let id = content.lines().find_map(|line| line.split_once("background task with task id: ").map(|(_, id)| id.trim()))?;
    let command = content.lines().find_map(|line| line.trim().strip_prefix("Task Description: ").map(|d| d.trim().to_owned()));
    let clock = content.lines().find_map(|line| {
        let clock = line.strip_prefix("Created At: ")?.split_once('T')?.1.get(..8)?;
        super::clock(clock).then(|| clock.to_owned())
    });
    (!id.is_empty()).then(|| (id.to_owned(), command.filter(|c| !c.is_empty()), clock))
}

/// The background task a system message says ended: by itself ('Task id "<id>" finished with result:'), or stopped by
/// the agent or in /tasks ('Task id "<id>" was canceled with result:', written only with the next turn's steps).
fn finished_task(content: &str) -> Option<String> {
    let (id, after) = content.split_once("Task id \"")?.1.split_once('"')?;
    let after = after.trim_start();
    ["finished", "was canceled", "was cancelled"].iter().any(|end| after.starts_with(end)).then(|| id.to_owned())
}

/// The background task a `manage_task` kill's result says it stopped ('Task "<id>" cancelled.'), at once.
fn cancelled_task(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let (id, after) = line.trim().strip_prefix("Task \"")?.split_once('"')?;
        matches!(after.trim(), "cancelled." | "canceled." | "cancelled" | "canceled").then(|| id.to_owned())
    })
}

/// The subagent an `invoke_subagent` result says it created: 'Created the following subagent:' and a JSON object
/// naming its `conversationId`.
fn started_agent(content: &str) -> Option<String> {
    let after = content.split_once("Created the following subagent:")?.1;
    let quoted = after.split_once("\"conversationId\":")?.1.trim_start().strip_prefix('"')?;
    let id = quoted.split_once('"')?.0;
    (!id.is_empty() && !id.contains(char::is_whitespace)).then(|| id.to_owned())
}

/// The subagent a system message says stopped: it went idle ('Subagent <id> has gone idle.', done or waiting for
/// guidance) or the user canceled it in /agents ('Subagent "<id>" has been explicitly canceled by the user', a message
/// agy writes only with the next turn's). A message sent to it wakes it again; only the screen tells that.
fn ended_agent(content: &str) -> Option<String> {
    let rest = content.split_once("Subagent ")?.1;
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let end = rest.find(['"', ' '])?;
    let (id, after) = (&rest[..end], rest[end..].trim_start_matches('"').trim_start());
    (!id.is_empty() && (after.starts_with("has gone idle") || after.starts_with("has been explicitly canceled")))
        .then(|| id.to_owned())
}

/// What woke agy once its turn was over, in the words of Claude's own reports (HelperChat.swift `taskReport`): a
/// background task or a subagent that ended.
fn report(step: &Step, tasks: &[Task], agents: &[Launched]) -> Option<String> {
    let line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let last = |id: &str| id.rsplit('/').next().unwrap_or(id).to_owned();
    if let Some(id) = finished_task(&step.content) {
        let name = tasks.iter().find(|task| task.id == id).and_then(|task| task.command.as_deref()).map(line);
        let outcome = if step.content.contains("was cancel") {
            "canceled".into()
        } else {
            match step.content.lines().find_map(|line| line.strip_prefix("Command exited with code ")?.trim_end_matches('.').parse::<i32>().ok()) {
                Some(0) => "completed (exit code 0)".into(),
                Some(code) => format!("failed with exit code {code}"),
                None => "completed".to_owned(),
            }
        };
        return Some(format!("Background command \"{}\" {outcome}", name.unwrap_or_else(|| last(&id))));
    }
    let id = ended_agent(&step.content)?;
    let kind = agents.iter().find(|agent| agent.agent.as_deref() == Some(id.as_str())).map(|agent| agent.kind.clone());
    let outcome = if step.content.contains("explicitly canceled") { "canceled" } else { "finished" };
    Some(format!("Agent \"{}\" {outcome}", kind.unwrap_or_else(|| "agent".into())))
}

/// Most subagents the transcript keeps running at once; the oldest goes past it.
const AGENTS: usize = 64;

/// A rewind appends a replacement suffix. Resolve the visible steps before matching
/// results to calls, so discarded calls cannot consume results from the new branch.
/// `place`: where the first of them stands (`Context`).
pub fn read<'a>(
    lines: impl Iterator<Item = (u64, &'a [u8])>,
    mut place: Place,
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
    let whole = steps.first().is_some_and(|(offset, _)| *offset == 0);
    let mut out = Parsed::default();
    let mut pending = VecDeque::<usize>::new();
    let mut tasks = Vec::<Task>::new();
    let mut clocks = Vec::<(String, String)>::new();
    let mut agents = Vec::<Launched>::new();
    let mut woken = Vec::<(String, Option<i64>, String)>::new();
    for (offset, step) in steps {
        let id = format!("s{}", step.index);
        let opens = place.step(&step);
        let own = opens && step.kind == "PLANNER_RESPONSE";
        let record = Record {
            turn: place.turn.clone(),
            time_ms: step.time_ms,
            ..Default::default()
        };
        let mut shown = Vec::new();
        // A tool record's diffs, one per document it names, by its place in `shown`.
        let mut diffs = Vec::<(usize, Vec<String>)>::new();
        if let Some(model) = &step.model {
            out.value.model = Some(model.clone());
        }
        if own {
            out.value.busy = true;
            shown.push(Record {
                id: format!("{id}:started"),
                kind: RecordKind::TURN_STARTED,
                time_ms: woken.first().and_then(|(_, time, _)| *time).or(step.time_ms),
                ..record.clone()
            });
            shown.extend(woken.drain(..).map(|(id, time_ms, text)| Record {
                id: format!("notice-{id}"),
                kind: RecordKind::NOTICE,
                text,
                time_ms,
                ..record.clone()
            }));
        }
        match step.kind.as_str() {
            "USER_INPUT" => {
                if opens {
                    pending.clear();
                    woken.clear();
                }
                let text = request(&step.content);
                // The conversation's first message, not the first of a page that starts later in the file.
                if out.value.title.is_none() && whole {
                    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    out.value.title = Some(line.chars().take(100).collect());
                }
                out.value.busy = true;
                if opens {
                    shown.push(Record {
                        id: format!("{id}:started"),
                        kind: RecordKind::TURN_STARTED,
                        ..record.clone()
                    });
                }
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
                    if !call.documents.is_empty() {
                        diffs.push((
                            shown.len(),
                            call.documents.iter().map(|(_, diff)| diff.clone()).collect(),
                        ));
                    }
                    shown.push(Record {
                        id: format!("tool-{id}-{k}"),
                        kind: RecordKind::TOOL,
                        title: call.name.clone(),
                        text: call.arguments.clone(),
                        tool: Some(call.tool.clone()),
                        documents: call
                            .documents
                            .iter()
                            .map(|(document, _)| document.clone())
                            .collect(),
                        ..record.clone()
                    });
                }
                if step.status == "ERROR" && !step.error.is_empty() {
                    shown.push(Record {
                        id: format!("notice-{id}"),
                        kind: RecordKind::NOTICE,
                        text: step.error.clone(),
                        title: crate::parts::chat::ERROR.into(),
                        ..record.clone()
                    });
                }
            }
            "GENERIC" => {
                if let Some((id, command, clock)) = started_task(&step.content).filter(|(id, ..)| !tasks.iter().any(|task| &task.id == id)) {
                    let started_ms = step.time_ms.and_then(|ms| u64::try_from(ms).ok());
                    clocks.extend(clock.map(|clock| (id.clone(), clock)));
                    tasks.push(Task { id, name: None, command, started_ms });
                }
                if let Some(id) = cancelled_task(&step.content) {
                    tasks.retain(|task| task.id != id);
                }
                if let Some(index) = pending.pop_front() {
                    let item = &mut out.items[index].1;
                    if item.record.title == "invoke_subagent"
                        && step.status == "DONE"
                        && let Some(agent) = started_agent(&step.content)
                        && !agents.iter().any(|known: &Launched| known.agent.as_deref() == Some(agent.as_str()))
                    {
                        let arguments = Json::parse(&item.record.text).ok();
                        let kind = arguments.as_ref().and_then(|args| text(args, "TypeName")).map(str::trim)
                            .filter(|kind| !kind.is_empty()).unwrap_or("agent").to_owned();
                        if agents.len() == AGENTS {
                            agents.remove(0);
                        }
                        agents.push(Launched {
                            call: item.record.id.clone(),
                            agent: Some(agent),
                            kind,
                            name: None,
                            started_ms: step.time_ms.and_then(|ms| u64::try_from(ms).ok()).filter(|ms| *ms > 0),
                        });
                    }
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
            "SYSTEM_MESSAGE" => {
                if place.over && let Some(text) = report(&step, &tasks, &agents) {
                    woken.push((id.clone(), step.time_ms, text));
                }
                if let Some(id) = finished_task(&step.content) {
                    tasks.retain(|task| task.id != id);
                }
                if let Some(id) = ended_agent(&step.content) {
                    agents.retain(|agent| agent.agent.as_deref() != Some(id.as_str()));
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
                        title: crate::parts::chat::ERROR.into(),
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
        for (place, record) in shown.into_iter().enumerate() {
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
                    diffs: diffs
                        .iter()
                        .position(|(at, _)| *at == place)
                        .map(|found| diffs.swap_remove(found).1)
                        .unwrap_or_default(),
                    ..Default::default()
                },
            ));
        }
    }
    clocks.retain(|(id, _)| tasks.iter().any(|task| &task.id == id));
    out.value.shells = tasks;
    out.clocks = clocks;
    out.agents = agents;
    Ok(out)
}

#[cfg(test)]
#[path = "transcript.test.rs"]
mod tests;
