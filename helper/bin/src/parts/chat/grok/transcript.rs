//! Grok's transcript (`updates.jsonl` in the conversation's folder) as chat records. One JSON line per event: `timestamp`
//! (seconds), `method` and `params`, whose `update` names itself in `sessionUpdate`. Observed with 1.0.122:
//! - A message typed is `user_message_chunk`. One with `syntheticPrompt` is Grok's own: a background task or a subagent
//!   ended and woke it. Either opens a turn, and `turn_completed` ends it with a `stop_reason` (end_turn, cancelled, error).
//!   One with `interjection` came into a running turn and stays in it: `displayText` is what was typed.
//! - `/goal …` is logged with `hostTurn` and no count, but where it has Grok work, the turn's message is Grok's reminder of
//!   the goal. `goal_updated` tells where the goal stands, and with the status 'cleared' that there is none.
//! - A reply or a thought is written once it is whole, or cut short: nothing streams into the file. Chunks that do follow
//!   each other in one model call (`_meta.streamStartMs`) are one text.
//! - `tool_call` names the tool and its input, and a `tool_call_update` with a `status` ends it. Updates without one only
//!   retell the input.
//! - The file is only appended to. `rewind_marker` takes back the message `target_prompt_index` counts to (from 0, Grok's
//!   own messages too) and all after it.
//! - `todo_write` may name only the steps that changed; the `plan` after it is the whole list.
//! - A command left running: `task_backgrounded`, `task_completed`, and `background_tasks` with every task as it stands. A
//!   subagent: `subagent_spawned`, `subagent_finished`. A task that died with its process is never reported.
//! - A plan is a file `plan.md` beside the transcript, written with the ordinary file tools.
use super::super::{date, tool::text};
use crate::chat::Parsed;
use json::Json;
use messages::api::{ChatBackgroundShell as Task, ChatGoal as Goal, ChatKind as Kind, ChatRecord as Record, ChatSubagent as Agent, ChatUsage as Usage};
use std::sync::atomic::{AtomicBool, Ordering};

/// Most subagents and most background tasks kept running at once; the oldest goes past it.
const RUNNING: usize = 64;

/// One transcript line: when it was written, its update and the update's own facts (`params._meta`).
struct Line {
    time_ms: Option<i64>,
    params: Json,
}

impl Line {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let Json::Object(fields) = Json::parse(std::str::from_utf8(bytes).ok()?).ok()? else { return None };
        let number = |key| fields.iter().find(|(name, _)| name == key).and_then(|(_, value)| value.number());
        let time_ms = number("timestamp_us").map(|us| us / 1000).or_else(|| number("timestamp")?.checked_mul(1000));
        let params = fields.into_iter().find(|(name, _)| name == "params")?.1;
        params.get("update").and_then(|update| text(update, "sessionUpdate"))?;
        Some(Self { time_ms, params })
    }
    fn update(&self) -> &Json {
        self.params.get("update").unwrap_or(&self.params)
    }
    fn kind(&self) -> &str {
        text(self.update(), "sessionUpdate").unwrap_or_default()
    }
    fn stream(&self) -> Option<i64> {
        self.params.get("_meta")?.get("streamStartMs")?.number()
    }
    fn marked(&self, key: &str) -> bool {
        self.update().get("_meta").and_then(|meta| meta.get(key)) == Some(&Json::Bool(true))
    }
    fn synthetic(&self) -> bool {
        self.marked("syntheticPrompt")
    }
    /// A message that opens a turn: not one taken into the running turn.
    fn opens(&self) -> bool {
        self.kind() == "user_message_chunk" && !self.marked("interjection")
    }
    fn index(&self) -> Option<i64> {
        self.update().get("_meta")?.get("promptIndex")?.number()
    }
    /// The text of a message's piece.
    fn chunk(&self) -> &str {
        self.update().get("content").and_then(|content| text(content, "text")).unwrap_or_default()
    }
    /// The tokens of the conversation when the line was written.
    fn tokens(&self) -> Option<u64> {
        self.params.get("_meta")?.get("totalTokens")?.number().and_then(|tokens| u64::try_from(tokens).ok()).filter(|tokens| *tokens > 0)
    }
    /// What was typed of a message: one Grok took into a turn is wrapped in words for the model.
    fn typed(&self) -> &str {
        self.update().get("content").and_then(|content| text(content.get("_meta")?, "displayText")).unwrap_or(self.chunk())
    }
    /// The goal Grok reminds itself of in place of a message, "" where the reminder is of something else. None for a message.
    fn reminded(&self) -> Option<&str> {
        let reminder = self.chunk().strip_prefix("<system-reminder>")?.trim_start();
        Some(reminder.strip_prefix("A goal has been set: ").and_then(|rest| rest.lines().next()).unwrap_or_default())
    }
}

/// Whether a line opens a turn.
pub fn opens(line: &[u8]) -> bool {
    Line::parse(line).is_some_and(|line| line.opens())
}

/// The name of the turn the line at `offset` opens.
pub fn turn(offset: u64) -> String {
    format!("t{offset}")
}

/// The newest message typed and not taken back since, among the lines of a transcript's end. A goal's turn has '/goal …'.
pub fn prompt(end: &[u8]) -> Option<String> {
    let mut typed = Vec::<(i64, String)>::new();
    let mut count = 0;
    for line in end.split(|byte| *byte == b'\n').filter_map(Line::parse) {
        match line.kind() {
            "user_message_chunk" => {
                count = line.index().unwrap_or(count);
                match line.reminded() {
                    _ if line.synthetic() => {}
                    None => typed.push((count, line.typed().into())),
                    Some("") => {}
                    Some(goal) => typed.push((count, format!("/goal {goal}"))),
                }
            }
            "rewind_marker" => {
                let target = line.update().get("target_prompt_index").and_then(Json::number).unwrap_or(0);
                typed.retain(|(index, _)| *index < target);
            }
            _ => {}
        }
    }
    typed.pop().map(|(_, text)| text)
}

/// The tokens of a conversation as the newest of its transcript's last lines counts them.
pub fn tokens(end: &[u8]) -> Option<u64> {
    end.split(|byte| *byte == b'\n').rev().filter_map(Line::parse).find_map(|line| line.tokens())
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A background task in Grok's list or event of it.
fn task(row: &Json, started_ms: Option<i64>) -> Option<Task> {
    Some(Task {
        id: text(row, "task_id").filter(|id| !id.is_empty())?.into(),
        name: ["description", "monitor_description"].iter().find_map(|key| text(row, key)).filter(|name| !name.is_empty()).map(str::to_owned),
        command: text(row, "command").filter(|command| !command.is_empty()).map(str::to_owned),
        started_ms: text(row, "started_at").and_then(date::parse).or(started_ms).and_then(|ms| u64::try_from(ms).ok()),
    })
}

/// What woke Grok, in the words of Claude's own reports (HelperChat.swift `taskReport`).
fn report(line: &Line, agents: &[Agent]) -> Option<String> {
    let update = line.update();
    if line.kind() == "task_completed" {
        let task = update.get("task_snapshot")?;
        let name = ["description", "command"].iter().find_map(|key| text(task, key).map(words).filter(|name| !name.is_empty()))?;
        let outcome = match task.get("exit_code").and_then(Json::number) {
            Some(0) => "completed (exit code 0)".to_owned(),
            Some(code) => format!("failed with exit code {code}"),
            None => "completed".to_owned(),
        };
        return Some(format!("Background command \"{name}\" {outcome}"));
    }
    let id = text(update, "subagent_id")?;
    let kind = agents.iter().find(|agent| agent.id == id).map_or("agent", |agent| agent.kind.as_str());
    let outcome = match text(update, "status") {
        Some("failed") => "failed",
        Some("cancelled") => "canceled",
        _ => "finished",
    };
    Some(format!("Agent \"{kind}\" {outcome}"))
}

/// A tool's output as its result tells it, and its exit code.
fn result(update: &Json) -> (String, Option<i32>) {
    let raw = update.get("rawOutput");
    let blocks = update.get("content").and_then(Json::list).into_iter().flatten()
        .filter_map(|block| text(block.get("content")?, "text")).collect::<Vec<_>>();
    let output = if blocks.is_empty() {
        raw.and_then(|raw| text(raw, "output_for_prompt")).unwrap_or_default().to_owned()
    } else {
        blocks.join("\n")
    };
    let code = raw.and_then(|raw| raw.get("exit_code")).and_then(Json::number).and_then(|code| i32::try_from(code).ok());
    (output.replace("\r\n", "\n").trim_end().to_owned(), code)
}

/// A page being read: its records so far and what its next line goes on from.
struct Page {
    out: Parsed,
    turn: Option<String>,
    /// The messages on the page, each with its count and how many records came before it.
    prompts: Vec<(i64, usize)>,
    /// The model call the last record is a text of.
    stream: Option<(Kind, Option<i64>)>,
    woken: Vec<(u64, Option<i64>, String)>,
    /// The conversation's plan file as its edits on the page left it; None before one that wrote it whole.
    plan: Option<String>,
}

impl Page {
    fn push(&mut self, offset: u64, time_ms: Option<i64>, id: String, kind: Kind, fill: impl FnOnce(&mut chat::Item)) {
        let mut item = chat::Item { record: Record { id, kind, time_ms, turn: self.turn.clone(), ..Default::default() }, ..Default::default() };
        fill(&mut item);
        self.stream = None;
        self.out.items.push((offset, item));
    }

    fn notice(&mut self, offset: u64, time_ms: Option<i64>, title: &str, words: String) {
        if words.trim().is_empty() {
            return;
        }
        self.push(offset, time_ms, format!("notice-{offset}"), Kind::NOTICE, |item| {
            item.record.title = title.into();
            item.record.text = words;
        });
    }

    fn said(&mut self, offset: u64, line: &Line, kind: Kind) {
        let stream = Some((kind, line.stream()));
        if self.stream == stream && let Some((_, item)) = self.out.items.last_mut() {
            item.record.text.push_str(line.chunk());
            return;
        }
        self.push(offset, line.time_ms, format!("grok-{offset}"), kind, |item| {
            item.record.text = line.chunk().into();
            if kind == Kind::REASONING {
                item.record.title = "Thinking".into();
                item.record.inline_reasoning = true;
            }
        });
        self.stream = stream;
    }

    fn message(&mut self, offset: u64, line: &Line, whole: bool) {
        if !line.opens() {
            return self.push(offset, line.time_ms, format!("user-{offset}"), Kind::USER, |item| item.record.text = line.typed().into());
        }
        // One without a count is taken back with the message before it.
        let index = line.index().or_else(|| Some(self.prompts.last()?.0)).unwrap_or(0);
        self.prompts.push((index, self.out.items.len()));
        self.turn = Some(turn(offset));
        self.out.value.busy = true;
        if let Some(model) = line.update().get("_meta").and_then(|meta| text(meta, "modelId")) {
            self.out.value.model = Some(model.into());
        }
        self.push(offset, line.time_ms, format!("t{offset}:started"), Kind::TURN_STARTED, |_| {});
        if line.synthetic() {
            for (at, time_ms, words) in std::mem::take(&mut self.woken) {
                self.notice(at, time_ms, "", words);
            }
            return;
        }
        // Reported while a turn ran: that turn knew.
        self.woken.clear();
        if let Some(goal) = line.reminded() {
            return if !goal.is_empty() { self.notice(offset, line.time_ms, "", format!("Working on the goal: {goal}")) };
        }
        if self.out.value.title.is_none() && whole && self.prompts.len() == 1 {
            self.out.value.title = Some(words(line.chunk()).chars().take(100).collect());
        }
        self.push(offset, line.time_ms, format!("user-{offset}"), Kind::USER, |item| item.record.text = line.chunk().into());
    }

    fn rewound(&mut self, target: i64) {
        let mut cut = None;
        while let Some(&(index, before)) = self.prompts.last().filter(|(index, _)| *index >= target) {
            self.prompts.pop();
            // The turn it went on from lies before the page: everything here is taken back.
            cut = Some(if self.prompts.is_empty() && index > target { 0 } else { before });
        }
        // No message on the page at all: what is here belongs to one taken back.
        self.out.items.truncate(cut.unwrap_or(if self.prompts.is_empty() { 0 } else { self.out.items.len() }));
        self.turn = self.out.items.last().and_then(|(_, item)| item.record.turn.clone());
        self.stream = None;
        self.woken.clear();
        self.out.value.busy = false;
    }

    fn called(&mut self, offset: u64, line: &Line) {
        let update = line.update();
        let Some(id) = text(update, "toolCallId") else { return };
        let name = update.get("_meta").and_then(|meta| text(meta.get("x.ai/tool")?, "name")).or_else(|| text(update, "title")).unwrap_or("tool");
        let input = update.get("rawInput").cloned().unwrap_or(Json::Null);
        let plan = match name { "exit_plan_mode" => self.plan.clone(), "CreatePlan" => text(&input, "plan").map(str::to_owned), _ => None };
        if let Some(plan) = plan.filter(|plan| !plan.trim().is_empty()) {
            // What the review in Terminal shows, and chat's question about it is on.
            self.push(offset, line.time_ms, format!("plan-{offset}"), Kind::ASSISTANT, |item| item.record.text = plan);
        }
        self.edited(name, &input, line);
        let (tool, documents) = super::tools::project(name, &input);
        self.push(offset, line.time_ms, format!("tool-{id}"), Kind::TOOL, |item| {
            item.record.title = name.into();
            item.record.text = input.write_pretty(false);
            item.record.tool = Some(tool);
            (item.record.documents, item.diffs) = documents.into_iter().unzip();
        });
    }

    /// Keeps the plan's text through an edit of its file.
    fn edited(&mut self, name: &str, input: &Json, line: &Line) {
        let field = |key| text(input, key);
        let session = text(&line.params, "sessionId").unwrap_or_default();
        if !field("file_path").and_then(|path| path.strip_suffix("/plan.md")).is_some_and(|folder| !session.is_empty() && folder.ends_with(session)) {
            return;
        }
        match (name, field("old_string").unwrap_or_default()) {
            ("write", _) => self.plan = field("content").map(str::to_owned),
            ("search_replace", "") => self.plan = field("new_string").map(str::to_owned),
            ("search_replace", old) => if let (Some(plan), Some(new)) = (&mut self.plan, field("new_string")) {
                let all = input.get("replace_all") == Some(&Json::Bool(true));
                *plan = plan.replacen(old, new, if all { usize::MAX } else { 1 });
            },
            _ => {}
        }
    }

    /// Where the goal stands. Only a person's pause and Grok's own differ in Terminal; both end with `/goal resume`.
    fn goal(&mut self, offset: u64, update: &Json) {
        let number = |key| update.get(key).and_then(Json::number).and_then(|number| u64::try_from(number).ok());
        let status = match text(update, "status").unwrap_or_default() {
            "user_paused" | "back_off_paused" | "no_progress_paused" | "infra_paused" => "paused",
            "budget_limited" => "budgetLimited",
            status => status,
        };
        let objective = text(update, "objective").map(words).filter(|objective| !objective.is_empty() && status != "cleared");
        self.out.goal = Some(offset);
        self.out.value.goal = objective.map(|objective| Goal {
            objective,
            status: status.into(),
            tokens: number("tokens_used"),
            seconds: number("elapsed_ms").and_then(|ms| u32::try_from(ms / 1000).ok()),
            budget: number("token_budget").filter(|budget| *budget > 0),
        });
    }

    fn tool(&mut self, id: &str) -> Option<&mut chat::Item> {
        self.out.items.iter_mut().rev().map(|(_, item)| item)
            .find(|item| item.record.kind == Kind::TOOL && item.record.id.strip_prefix("tool-") == Some(id))
    }

    fn returned(&mut self, line: &Line) {
        let update = line.update();
        let failed = match text(update, "status") {
            Some("completed") => false,
            Some("failed") => true,
            _ => return,
        };
        let Some(item) = text(update, "toolCallId").and_then(|id| self.tool(id)) else { return };
        let (output, code) = result(update);
        if let Some(tool) = &mut item.record.tool {
            tool.failed = failed;
        }
        item.record.completed = true;
        item.record.exit_code = code.or(failed.then_some(1));
        item.output = output;
    }

    /// The whole checklist, after a call that may have named only some of its steps.
    fn planned(&mut self, update: &Json) {
        let Some(steps) = update.get("entries").filter(|steps| steps.list().is_some()) else { return };
        let input = Json::Object(vec![("todos".into(), steps.clone())]);
        if let Some((_, item)) = self.out.items.iter_mut().rev().find(|(_, item)| matches!(item.record.title.as_str(), "todo_write" | "TodoWrite")) {
            item.record.tool = Some(super::tools::project("todo_write", &input).0);
        }
    }

    fn ended(&mut self, offset: u64, line: &Line) {
        let update = line.update();
        match text(update, "stop_reason").unwrap_or("end_turn") {
            "end_turn" | "cancelled" => {}
            "error" => {
                let message = text(update, "agent_result").unwrap_or("The turn ended with an error.").to_owned();
                self.notice(offset, line.time_ms, crate::parts::chat::ERROR, message);
            }
            reason => self.notice(offset, line.time_ms, "", format!("Grok stopped: {}", reason.replace('_', " "))),
        }
        self.out.value.busy = false;
        self.push(offset, line.time_ms, format!("t{offset}:ended"), Kind::TURN_ENDED, |_| {});
    }

    fn started(&mut self, task: Task) {
        let tasks = &mut self.out.value.shells;
        tasks.retain(|known| known.id != task.id);
        tasks.push(task);
        if tasks.len() > RUNNING {
            tasks.remove(0);
        }
    }

    fn line(&mut self, offset: u64, line: &Line, whole: bool) {
        let update = line.update();
        // The model's window is only on the screen.
        if let Some(used) = line.tokens().and_then(|used| u32::try_from(used).ok()) {
            self.out.value.usage = Some(Usage { last: Some(used), ..Default::default() });
        }
        match line.kind() {
            "user_message_chunk" => self.message(offset, line, whole),
            "agent_message_chunk" => self.said(offset, line, Kind::ASSISTANT),
            "agent_thought_chunk" => self.said(offset, line, Kind::REASONING),
            "tool_call" => self.called(offset, line),
            "tool_call_update" => self.returned(line),
            "plan" => self.planned(update),
            "turn_completed" => self.ended(offset, line),
            "rewind_marker" => self.rewound(update.get("target_prompt_index").and_then(Json::number).unwrap_or(0)),
            "auto_compact_started" => self.out.value.compacting = true,
            "auto_compact_completed" => {
                self.out.value.compacting = false;
                self.notice(offset, line.time_ms, "", "Conversation compacted".into());
            }
            "auto_compact_failed" => {
                self.out.value.compacting = false;
                let why = text(update, "error").unwrap_or_default();
                self.notice(offset, line.time_ms, crate::parts::chat::ERROR, format!("Compaction failed: {why}"));
            }
            "auto_compact_cancelled" => self.out.value.compacting = false,
            "hook_annotation" => self.notice(offset, line.time_ms, "", text(update, "message").unwrap_or_default().into()),
            "task_backgrounded" => if let Some(task) = task(update, line.time_ms) { self.started(task) },
            "task_completed" => {
                if let Some(words) = report(line, &[]) {
                    self.woken.push((offset, line.time_ms, words));
                }
                let id = update.get("task_snapshot").and_then(|task| text(task, "task_id"));
                self.out.value.shells.retain(|task| Some(task.id.as_str()) != id);
            }
            // Cut to fit, it is not every task.
            "background_tasks" if update.get("truncated") != Some(&Json::Bool(true)) => {
                self.out.value.shells = update.get("tasks").and_then(Json::list).into_iter().flatten()
                    .filter(|row| text(row, "status") == Some("running")).filter_map(|row| task(row, None)).take(RUNNING).collect();
            }
            "goal_updated" => self.goal(offset, update),
            "subagent_spawned" => if let Some(id) = text(update, "subagent_id") {
                let agents = &mut self.out.value.subagents;
                agents.retain(|agent| agent.id != id);
                if agents.len() == RUNNING {
                    agents.remove(0);
                }
                agents.push(Agent {
                    id: id.into(),
                    kind: text(update, "subagent_type").filter(|kind| !kind.is_empty()).unwrap_or("agent").into(),
                    name: text(update, "description").map(words).filter(|name| !name.is_empty()),
                    tokens: None,
                    started_ms: line.time_ms.and_then(|ms| u64::try_from(ms).ok()),
                });
            },
            "subagent_finished" => {
                if let Some(words) = report(line, &self.out.value.subagents) {
                    self.woken.push((offset, line.time_ms, words));
                }
                let id = text(update, "subagent_id");
                self.out.value.subagents.retain(|agent| Some(agent.id.as_str()) != id);
            }
            _ => {}
        }
    }
}

/// The records of a page's lines. `turn`: the one its first line is in, when that opened before the page.
pub fn read<'a>(lines: impl Iterator<Item = (u64, &'a [u8])>, turn: Option<String>, stop: &AtomicBool) -> std::io::Result<Parsed> {
    let mut page = Page { out: Parsed::default(), turn, prompts: Vec::new(), stream: None, woken: Vec::new(), plan: None };
    let mut whole = None;
    for (offset, bytes) in lines {
        if stop.load(Ordering::Acquire) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let whole = *whole.get_or_insert(offset == 0);
        if let Some(line) = Line::parse(bytes) {
            page.line(offset, &line, whole);
        }
    }
    let mut out = page.out;
    out.visible = out.items.iter().filter(|(_, item)| !matches!(item.record.kind, Kind::TURN_STARTED | Kind::TURN_ENDED)).count();
    Ok(out)
}

#[cfg(test)]
#[path = "transcript.test.rs"]
mod tests;
