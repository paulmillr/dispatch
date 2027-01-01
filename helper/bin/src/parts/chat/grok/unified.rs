//! A Grok 2.0 conversation (the unified build, 2.0.31) as the log Grok 1.x writes of one (`transcript.rs`). 2.0 keeps none:
//! its `session.sqlite` has the newest state as records named by their SHA-256 (`agentKv:blob:<hash>`), and
//! `agentHost:sessionManifest` names the root. Records are protobuf without a published schema, observed here:
//! - the root: 1 each message the model was sent (JSON with a `role`), 4 the model's message whose tools still run (JSON), 5
//!   tokens used (1) and the window (2), 8 each turn, 32 the goal (3 its words, 6 milliseconds worked).
//! - a turn: 1 {1 the user's message, 2 each step, 17 {2 its outcome, 3 begun, 4 ended}, 1000 {5 {2 its outcome, 3
//!   why, 9 when}}}. Outcomes: 2 done and 4 stopped in the first, 1 done, 2 stopped and 3 an error in the second.
//! - the user's message: 1 its text, 2 its id, 5 that Grok wrote it, 25 when, 15 a background task it reports {1, 2, 8 call}.
//! - a step: 1 {1 a reply, 3 when}, 2 a tool {its number {1 input, 2 {its outcome}}, 57 call, 60 ended}, 3 {1 a thought}.
//!
//! The log only grows while the conversation does, as 1.x's: a step's text comes before the calls of its message, their
//! results after all of them, and a line has no time that is not known for good when it is first written. What a compaction
//! takes from the model's messages (a call's input) stays known while this helper runs.
use super::store::{Log, Store};
use crate::parts::files::source::{File, Io, Metadata};
use json::Json;
use messages::api::{ChatGoal as Goal, ChatUsage as Usage};
use state::Source;
use std::{collections::{BTreeMap, BTreeSet}, io, path::Path, sync::{Arc, atomic::{AtomicBool, Ordering}}};

/// The file a 2.0 conversation is in.
pub const NAME: &str = "session.sqlite";
/// Longest output of one tool kept.
const OUTPUT: usize = 1 << 20;
/// How often a read that the writer overtook is begun again.
const ATTEMPTS: usize = 8;

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("Grok's conversation cannot be read: {why}"))
}

/// Whether `path` is a conversation of Grok 2.0's.
pub fn owns(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == NAME)
}

// Protobuf, as far as these records need it.

#[derive(Clone, Copy, Debug)]
enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// A record's fields in order; None for bytes that are no record.
fn fields(bytes: &[u8]) -> Option<Vec<(u64, Field<'_>)>> {
    let (mut at, mut out) = (0, Vec::new());
    let number = |at: &mut usize| {
        let mut value = 0u64;
        for shift in 0..10 {
            let byte = *bytes.get(*at)?;
            *at += 1;
            value |= u64::from(byte & 127).checked_shl(shift * 7)?;
            if byte < 128 {
                return Some(value);
            }
        }
        None
    };
    while at < bytes.len() {
        let tag = number(&mut at)?;
        let take = |at: &mut usize, length: usize| {
            let part = bytes.get(*at..at.checked_add(length)?)?;
            *at += length;
            Some(part)
        };
        let field = match tag & 7 {
            0 => Field::Number(number(&mut at)?),
            1 => Field::Bytes(take(&mut at, 8)?),
            2 => { let length = usize::try_from(number(&mut at)?).ok()?; Field::Bytes(take(&mut at, length)?) }
            5 => Field::Bytes(take(&mut at, 4)?),
            _ => return None,
        };
        out.push((tag >> 3, field));
    }
    Some(out)
}

/// A record to look into: what is not there, or is of another kind, is absent.
#[derive(Clone, Default)]
struct Record<'a>(Vec<(u64, Field<'a>)>);
impl<'a> Record<'a> {
    fn read(bytes: &'a [u8]) -> Self {
        Self(fields(bytes).unwrap_or_default())
    }
    fn every(&self, number: u64) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.0.iter().filter_map(move |(field, value)| match value { Field::Bytes(bytes) if *field == number => Some(*bytes), _ => None })
    }
    fn bytes(&self, number: u64) -> Option<&'a [u8]> {
        self.every(number).next()
    }
    fn record(&self, number: u64) -> Record<'a> {
        self.bytes(number).map(Record::read).unwrap_or_default()
    }
    fn text(&self, number: u64) -> Option<&'a str> {
        std::str::from_utf8(self.bytes(number)?).ok()
    }
    fn number(&self, number: u64) -> Option<u64> {
        self.0.iter().find_map(|(field, value)| match value { Field::Number(value) if *field == number => Some(*value), _ => None })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
}
fn string(text: &str) -> Json {
    Json::Text(text.to_owned())
}
fn number(value: u64) -> Json {
    Json::Number(i64::try_from(value).unwrap_or(i64::MAX))
}

/// A tool's call as the model made it and, once it ended, what the model was told.
#[derive(Clone, Default)]
struct Call {
    /// The message it was made in: calls of one message run side by side.
    message: String,
    name: String,
    input: Option<Json>,
    result: Option<String>,
}

/// What is kept between reads of one conversation.
#[derive(Clone, Default)]
pub struct Memo {
    log: Log,
    /// The lines of turns that ended, by their place and record.
    turns: BTreeMap<(usize, String), Arc<Vec<u8>>>,
    calls: BTreeMap<String, Call>,
    /// The model's messages already looked through for calls.
    messages: BTreeSet<String>,
    last: Arc<Vec<u8>>,
    /// How often the log did not go on from the last one (a rewind).
    epoch: u64,
}

/// What a conversation's newest state says beside its log.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub goal: Option<Goal>,
    pub usage: Option<Usage>,
}

struct Lines<'a> {
    session: &'a str,
    out: Vec<u8>,
    /// The newest time told: when a call was made, whose own is another once it ended than while it ran.
    time_ms: Option<u64>,
    /// Tells one text from the next, which 1.x's log does by the model call they are of.
    texts: u64,
}

impl Lines<'_> {
    fn push(&mut self, time_ms: Option<u64>, update: Vec<(&str, Json)>) {
        self.texts += 1;
        self.time_ms = time_ms.or(self.time_ms);
        let mut line = Vec::new();
        if let Some(time) = time_ms.and_then(|ms| ms.checked_mul(1000)) {
            line.push(("timestamp_us", number(time)));
        }
        line.push(("params", object(vec![("sessionId", string(self.session)), ("update", object(update)),
            ("_meta", object(vec![("streamStartMs", number(self.texts))]))])));
        self.out.extend(object(line).write().into_bytes());
        self.out.push(b'\n');
    }
    fn text(&mut self, time_ms: Option<u64>, kind: &str, text: &str) {
        self.push(time_ms, vec![("sessionUpdate", string(kind)), ("content", object(vec![("type", string("text")), ("text", string(text))]))]);
    }
    fn message(&mut self, time_ms: Option<u64>, index: usize, text: &str, synthetic: bool) {
        self.push(time_ms, vec![("sessionUpdate", string("user_message_chunk")), ("content", object(vec![("type", string("text")), ("text", string(text))])),
            ("_meta", object(vec![("promptIndex", number(index as u64)), ("syntheticPrompt", Json::Bool(synthetic))]))]);
    }
}

/// The tools whose input is known from their own record too, for a call the model's messages no longer have.
fn recorded(kind: u64, tool: &Record) -> Option<(&'static str, Json)> {
    let input = tool.record(1);
    let of = |fields: &[(&'static str, u64)]| object(fields.iter().filter_map(|(key, field)| Some((*key, string(input.text(*field)?)))).collect());
    Some(match kind {
        1 => ("Shell", of(&[("command", 1), ("description", 15)])),
        3 => ("Delete", of(&[("path", 1)])),
        4 => ("Glob", of(&[("target_directory", 1), ("glob_pattern", 2)])),
        5 => ("Grep", of(&[("pattern", 1), ("path", 2)])),
        8 => ("Read", of(&[("path", 1)])),
        // A file written whole and an edit are one tool there; the edit's own words are not all kept.
        12 => ("Write", of(&[("path", 1), ("contents", 6)])),
        17 => ("CreatePlan", of(&[("plan", 1), ("overview", 3), ("name", 4)])),
        25 => ("SwitchMode", of(&[("target_mode_id", 1)])),
        _ => return None,
    })
}

struct Reading<'a> {
    session: &'a str,
    get: &'a dyn Fn(&str) -> io::Result<Vec<u8>>,
    stop: &'a AtomicBool,
}

impl Reading<'_> {
    /// A record a field names by its hash, or holds itself.
    fn record(&self, field: &[u8]) -> io::Result<Vec<u8>> {
        if field.len() == 32 { (self.get)(&hex(field)) } else { Ok(field.to_vec()) }
    }

    /// Takes the calls and results from one of the model's messages.
    fn message(text: &[u8], name: &str, calls: &mut BTreeMap<String, Call>) -> Vec<String> {
        let Some(root) = std::str::from_utf8(text).ok().and_then(|text| Json::parse(text).ok()) else { return Vec::new() };
        let mut made = Vec::new();
        for part in root.get("content").and_then(Json::list).into_iter().flatten() {
            let word = |key| part.get(key).and_then(Json::text);
            let Some(id) = word("toolCallId") else { continue };
            let call = calls.entry(id.to_owned()).or_default();
            if let Some(name) = word("toolName") {
                call.name = name.to_owned();
            }
            match word("type") {
                Some("tool-call") => {
                    (call.message, call.input) = (name.to_owned(), part.get("args").cloned());
                    made.push(id.to_owned());
                }
                Some("tool-result") => {
                    let mut result = part.get("result").map(|result| result.text().map_or_else(|| result.write(), str::to_owned)).unwrap_or_default();
                    if result.len() > OUTPUT {
                        result.truncate((0..=OUTPUT).rev().find(|at| result.is_char_boundary(*at)).unwrap_or(0));
                        result.push('…');
                    }
                    call.result = Some(result);
                }
                _ => {}
            }
        }
        made
    }

    fn called(lines: &mut Lines, id: &str, call: &Call) {
        let input = call.input.clone().unwrap_or(Json::Null);
        let word = |key| input.get(key).and_then(Json::text).unwrap_or_default().to_owned();
        // Its ordinary kind has 1.x's name, and every other agent's.
        let agent = (call.name == "Task").then(|| (if ["", "generalPurpose"].contains(&word("subagent_type").as_str()) { "general-purpose".into() } else { word("subagent_type") }, word("description")));
        lines.push(lines.time_ms, vec![("sessionUpdate", string("tool_call")), ("toolCallId", string(id)), ("title", string(&call.name)), ("rawInput", input)]);
        if let Some((kind, description)) = agent {
            lines.push(lines.time_ms, vec![("sessionUpdate", string("subagent_spawned")), ("subagent_id", string(id)),
                ("subagent_type", string(&kind)), ("description", string(&description))]);
        }
    }

    /// A tool's end: what it gave, and what it left running.
    fn returned(lines: &mut Lines, id: &str, call: &Call, kind: u64, tool: &Record, ended: Option<u64>) {
        let input = |key| call.input.as_ref().and_then(|input| input.get(key));
        let said = call.result.as_deref().unwrap_or_default();
        // 'exit: 0', then the output.
        let exit = said.strip_prefix("exit: ").map(|rest| rest.split_once('\n').unwrap_or((rest, ""))).and_then(|(code, output)| Some((code.trim().parse::<i64>().ok()?, output)));
        let background = call.name == "Shell" && said.starts_with("Background command started");
        let outcome = tool.record(2).0.first().map(|(outcome, _)| *outcome);
        let failed = exit.is_none() && !background && outcome.is_some_and(|outcome| outcome != 1);
        let mut update = vec![("sessionUpdate", string("tool_call_update")), ("toolCallId", string(id)),
            ("status", string(if failed { "failed" } else { "completed" })),
            ("content", Json::List(vec![object(vec![("content", object(vec![("type", string("text")), ("text", string(exit.map_or(said, |(_, output)| output)))]))])]))];
        if let Some((code, _)) = exit {
            update.push(("rawOutput", object(vec![("exit_code", Json::Number(code))])));
        }
        lines.push(ended, update);
        if kind == 9 {
            // The whole checklist, after a call that may have named only some of it.
            let steps = tool.record(2).record(1);
            let entries = steps.every(1).map(Record::read).map(|step| object(vec![("content", string(step.text(2).unwrap_or_default())),
                ("status", string(match step.number(3) { Some(3) => "completed", Some(2) => "in_progress", Some(4) => "cancelled", _ => "pending" }))])).collect::<Vec<_>>();
            if !entries.is_empty() {
                lines.push(ended, vec![("sessionUpdate", string("plan")), ("entries", Json::List(entries))]);
            }
        }
        if background {
            let mut task = vec![("sessionUpdate", string("task_backgrounded")), ("task_id", string(id))];
            task.extend(["command", "description"].into_iter().filter_map(|key| Some((key, input(key)?.clone()))));
            lines.push(ended, task);
        }
        if call.name == "Task" && input("run_in_background") != Some(&Json::Bool(true)) {
            lines.push(ended, vec![("sessionUpdate", string("subagent_finished")), ("subagent_id", string(id)),
                ("status", string(if failed { "failed" } else { "completed" }))]);
        }
    }

    /// The user's message, or what Grok began the turn with by itself.
    fn begun(lines: &mut Lines, index: usize, message: &Record, calls: &BTreeMap<String, Call>) {
        let (text, time) = (message.text(1).unwrap_or_default(), message.number(25));
        if let Some(goal) = text.strip_prefix("<system_notification source=\"goal\">") {
            let goal = goal.split_once("<objective>").and_then(|(_, rest)| rest.split_once("</objective>")).map_or("", |(goal, _)| goal);
            let goal = goal.split_whitespace().collect::<Vec<_>>().join(" ");
            return lines.message(time, index, &format!("<system-reminder>\nA goal has been set: {goal}"), false);
        }
        // Taken into the turn that ran, which then has no end of its own: this record goes on with it.
        if let Some(typed) = text.strip_prefix("The user sent a message while you were working:\n<user_query>\n").and_then(|rest| rest.split_once("\n</user_query>")) {
            return lines.push(time, vec![("sessionUpdate", string("user_message_chunk")), ("content", object(vec![("type", string("text")), ("text", string(typed.0))])),
                ("_meta", object(vec![("promptIndex", number(index as u64)), ("interjection", Json::Bool(true))]))]);
        }
        let task = message.record(15);
        if let Some(id) = task.text(8) {
            let mut snapshot = vec![("task_id", string(id)), ("description", string(task.text(1).unwrap_or_default()))];
            let code = text.split_once("(exit code: ").and_then(|(_, rest)| rest.split_once(')')?.0.parse::<i64>().ok());
            snapshot.extend(code.map(|code| ("exit_code", Json::Number(code))));
            if calls.get(id).is_some_and(|call| call.name == "Task") {
                lines.push(time, vec![("sessionUpdate", string("subagent_finished")), ("subagent_id", string(id)), ("status", string("completed"))]);
            } else {
                lines.push(time, vec![("sessionUpdate", string("task_completed")), ("task_snapshot", object(snapshot))]);
            }
        }
        // Its own message: the plan it builds once that is approved.
        let plan = message.text(2).is_some_and(|id| id.starts_with("plan-build-"));
        lines.message(time, index, text, plan || message.number(5) == Some(1));
        if plan {
            lines.push(time, vec![("sessionUpdate", string("hook_annotation")), ("message", string("Building the plan"))]);
        }
    }

    /// One turn's lines, and whether it ended. `pending`: the calls that still run, if it is the newest.
    fn turn(&self, index: usize, bytes: &[u8], calls: &BTreeMap<String, Call>, pending: &[String]) -> io::Result<(Vec<u8>, bool)> {
        let whole = Record::read(bytes);
        let turn = whole.record(1);
        let result = turn.record(1000).record(5);
        let mut lines = Lines { session: self.session, out: Vec::new(), time_ms: None, texts: (index as u64) << 24 };
        let message = turn.bytes(1).map(|message| self.record(message)).transpose()?.unwrap_or_default();
        Self::begun(&mut lines, index, &Record::read(&message), calls);

        let steps = turn.every(2).map(|step| self.record(step)).collect::<io::Result<Vec<_>>>()?;
        let steps = steps.iter().map(|step| Record::read(step)).collect::<Vec<_>>();
        /// A tool's step: its call, its number, its record and when it ended.
        fn tool<'a>(step: &Record<'a>) -> Option<(&'a str, u64, Record<'a>, Option<u64>)> {
            let tool = step.bytes(2).map(Record::read)?;
            let (kind, body) = tool.0.iter().find_map(|(field, value)| match value { Field::Bytes(bytes) if *field != 57 => Some((*field, Record::read(bytes))), _ => None })?;
            Some((tool.text(57)?, kind, body, tool.number(60)))
        }
        let known = |id: &str, kind: u64, body: &Record| calls.get(id).filter(|call| call.input.is_some()).cloned().unwrap_or_else(|| {
            let (name, input) = recorded(kind, body).unwrap_or(("Tool", Json::Null));
            Call { name: name.into(), input: Some(input), ..calls.get(id).cloned().unwrap_or_default() }
        });
        let (mut at, mut shown) = (0, BTreeSet::new());
        while let Some(step) = steps.get(at) {
            at += 1;
            if let Some((id, kind, body, ended)) = tool(step) {
                let call = known(id, kind, &body);
                let mut side = vec![(id, call, kind, body, ended)];
                // The calls of one message, all of them before the first result.
                while let Some((id, kind, body, ended)) = steps.get(at).and_then(tool) {
                    let call = known(id, kind, &body);
                    if call.message.is_empty() || call.message != side[0].1.message {
                        break;
                    }
                    side.push((id, call, kind, body, ended));
                    at += 1;
                }
                for (id, call, ..) in &side {
                    shown.insert((*id).to_owned());
                    Self::called(&mut lines, id, call);
                }
                for (id, call, kind, body, ended) in side.iter().filter(|(.., ended)| ended.is_some()) {
                    Self::returned(&mut lines, id, call, *kind, body, *ended);
                }
                continue;
            }
            for (field, kind) in [(1, "agent_message_chunk"), (3, "agent_thought_chunk")] {
                let said = step.record(field);
                if let Some(text) = said.text(1).filter(|text| !text.is_empty()) {
                    lines.text(said.number(3), kind, text);
                }
            }
        }
        let ended = match (turn.record(17), result.number(2)) {
            (_, Some(3)) => Some(("error", result.number(9))),
            (state, outcome) if state.number(4).is_some() || outcome.is_some() =>
                Some((if state.number(2) == Some(4) || outcome == Some(2) { "cancelled" } else { "end_turn" }, state.number(4).or(result.number(9)))),
            _ => None,
        };
        if let Some((reason, time)) = ended {
            let mut update = vec![("sessionUpdate", string("turn_completed")), ("stop_reason", string(reason))];
            // Why a turn was stopped is written after that it was: only an error comes with its words.
            if reason == "error" {
                update.push(("agent_result", string(result.text(3).unwrap_or("The turn ended with an error."))));
            }
            lines.push(time, update);
        } else {
            for id in pending.iter().filter(|id| !shown.contains(*id)) {
                if let Some(call) = calls.get(id) {
                    Self::called(&mut lines, id, call);
                }
            }
        }
        Ok((lines.out, ended.is_some()))
    }

    fn log(&self, root: &[u8], memo: &mut Memo) -> io::Result<(Vec<u8>, Facts)> {
        let root = Record::read(root);
        let pending = root.every(4).flat_map(|message| Self::message(message, "pending", &mut memo.calls)).collect::<Vec<_>>();
        let turns = root.every(8).map(hex).collect::<Vec<_>>();
        let (mut out, mut kept) = (Vec::new(), BTreeMap::new());
        for (index, name) in turns.iter().enumerate() {
            if self.stop.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let key = (index, name.clone());
            let lines = if let Some(lines) = memo.turns.get(&key) { lines.clone() } else {
                // A turn not seen yet: its calls are in the newest messages not looked through.
                for message in root.every(1).map(hex).collect::<Vec<_>>() {
                    if memo.messages.insert(message.clone()) {
                        Self::message(&(self.get)(&message)?, &message, &mut memo.calls);
                    }
                }
                let last = index + 1 == turns.len();
                let (lines, ended) = self.turn(index, &(self.get)(name)?, &memo.calls, if last { &pending } else { &[] })?;
                let lines = Arc::new(lines);
                if ended || !last {
                    kept.insert(key.clone(), lines.clone());
                }
                lines
            };
            if memo.turns.contains_key(&key) {
                kept.insert(key, lines.clone());
            }
            out.extend_from_slice(&lines);
        }
        memo.turns = kept;
        let (goal, usage) = (root.record(32), root.record(5));
        let count = |value: Option<u64>| value.and_then(|value| u32::try_from(value).ok());
        Ok((out, Facts {
            goal: goal.text(3).map(|objective| objective.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|objective| !objective.is_empty())
                .map(|objective| Goal { objective, status: "active".into(), seconds: count(goal.number(6).map(|ms| ms / 1000)), ..Default::default() }),
            usage: count(usage.number(1)).filter(|used| *used > 0).map(|used| Usage { last: Some(used), window: count(usage.number(2)).filter(|window| *window > 0), ..Default::default() }),
        }))
    }
}

/// The newest state of the database `file`, its log beside it, as `with` reads it, again when the writer overtook it.
/// Records are checked against their names.
fn state<T>(file: &dyn Source, log: Option<&dyn Source>, kept: &mut Log, mut with: impl FnMut(&[u8], &dyn Fn(&str) -> io::Result<Vec<u8>>) -> io::Result<T>) -> io::Result<T> {
    let mut failed = None;
    for _ in 0..ATTEMPTS {
        let mut read = || -> io::Result<(T, bool, Log)> {
            let store = Store::open(file, log, kept.clone())?;
            let (items, blobs) = (store.table("ItemTable")?, store.table("cursorDiskKV")?);
            let get = |name: &str| {
                let value = store.get(blobs, &format!("agentKv:blob:{name}"))?.ok_or_else(|| invalid("a record is missing"))?;
                if hex(&messages::sha256::hash(&value)) != name {
                    return Err(invalid("a record is not the one it is named for"));
                }
                Ok(value)
            };
            let manifest = store.get(items, "agentHost:sessionManifest")?;
            let root = manifest.and_then(|manifest| Json::parse(std::str::from_utf8(&manifest).ok()?).ok())
                .and_then(|manifest| Some(manifest.get("latestRootBlobIdHex")?.text()?.to_owned()));
            let root = root.map(|root| get(&root)).transpose()?.unwrap_or_default();
            let value = with(&root, &get)?;
            let (same, log) = store.unchanged()?;
            Ok((value, same, log))
        };
        match read() {
            Ok((value, same, log)) => {
                *kept = log;
                if same {
                    return Ok(value);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                *kept = Log::default();
                failed = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(failed.unwrap_or_else(|| io::Error::new(io::ErrorKind::WouldBlock, "busy: Grok is writing its conversation")))
}

/// The log of a conversation as a file to page through.
#[derive(Clone, Debug)]
pub struct Rendered {
    bytes: Arc<Vec<u8>>,
    metadata: Metadata,
}
impl Source for Rendered {
    fn length(&self) -> io::Result<u64> { Ok(self.bytes.len() as u64) }
    fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize> {
        let rest = usize::try_from(offset).ok().and_then(|at| self.bytes.get(at..)).unwrap_or_default();
        let length = rest.len().min(data.len());
        data[..length].copy_from_slice(&rest[..length]);
        Ok(length)
    }
}
impl File for Rendered {
    fn metadata(&self) -> io::Result<Metadata> { Ok(self.metadata.clone()) }
}

fn session(path: &Path) -> &str {
    path.parent().and_then(Path::file_name).and_then(|name| name.to_str()).unwrap_or_default()
}

/// Reads the conversation in the database at `path`.
pub fn open(source: &dyn Io, owner: (&str, u64), path: &Path, memo: &mut Memo, stop: &AtomicBool) -> io::Result<(Rendered, Facts)> {
    let file = source.open(owner, path)?;
    let log = match source.open(owner, &path.with_extension("sqlite-wal")) {
        Ok(log) => Some(log),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut kept = std::mem::take(&mut memo.log);
    let read = state(file.as_ref() as &dyn Source, log.as_deref().map(|log| log as &dyn Source), &mut kept,
        |root, get| Reading { session: session(path), get, stop }.log(root, memo));
    memo.log = kept;
    let (bytes, facts) = read?;
    if !bytes.starts_with(&memo.last) {
        memo.epoch += 1;
    }
    let bytes = if bytes == *memo.last { memo.last.clone() } else { Arc::new(bytes) };
    memo.last = bytes.clone();
    let origin = file.metadata()?;
    // At one length its content tells two apart, as a file's time does.
    let content = i128::from(u64::from_le_bytes(messages::sha256::hash(&bytes)[..8].try_into().map_err(|_| invalid("a hash"))?));
    let metadata = Metadata { regular: origin.regular, size: bytes.len() as u64, device: origin.device.wrapping_add(memo.epoch << 32), inode: origin.inode, modified: content, changed: content };
    Ok((Rendered { bytes, metadata }, facts))
}

/// As `open`, for a look from outside the transcript reader (discovery): the log itself and its facts.
pub fn read(path: &Path) -> io::Result<(Vec<u8>, Facts)> {
    let (file, log) = (std::fs::File::open(path)?, std::fs::File::open(path.with_extension("sqlite-wal")).ok());
    let mut memo = Memo::default();
    state(&file, log.as_ref().map(|log| log as &dyn Source), &mut Log::default(),
        |root, get| Reading { session: session(path), get, stop: &AtomicBool::new(false) }.log(root, &mut memo))
}

/// The tokens in the context of the conversation at `path`.
pub fn spent(path: &Path) -> Option<u64> {
    let (file, log) = (std::fs::File::open(path).ok()?, std::fs::File::open(path.with_extension("sqlite-wal")).ok());
    state(&file, log.as_ref().map(|log| log as &dyn Source), &mut Log::default(), |root, _| Ok(Record::read(root).record(5).number(1)))
        .ok().flatten().filter(|tokens| *tokens > 0)
}

/// One value of the daemon's own table beside the conversations (`agent-host/data.sqlite`).
pub fn item(path: &Path, key: &str) -> Option<Vec<u8>> {
    let (file, log) = (std::fs::File::open(path).ok()?, std::fs::File::open(path.with_extension("sqlite-wal")).ok());
    let store = Store::open(&file, log.as_ref().map(|log| log as &dyn Source), Log::default()).ok()?;
    let value = store.get(store.table("ItemTable").ok()?, key).ok()?;
    store.unchanged().ok()?.0.then_some(value)?
}

#[cfg(test)]
#[path = "unified.test.rs"]
mod tests;
