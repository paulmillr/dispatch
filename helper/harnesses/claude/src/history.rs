//! Claude's native JSONL projection, including invisible parent links.
use dispatch_helper_core::{
    api::*,
    json::{Data, Format, Json, Value},
    rpc::Lines,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(crate) fn text<'a>(v: Value<'a>, key: &str) -> Option<&'a str> {
    v.get(key)?.string()
}
/// Injected context and transcript-only compact summaries are never user turns
/// (upstream e076fd7 ClaudeTranscript.swift isUserTurn).
fn hidden(root: Value<'_>) -> bool {
    ["isMeta", "isCompactSummary"]
        .iter()
        .any(|key| root.get(key).and_then(|v| v.boolean()) == Some(true))
}
pub(crate) fn content(v: Option<Value<'_>>) -> String {
    let Some(v) = v else { return String::new() };
    if let Some(s) = v.string() {
        return s.into();
    }
    v.array()
        .into_iter()
        .flatten()
        .filter_map(|b| match text(b, "type") {
            Some("text") => text(b, "text"),
            Some("image") => Some("[Image]"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// What the user sent in a prompt's text: Claude Code 2.1.330 records some pastes (Dispatch
/// types a prompt as a bracketed paste) as `<pasted_content id="X">`, a line break, the pasted
/// text, a line break and `</pasted_content id="X">`, after an empty line; each such span is its
/// pasted text, and a text that had one loses its surrounding line breaks. Any other text comes
/// back unchanged.
pub(crate) fn unpasted(s: &str) -> String {
    const OPEN: &str = "<pasted_content id=\"";
    let (mut out, mut rest, mut found) = (String::new(), s, false);
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let span = after.find("\">\n").and_then(|end| {
            let id = &after[..end];
            let body = &after[end + 3..];
            let close = format!("\n</pasted_content id=\"{id}\">");
            let valid = !id.is_empty() && !id.contains(['"', '\n']);
            valid.then(|| body.find(&close).map(|inner| (&body[..inner], &body[inner + close.len()..]))).flatten()
        });
        let Some((pasted, tail)) = span else {
            out.push_str(&rest[..start + OPEN.len()]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..start]);
        out.push_str(pasted);
        (rest, found) = (tail, true);
    }
    out.push_str(rest);
    if found { out.trim_matches('\n').to_owned() } else { out }
}
/// A user prompt's text (`content`, pastes as their text: `unpasted`).
pub(crate) fn prompt(v: Option<Value<'_>>) -> String {
    unpasted(&content(v))
}
/// A user message's attachments beyond `shown` (its `prompt` text) for chat.attachments
/// clients (api::attachment::Attached): Claude records a pasted image path as an `[Image #n]`
/// placeholder in the text and the image's data as a block after it (`content` shows an
/// `[Image]` line); the text without those lines, an image per image block.
pub(crate) fn attached(v: Option<Value<'_>>, shown: &str) -> Option<Box<attachment::Attached>> {
    let blocks: Vec<_> = v?.array().into_iter().flatten().collect();
    let images: Vec<_> = blocks.iter().filter(|b| text(**b, "type") == Some("image")).map(|_| None).collect();
    if images.is_empty() {
        return attachment::attached(shown, None, images);
    }
    let body = blocks.iter().filter(|b| text(**b, "type") == Some("text")).filter_map(|b| text(*b, "text")).map(unpasted);
    attachment::attached(shown, Some(body.collect::<Vec<_>>().join("\n")), images)
}
pub(crate) fn error(code: &'static str, message: impl ToString) -> Error {
    Error {
        code,
        message: message.to_string(),
    }
}
pub(crate) fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

#[derive(Clone)]
pub struct Parser {
    session: String,
    lines: Lines,
    /// Bytes of an unfinished last line held by `lines` (an archive cursor ends before them).
    held: u64,
    turn: String,
    parents: BTreeMap<String, String>,
    order: VecDeque<String>,
    pending: VecDeque<(String, String, Vec<Record>, usize)>,
    bytes: usize,
    pub state: State,
    pub observed: Option<String>,
    /// Line uuid of the newest record behind `state.model`: a model call or a native /model switch.
    pub configured: Option<String>,
    /// Line uuid of the newest record that set the model or effort (`configured` or a native
    /// /effort switch); a picker choice (`Claude.chosen`) holds until it changes.
    pub changed: Option<String>,
    pub version: Option<String>,
    page: Option<(BTreeSet<String>, Option<String>)>,
    /// The newest Bash calls, oldest first: (call id, description, command, time_ms). A result
    /// that sends one to the background starts a shell (`state.shells`) with them.
    bash: VecDeque<(String, Option<String>, Option<String>, i64)>,
    /// Recent calls that stop a background task (`TaskStop`, earlier `KillShell`): call id → the task it names.
    stops: VecDeque<(String, Option<String>)>,
    /// Subagents the transcript says run, oldest first (`Launched`): `Claude::current` adds those no
    /// SubagentStart reached this helper for.
    pub launched: Vec<Launched>,
}

/// A subagent the transcript says runs: an Agent call (earlier Task) with no result yet (a foreground
/// agent), or one whose result launched it in the background (`toolUseResult.status` "async_launched",
/// naming its `agentId`) until its task notification or a successful stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launched {
    /// The call that started it.
    pub call: String,
    /// Its agent id, once its result named one.
    pub agent: Option<String>,
    /// The call's `subagent_type` ("general-purpose", Claude's default, when it names none; "agent"
    /// when the call lies before the page).
    pub kind: String,
    /// The call's `description`, else its result's.
    pub name: Option<String>,
    pub started_ms: Option<u64>,
}

/// Longest task name kept from a call, in characters (as `subagents::NAME`).
const AGENT_NAME: usize = 200;
/// Most agents the transcript keeps running at once; the oldest goes past it.
const AGENTS: usize = 64;
impl Parser {
    pub fn new(session: String) -> Self {
        Self {
            session,
            lines: Lines::recover(4_194_304),
            held: 0,
            turn: "history".into(),
            parents: BTreeMap::new(),
            order: VecDeque::new(),
            pending: VecDeque::new(),
            bytes: 0,
            state: State::default(),
            observed: None,
            configured: None,
            changed: None,
            version: None,
            page: None,
            bash: VecDeque::new(),
            stops: VecDeque::new(),
            launched: Vec::new(),
        }
    }
    /// A queued task notification (`queue-operation` enqueue, written when the task ends): its text.
    pub(crate) fn notification(root: Value<'_>) -> Option<&str> {
        (text(root, "type") == Some("queue-operation") && text(root, "operation") == Some("enqueue"))
            .then(|| text(root, "content"))
            .flatten()
            .filter(|s| s.contains("<task-notification>"))
    }
    /// A task notification ends every shell and background agent it names (`<task-id>`, an agent's
    /// also by its `<tool-use-id>`).
    fn notified(&mut self, s: &str) {
        if !s.contains("<task-notification>") || (self.state.shells.is_empty() && self.launched.is_empty()) {
            return;
        }
        for (open, close) in [("<task-id>", "</task-id>"), ("<tool-use-id>", "</tool-use-id>")] {
            let mut rest = s;
            while let Some((_, after)) = rest.split_once(open) {
                let Some((id, after)) = after.split_once(close) else { break };
                let id = id.trim();
                self.state.shells.retain(|shell| shell.id != id);
                self.launched.retain(|agent| agent.agent.as_deref() != Some(id) && agent.call != id);
                rest = after;
            }
        }
    }
    /// An Agent call (earlier Task): a foreground agent runs until its result.
    fn called(&mut self, call: &str, input: Option<Value<'_>>, time: i64) {
        if self.launched.iter().any(|agent| agent.call == call) {
            return;
        }
        let field = |key| input.and_then(|i| text(i, key)).map(str::trim).filter(|s| !s.is_empty());
        if self.launched.len() == AGENTS {
            self.launched.remove(0);
        }
        self.launched.push(Launched {
            call: call.into(),
            agent: None,
            kind: field("subagent_type").unwrap_or("general-purpose").into(),
            name: field("description").map(|s| s.chars().take(AGENT_NAME).collect()),
            started_ms: u64::try_from(time).ok().filter(|ms| *ms > 0),
        });
    }
    /// An Agent call's result: launched in the background (`async_launched`, naming its `agentId`, in
    /// `toolUseResult` or the result's text) it runs on under that id, else it ended. A launch whose
    /// call lies before the page runs from the result's time.
    fn agent_result(&mut self, root: Value<'_>, block: Value<'_>, call: &str, single: bool, time: i64) {
        let result = root.get("toolUseResult").filter(|_| single);
        let launched = result.and_then(|r| text(r, "status")) == Some("async_launched");
        let position = self.launched.iter().position(|a| a.call == call);
        // The result's text names the launch only for a call known to be an agent's.
        let output = position.map(|_| content(block.get("content"))).unwrap_or_default();
        let agent = result
            .filter(|_| launched)
            .and_then(|r| text(r, "agentId"))
            .map(str::to_owned)
            .or_else(|| {
                output
                    .contains("Async agent launched")
                    .then(|| output.lines().find_map(|l| l.trim().strip_prefix("agentId:")?.split_whitespace().next().map(str::to_owned)))
                    .flatten()
            })
            .filter(|id| !id.is_empty());
        match (agent, position) {
            (Some(id), Some(at)) => {
                let entry = &mut self.launched[at];
                entry.agent = Some(id);
                if entry.name.is_none() {
                    entry.name = result.and_then(|r| text(r, "description")).map(|s| s.trim().chars().take(AGENT_NAME).collect());
                }
            }
            (Some(id), None) => {
                if self.launched.iter().any(|a| a.agent.as_deref() == Some(id.as_str())) {
                    return;
                }
                if self.launched.len() == AGENTS {
                    self.launched.remove(0);
                }
                self.launched.push(Launched {
                    call: call.into(),
                    agent: Some(id),
                    kind: "agent".into(),
                    name: result.and_then(|r| text(r, "description")).map(|s| s.trim().chars().take(AGENT_NAME).collect()),
                    started_ms: u64::try_from(time).ok().filter(|ms| *ms > 0),
                });
            }
            (None, Some(at)) => {
                self.launched.remove(at);
            }
            (None, None) => {}
        }
    }
    /// A stop call's result (`TaskStop`, earlier `KillShell`): Claude queues no task notification for a shell it
    /// stops, so a successful stop ends the shell it names. A failed one (no such task, already ended) leaves it.
    fn stopped(&mut self, root: Value<'_>, call: &str, failed: bool) {
        let Some(at) = self.stops.iter().position(|(id, _)| id == call) else { return };
        let (_, named) = self.stops.remove(at).unwrap_or_default();
        if failed {
            return;
        }
        let result = root.get("toolUseResult");
        let task = result
            .and_then(|r| text(r, "task_id").or_else(|| text(r, "shell_id")))
            .map(str::to_owned)
            .or(named);
        if let Some(task) = task {
            self.state.shells.retain(|shell| shell.id != task.trim());
            self.launched.retain(|agent| agent.agent.as_deref() != Some(task.trim()));
        }
    }
    /// A Bash result naming a `backgroundTaskId` (run in the background, or sent there when it
    /// outran its timeout): a running shell, timed from its call.
    fn backgrounded(&mut self, root: Value<'_>, call: &str, time: i64) {
        let Some(task) = root.get("toolUseResult").and_then(|v| text(v, "backgroundTaskId")).filter(|s| !s.is_empty())
        else {
            return;
        };
        if self.state.shells.iter().any(|shell| shell.id == task) {
            return;
        }
        let (name, command, started) = self
            .bash
            .iter()
            .find(|(id, ..)| id == call)
            .map_or((None, None, time), |(_, name, command, time)| (name.clone(), command.clone(), *time));
        self.state.shells.push(Shell {
            id: task.into(),
            name,
            command,
            started_ms: u64::try_from(started).ok().filter(|ms| *ms > 0),
        });
    }
    /// c1654cc ClaudeTranscript.swift:174-178: a title record (Some), with its title if it has one.
    pub(crate) fn title(root: Value<'_>) -> Option<Option<String>> {
        let field = match text(root, "type") {
            Some("ai-title") => "aiTitle",
            Some("custom-title") => "customTitle",
            _ => return None,
        };
        Some(text(root, field).map(str::to_owned))
    }
    /// A model call: model, effort and the context of the call.
    fn configure(&mut self, root: Value<'_>, message: Value<'_>, id: &str) {
        if let Some(model) = text(message, "model").filter(|m| *m != "<synthetic>") {
            self.state.model = Some(model.into());
            self.state.effort = text(root, "effort").map(str::to_owned);
            self.configured = Some(id.into());
            self.changed = Some(id.into());
            // Context of the last model call; like pi no totals (a page sees part of the file).
            if let Some(usage) = message.get("usage") {
                let tokens = [
                    "input_tokens",
                    "cache_creation_input_tokens",
                    "cache_read_input_tokens",
                    "output_tokens",
                ]
                .iter()
                .filter_map(|key| usage.get(key).and_then(|v| v.unsigned()))
                .sum::<u64>();
                let last = Data::Object(vec![("total_tokens", Data::Unsigned(tokens))]);
                self.state.usage = dispatch_helper_core::wire::body::Encoded::value(&Data::Object(vec![(
                    "info",
                    Data::Object(vec![("last_token_usage", last)]),
                )]))
                .ok();
            }
        }
    }
    /// A line before an initial page (c1654cc TranscriptReader.swift:420-460, newest first): its
    /// title or model call fills what the page left unset. True once neither is missing.
    pub(crate) fn earlier(&mut self, line: &[u8]) -> bool {
        if let Ok(doc) = Json::parse(line)
            && let root = doc.root()
            && text(root, "sessionId") == Some(&self.session)
            && root.get("isSidechain").and_then(|v| v.boolean()) != Some(true)
        {
            if self.state.title.is_none() {
                self.state.title = Self::title(root).flatten();
            }
            if self.configured.is_none()
                && text(root, "type") == Some("assistant")
                && let (Some(message), Some(id)) = (root.get("message"), text(root, "uuid"))
                && text(message, "role") == Some("assistant")
            {
                self.configure(root, message, id);
            } else if self.configured.is_none()
                && let Some(id) = text(root, "uuid")
                && let Some(output) = Self::native_output(root)
                && let Some((model, effort)) = switched_model(&output)
            {
                self.state.model = Some(model);
                self.state.effort = effort;
                self.configured = Some(id.into());
            }
        }
        self.state.title.is_some() && self.configured.is_some()
    }
    pub(crate) fn context(&self, line: &[u8]) -> Option<(String, bool)> {
        let doc = Json::parse(line).ok()?;
        let root = doc.root();
        if text(root, "sessionId") != Some(&self.session)
            || root.get("isSidechain").and_then(|v| v.boolean()) == Some(true)
        {
            return None;
        }
        let own = Self::user(root);
        let result = text(root, "type") == Some("user")
            && root
                .get("message")
                .and_then(|v| v.get("content"))
                .and_then(|v| v.array())
                .is_some_and(|mut a| a.any(|v| text(v, "type") == Some("tool_result")));
        if own {
            Some((
                text(root, "promptId")
                    .or_else(|| text(root, "uuid"))?
                    .into(),
                true,
            ))
        } else if result {
            Some((text(root, "promptId")?.into(), false))
        } else {
            None
        }
    }
    pub fn page(&mut self, lines: &[Vec<u8>], context: Option<String>) {
        self.lines = Lines::recover(4_194_304);
        self.held = 0;
        self.pending.clear();
        self.bytes = 0;
        self.turn = context.clone().unwrap_or_else(|| "history".into());
        let ids = lines
            .iter()
            .filter_map(|b| Json::parse(b).ok())
            .filter_map(|v| text(v.root(), "uuid").map(str::to_owned))
            .collect();
        self.page = Some((ids, context));
    }
    pub fn held(&self) -> u64 {
        self.held
    }
    pub fn finish(&mut self) {
        self.page = None
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Record>, Error> {
        let mut out = Vec::new();
        let mut lines = Vec::new();
        self.lines
            .feed(bytes, |line| {
                lines.push(line.to_vec());
                Ok(())
            })
            .map_err(|failure| {
                error(
                    "transcript",
                    format!("Transcript framing failed: {failure:?}"),
                )
            })?;
        self.held = match bytes.iter().rposition(|b| *b == b'\n') {
            Some(end) => (bytes.len() - end - 1) as u64,
            None => self.held + bytes.len() as u64,
        };
        for line in lines {
            let Ok(doc) = Json::parse(&line) else {
                continue;
            };
            let root = doc.root();
            if root.get("isSidechain").and_then(|v| v.boolean()) == Some(true) {
                continue;
            }
            let Some(session) = text(root, "sessionId") else {
                continue;
            };
            if !uuid(session) || text(root, "type").is_none() {
                continue;
            }
            if session != self.session {
                self.pending.clear();
                self.bytes = 0;
                return Err(error(
                    "session",
                    "Transcript belongs to another Claude session",
                ));
            }
            // e076fd7 ClaudeTranscript.swift parse(): the first typed record binds the session; the
            // version comes from the first record carrying one (titles excluded).
            if self.observed.is_none() {
                self.observed = Some(session.into());
                self.version = text(root, "version").map(str::to_owned);
            }
            // c1654cc ClaudeTranscript.swift:174-178 + ChatCoordinator.swift:1089: title records
            // carry no uuid; the latest one names the session.
            if let Some(title) = Self::title(root) {
                self.state.title = title.or(self.state.title.take());
                continue;
            }
            if self.version.is_none() {
                self.version = text(root, "version").map(str::to_owned);
            }
            // Queued the moment its task ends; the notice handing it to the model can come much later.
            if let Some(notification) = Self::notification(root) {
                self.notified(notification);
                continue;
            }
            let Some(id) = text(root, "uuid") else {
                continue;
            };
            let parent = text(root, "parentUuid");
            let records = self.parse(root, id);
            let turn = if Self::user(root) {
                Some(text(root, "promptId").unwrap_or(id).to_owned())
            } else {
                parent
                    .and_then(|p| self.parents.get(p).cloned())
                    .or_else(|| parent.is_none().then(|| self.turn.clone()))
                    .or_else(|| {
                        self.page.as_ref().and_then(|(ids, context)| {
                            parent.filter(|p| !ids.contains(*p)).and(context.clone())
                        })
                    })
            };
            if let Some(turn) = turn {
                self.route(id, &turn, records, &mut out)
            } else if let Some(parent) = parent {
                if self.pending.len() == 400 || line.len() > 4_194_304 - self.bytes {
                    return Err(error(
                        "limit",
                        "Claude parent chain exceeds its native bound",
                    ));
                }
                self.bytes += line.len();
                self.pending
                    .push_back((id.into(), parent.into(), records, line.len()));
            }
            for _ in 0..self.pending.len() {
                let Some(index) = self
                    .pending
                    .iter()
                    .position(|(_, parent, _, _)| self.parents.contains_key(parent))
                else {
                    break;
                };
                let (id, parent, records, size) = self.pending.remove(index).unwrap();
                self.bytes -= size;
                let turn = self.parents[&parent].clone();
                self.route(&id, &turn, records, &mut out);
            }
        }
        Ok(out)
    }
    fn route(&mut self, id: &str, turn: &str, records: Vec<Record>, out: &mut Vec<Record>) {
        if !self.parents.contains_key(id) {
            self.order.push_back(id.into())
        }
        self.parents.insert(id.into(), turn.into());
        if self.order.len() > 8192 {
            for _ in 0..4096 {
                self.parents.remove(&self.order.pop_front().unwrap());
            }
        }
        for record in records {
            // Tool records also map to their turn (ids "tool-<call>" never equal a line uuid),
            // so a live hook can name the turn of its tool card (Interaction.turn).
            if record.kind == RecordKind::Tool && !self.parents.contains_key(&record.id) {
                self.order.push_back(record.id.clone());
                self.parents.insert(record.id.clone(), turn.into());
            }
            out.push(Record {
                turn: Some(turn.into()),
                ..record
            });
        }
    }
    /// The turn a routed tool record belongs to.
    pub fn turn_of(&self, record: &str) -> Option<String> {
        self.parents.get(record).cloned()
    }
    fn user(root: Value<'_>) -> bool {
        let Some(message) = root.get("message") else {
            return false;
        };
        let body = prompt(message.get("content"));
        text(root, "type") == Some("user")
            && text(message, "role") == Some("user")
            && !hidden(root)
            && !message
                .get("content")
                .and_then(|v| v.array())
                .into_iter()
                .flatten()
                .any(|b| text(b, "type") == Some("tool_result"))
            && !body.is_empty()
            && !Self::command(root, &body)
            && !Self::interrupted(&body)
    }
    fn command(root: Value<'_>, s: &str) -> bool {
        root.get("promptSource").is_none()
            && root.get("origin").is_none()
            && (s.starts_with("<command-name>")
                && s.contains("</command-name>")
                && s.contains("<command-message>")
                || s.starts_with("<local-command-stdout>")
                    && s.ends_with("</local-command-stdout>")
                // Claude 2.1.285 also records /compact itself as bare text (upstream e076fd7).
                || s == "/compact"
                || s.starts_with("/compact "))
    }
    /// What a native command printed, without terminal styling (e076fd7 ClaudeTranscript.swift
    /// commandOutput: the first `<local-command-stdout>` element, `ESC[…letter` removed, trimmed).
    fn output(id: &str, s: &str, record: Record) -> Option<Record> {
        let (_, tail) = s.split_once("<local-command-stdout>")?;
        let (raw, _) = tail.split_once("</local-command-stdout>")?;
        let mut text = String::new();
        let mut rest = raw;
        for _ in 0..raw.len() {
            let Some(at) = rest.find("\u{1b}[") else {
                break;
            };
            let after = &rest[at + 2..];
            let params = after
                .find(|c: char| !c.is_ascii_digit() && c != ';' && c != '?')
                .unwrap_or(after.len());
            let styled = after[params..].starts_with(|c: char| c.is_ascii_alphabetic());
            let end = if styled { at + 2 + params + 1 } else { at + 2 };
            text.push_str(&rest[..if styled { at } else { end }]);
            rest = &rest[end..];
        }
        text.push_str(rest);
        Some(Record {
            id: format!("{id}:output"),
            kind: RecordKind::Output,
            text: text.trim().into(),
            ..record
        })
    }
    /// A model-turn command (e.g. /init) typed by a human records its markup with no typed
    /// source; show it as entered. Upstream e076fd7 ClaudeTranscript.swift commandInput.
    fn input(root: Value<'_>, s: &str) -> Option<String> {
        if root.get("promptSource").is_some()
            || root.get("origin").and_then(|v| text(v, "kind")) != Some("human")
        {
            return None;
        }
        let mut fields = BTreeMap::new();
        let mut rest = s;
        loop {
            let trimmed = rest.trim_start();
            if trimmed.is_empty() {
                break;
            }
            let tag = ["command-name", "command-message", "command-args"]
                .into_iter()
                .find(|tag| trimmed.starts_with(&format!("<{tag}>")))?;
            let close = format!("</{tag}>");
            let end = trimmed.find(&close)?;
            if fields.insert(tag, &trimmed[tag.len() + 2..end]).is_some() {
                return None;
            }
            rest = &trimmed[end + close.len()..];
        }
        let name = fields.get("command-name").filter(|n| n.starts_with('/'))?;
        fields.get("command-message")?;
        let arguments = fields.get("command-args").map_or("", |a| a.trim());
        Some(if arguments.is_empty() {
            (*name).to_owned()
        } else {
            format!("{name} {arguments}")
        })
    }
    /// A native /model or /effort switch. Claude records it only as command output, and the next
    /// model call (the reply) may be far off, so without this a switch in Terminal, or one in a
    /// fresh session, never reached the chat.
    fn switch(&mut self, output: &str, id: &str) {
        if let Some((model, effort)) = switched_model(output) {
            self.state.model = Some(model);
            self.state.effort = effort;
            self.configured = Some(id.into());
            self.changed = Some(id.into());
        } else if let Some(effort) = switched_effort(output) {
            self.state.effort = Some(effort);
            self.changed = Some(id.into());
        }
    }
    /// The plain output of a native command record (either of Claude's two record shapes).
    fn native_output(root: Value<'_>) -> Option<String> {
        let body = match text(root, "type") {
            Some("system") if text(root, "subtype") == Some("local_command") => {
                text(root, "content")?.to_owned()
            }
            Some("user") => content(root.get("message")?.get("content")),
            _ => return None,
        };
        Self::command(root, &body).then_some(())?;
        Self::output("", &body, Record::default()).map(|r| r.text)
    }
    fn interrupted(s: &str) -> bool {
        [
            "[Request interrupted by user]",
            "[Request interrupted by user for tool use]",
        ]
        .contains(&s)
    }
    pub(crate) fn parse(&mut self, root: Value<'_>, id: &str) -> Vec<Record> {
        let mut out = Vec::new();
        let record = Record {
            time_ms: Some(time(text(root, "timestamp").unwrap_or(""))),
            ..Record::default()
        };
        let ended = || Record {
            id: format!("{id}:ended"),
            kind: RecordKind::TurnEnded,
            ..record.clone()
        };
        let kind = text(root, "type");
        // c1654cc ClaudeTranscript.swift:183-185; ChatCoordinator.swift:1131-1132 names the notice.
        if kind == Some("system") {
            match text(root, "subtype") {
                Some("turn_duration") => {
                    self.state.busy = false;
                    out.push(ended());
                }
                Some("compact_boundary") => out.push(Record {
                    id: format!("{id}:compacted"),
                    kind: RecordKind::Notice,
                    text: "Conversation compacted".into(),
                    ..record
                }),
                Some("local_command") => {
                    let output = Self::output(id, text(root, "content").unwrap_or(""), record);
                    if let Some(output) = &output {
                        self.switch(&output.text, id);
                    }
                    out.extend(output)
                }
                _ => {}
            }
            return out;
        }
        // A message the user sent while Claude worked: Claude absorbs it into the running turn
        // and records only this attachment, never a user line. Task notifications and subagent
        // hand-backs are queued the same way but aren't the user's.
        if kind == Some("attachment") {
            if let Some(queued) = root.get("attachment")
                && text(queued, "type") == Some("queued_command")
            {
                self.notified(&prompt(queued.get("prompt")));
            }
            if let Some(queued) = root.get("attachment")
                && text(queued, "type") == Some("queued_command")
                && text(queued, "commandMode") == Some("prompt")
                && queued.get("origin").and_then(|v| text(v, "kind")) == Some("human")
                && let body = prompt(queued.get("prompt"))
                && !body.trim().is_empty()
            {
                out.push(Record {
                    id: format!("user-{id}"),
                    kind: RecordKind::User,
                    attached: attached(queued.get("prompt"), &body),
                    text: body,
                    ..record
                });
            }
            return out;
        }
        let Some(message) = root.get("message") else {
            return out;
        };
        let blocks = message
            .get("content")
            .and_then(|v| v.array())
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        if kind == Some("user") && text(message, "role") == Some("user") {
            let results = blocks
                .iter()
                .filter(|b| text(**b, "type") == Some("tool_result"))
                .collect::<Vec<_>>();
            for block in &results {
                if let Some(call) = text(**block, "tool_use_id") {
                    let exit = root
                        .get("toolUseResult")
                        .and_then(|v| v.get("exitCode"))
                        .and_then(|v| v.signed())
                        .map(|v| v as i32)
                        .or_else(|| {
                            (block.get("is_error").and_then(|v| v.boolean()) == Some(true))
                                .then_some(1)
                        });
                    if results.len() == 1 {
                        self.backgrounded(root, call, record.time_ms.unwrap_or(0));
                    }
                    self.agent_result(root, **block, call, results.len() == 1, record.time_ms.unwrap_or(0));
                    let failed = block.get("is_error").and_then(|v| v.boolean()) == Some(true);
                    self.stopped(root, call, failed);
                    out.push(Record {
                        id: format!("tool-{call}"),
                        kind: RecordKind::Tool,
                        output: content(block.get("content")),
                        completed: true,
                        exit_code: exit,
                        ..record.clone()
                    });
                }
            }
            let body = prompt(message.get("content"));
            if !results.is_empty() || hidden(root) || body.is_empty() {
                return out;
            }
            if Self::command(root, &body) {
                let output = Self::output(id, &body, record);
                if let Some(output) = &output {
                    self.switch(&output.text, id);
                }
                out.extend(output);
                return out;
            }
            if Self::interrupted(&body) {
                self.state.busy = false;
                out.push(Record {
                    id: format!("{id}:interrupted"),
                    ..ended()
                });
                return out;
            }
            self.turn = text(root, "promptId").unwrap_or(id).into();
            self.state.busy = true;
            out.push(Record {
                id: format!("{id}:started"),
                kind: RecordKind::TurnStarted,
                ..record.clone()
            });
            let notice = text(root, "promptSource") == Some("system")
                || root.get("origin").and_then(|v| text(v, "kind")) == Some("task-notification");
            if notice {
                self.notified(&body);
            }
            let input = (!notice).then(|| Self::input(root, &body)).flatten();
            let attached = if notice || input.is_some() { None } else { attached(message.get("content"), &body) };
            out.push(Record {
                id: format!("{}-{id}", if notice { "notice" } else { "user" }),
                kind: if notice {
                    RecordKind::Notice
                } else {
                    RecordKind::User
                },
                text: if notice {
                    notice_text(&body)
                } else {
                    input.unwrap_or(body)
                },
                attached,
                ..record.clone()
            });
        } else if kind == Some("assistant") && text(message, "role") == Some("assistant") {
            self.configure(root, message, id);
            for (i, b) in blocks.iter().enumerate() {
                match text(*b, "type") {
                    Some("text" | "thinking") => {
                        let thinking = text(*b, "type") == Some("thinking");
                        if let Some(s) = text(*b, if thinking { "thinking" } else { "text" })
                            .filter(|s| !s.is_empty())
                        {
                            out.push(Record {
                                id: format!("claude-{id}-{i}"),
                                kind: if thinking {
                                    RecordKind::Reasoning
                                } else {
                                    RecordKind::Assistant
                                },
                                text: s.into(),
                                title: if thinking {
                                    "Thinking".into()
                                } else {
                                    String::new()
                                },
                                inline_reasoning: thinking,
                                ..record.clone()
                            });
                        }
                    }
                    Some("tool_use") => {
                        if let (Some(call), Some(name)) = (text(*b, "id"), text(*b, "name")) {
                            if name == "Bash"
                                && let Some(input) = b.get("input")
                            {
                                let field = |key| text(input, key).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                                if self.bash.len() == 64 {
                                    self.bash.pop_front();
                                }
                                let time = record.time_ms.unwrap_or(0);
                                self.bash.push_back((call.into(), field("description"), field("command"), time));
                            }
                            if matches!(name, "Agent" | "Task") {
                                self.called(call, b.get("input"), record.time_ms.unwrap_or(0));
                            }
                            if matches!(name, "TaskStop" | "KillShell" | "KillBash") {
                                let input = b.get("input");
                                let task = ["task_id", "shell_id", "bash_id"]
                                    .iter()
                                    .find_map(|key| input.and_then(|i| text(i, key)))
                                    .map(str::to_owned);
                                if self.stops.len() == 16 {
                                    self.stops.pop_front();
                                }
                                self.stops.push_back((call.into(), task));
                            }
                            let body = b
                                .get("input")
                                .and_then(|v| v.write_with(Format::PrettySorted).ok())
                                .and_then(|v| String::from_utf8(v).ok())
                                .unwrap_or_default();
                            let (tool, documents) = b
                                .get("input")
                                .map(|input| crate::tools::project(name, input, text(root, "cwd")))
                                .map(|(tool, documents)| (Some(tool), documents))
                                .unwrap_or_default();
                            out.push(Record {
                                id: format!("tool-{call}"),
                                kind: RecordKind::Tool,
                                text: body,
                                title: name.into(),
                                tool,
                                documents,
                                ..record.clone()
                            });
                        }
                    }
                    _ => {}
                }
            }
            if ["end_turn", "max_tokens", "stop_sequence", "refusal"]
                .contains(&text(message, "stop_reason").unwrap_or(""))
                && blocks.iter().any(|b| text(*b, "type") == Some("text"))
            {
                self.state.busy = false;
                out.push(ended())
            }
        }
        out
    }
}
/// Claude 2.1.302's /model output: "Set model to `Sonnet 5.5` for this session only", "… `Opus 5.5
/// (default)` and saved as your default for new sessions", "… with `low` effort" when the menu
/// changed the effort too. Without that suffix the effort is the new model's default.
pub(crate) fn switched_model(s: &str) -> Option<(String, Option<String>)> {
    let (name, tail) = s.strip_prefix("Set model to `")?.split_once('`')?;
    let name = name.split_once(" (").map_or(name, |(name, _)| name).trim();
    if name.is_empty() {
        return None;
    }
    let model = crate::menu::model(name).unwrap_or_else(|| name.to_owned());
    let effort = tail
        .lines()
        .next()
        .and_then(|line| line.rsplit_once(" with `"))
        .and_then(|(_, level)| level.strip_suffix("` effort"))
        .filter(|level| !level.is_empty() && level.bytes().all(|b| b.is_ascii_lowercase()));
    Some((model, effort.map(str::to_owned)))
}
/// /effort's output: "Set effort level to high (this session only): …", "… xhigh (saved as your
/// default for new sessions): …".
pub(crate) fn switched_effort(s: &str) -> Option<String> {
    let rest = s.strip_prefix("Set effort level to ")?;
    let (level, after) = rest.split_at(rest.find(|c: char| !c.is_ascii_lowercase()).unwrap_or(rest.len()));
    (!level.is_empty() && (after.is_empty() || after.starts_with([' ', ':', '\n']))).then(|| level.to_owned())
}
fn notice_text(s: &str) -> String {
    if !s.starts_with("<task-notification>") {
        return s.into();
    }
    let field = |name: &str| {
        s.split_once(&format!("<{name}>"))?
            .1
            .split_once(&format!("</{name}>"))
            .map(|(s, _)| s.trim())
            .filter(|s| !s.is_empty())
    };
    field("summary")
        .map(str::to_owned)
        .or_else(|| field("status").map(|s| format!("Background task {s}")))
        .unwrap_or_else(|| "Background task finished".into())
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}
fn time(s: &str) -> i64 {
    // ISO8601 timestamps emitted by Claude, measured in UTC milliseconds.
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let Some((y, m, d, h, min, sec)) = n(0..4)
        .zip(n(5..7))
        .zip(n(8..10))
        .zip(n(11..13))
        .zip(n(14..16))
        .zip(n(17..19))
        .map(|(((((y, m), d), h), min), sec)| (y, m, d, h, min, sec))
    else {
        return 0;
    };
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let year = y - era * 400;
    let days = era * 146097 + year * 365 + year / 4 - year / 100
        + (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5
        + d
        - 1
        - 719468;
    let fraction = s
        .get(19..)
        .and_then(|s| s.strip_prefix('.'))
        .map(|s| {
            s.bytes()
                .take_while(u8::is_ascii_digit)
                .take(3)
                .fold((0, 0), |(v, n), b| (v * 10 + i64::from(b - b'0'), n + 1))
        })
        .unwrap_or((0, 3));
    (days * 86400 + h * 3600 + min * 60 + sec) * 1000 + fraction.0 * 10i64.pow(3 - fraction.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "6f3a01d7-99c2-420c-81b7-ddec079513d8";

    /// Claude 2.1.302 records a native command's output as a user line.
    fn output(uuid: &str, text: &str) -> String {
        format!(
            r#"{{"parentUuid":null,"isSidechain":false,"type":"user","message":{{"role":"user","content":"<local-command-stdout>{text}</local-command-stdout>"}},"uuid":"{uuid}","timestamp":"2026-10-20T12:29:47.561Z","sessionId":"{SESSION}","version":"2.1.302"}}"#
        ) + "\n"
    }

    fn assistant(uuid: &str, model: &str) -> String {
        format!(
            r#"{{"parentUuid":null,"isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"{model}","content":[{{"type":"text","text":"hi"}}],"stop_reason":"end_turn"}},"uuid":"{uuid}","timestamp":"2026-10-20T12:30:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n"
    }

    #[test]
    fn a_terminal_model_switch_sets_the_model_before_any_reply() {
        let mut parser = Parser::new(SESSION.into());
        let records = parser
            .feed(output("u1", "Set model to `Sonnet 5.5` for this session only").as_bytes())
            .unwrap();
        assert!(records.iter().all(|r| r.kind == RecordKind::Output));
        assert_eq!(parser.state.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(parser.state.effort, None);
        assert_eq!(parser.configured.as_deref(), Some("u1"));
        assert_eq!(parser.changed.as_deref(), Some("u1"));
    }

    #[test]
    fn a_switch_after_a_reply_replaces_its_model_and_effort() {
        let mut parser = Parser::new(SESSION.into());
        parser.feed(assistant("a1", "claude-opus-5-5").as_bytes()).unwrap();
        parser
            .feed(output("u1", "Set model to `Fable 5.1` for this session only with `xhigh` effort").as_bytes())
            .unwrap();
        assert_eq!(parser.state.model.as_deref(), Some("claude-fable-5-1"));
        assert_eq!(parser.state.effort.as_deref(), Some("xhigh"));
        parser
            .feed(output("u2", "Set model to `Opus 5.5 (default)` and saved as your default for new sessions").as_bytes())
            .unwrap();
        assert_eq!(parser.state.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(parser.state.effort, None);
    }

    #[test]
    fn an_effort_switch_keeps_the_model() {
        let mut parser = Parser::new(SESSION.into());
        parser.feed(assistant("a1", "claude-opus-5-5").as_bytes()).unwrap();
        parser
            .feed(
                output(
                    "u1",
                    "Set effort level to high (this session only): Comprehensive implementation with extensive testing and documentation",
                )
                .as_bytes(),
            )
            .unwrap();
        assert_eq!(parser.state.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(parser.state.effort.as_deref(), Some("high"));
        assert_eq!(parser.configured.as_deref(), Some("a1"));
        assert_eq!(parser.changed.as_deref(), Some("u1"));
    }

    #[test]
    fn older_system_command_records_switch_too_and_kept_models_do_not() {
        let mut parser = Parser::new(SESSION.into());
        let system = |uuid: &str, text: &str| {
            format!(
                r#"{{"parentUuid":null,"isSidechain":false,"type":"system","subtype":"local_command","content":"<local-command-stdout>{text}</local-command-stdout>","uuid":"{uuid}","timestamp":"2026-10-04T13:49:03.452Z","sessionId":"{SESSION}","version":"2.1.287"}}"#
            ) + "\n"
        };
        parser
            .feed(system("s1", "Set model to `Opus 5.5` for this session only with `medium` effort").as_bytes())
            .unwrap();
        parser.feed(system("s2", "Kept model as `Fable 5.1`").as_bytes()).unwrap();
        assert_eq!(parser.state.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(parser.state.effort.as_deref(), Some("medium"));
        assert_eq!(parser.changed.as_deref(), Some("s1"));
    }

    #[test]
    fn an_initial_page_reads_an_earlier_switch_back() {
        let mut parser = Parser::new(SESSION.into());
        assert!(!parser.earlier(output("u1", "Set model to `Haiku 5.5` for this session only with `low` effort").trim_end().as_bytes()));
        assert_eq!(parser.state.model.as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(parser.state.effort.as_deref(), Some("low"));
        // An older model call no longer applies.
        parser.earlier(assistant("a0", "claude-opus-5-5").trim_end().as_bytes());
        assert_eq!(parser.state.model.as_deref(), Some("claude-haiku-5-5"));
    }

    #[test]
    fn switch_outputs() {
        assert_eq!(switched_model("Set model to `my-gateway-model` for this session only"), Some(("my-gateway-model".into(), None)));
        assert_eq!(switched_model("Set model to `Opus 5.5 (1M context)` for this session only"), Some(("claude-opus-5-5".into(), None)));
        // Claude 2.1.28x's styled form names no single model.
        assert_eq!(switched_model("Set model to Default (Opus 5.5 · Best for everyday, complex tasks)"), None);
        assert_eq!(switched_effort("Set effort level to xhigh (saved as your default for new sessions): Deeper"), Some("xhigh".into()));
        assert_eq!(switched_effort("Set effort level to max"), Some("max".into()));
        assert_eq!(switched_effort("Set effort level to "), None);
        assert_eq!(switched_effort("Set effort level to High"), None);
    }

    /// Claude 2.1.302's user line for pasted image paths and text (verified against the loopback
    /// fixture): the text with `[Image #n]` placeholders, then the images' data.
    fn pasted(uuid: &str, text: &str, images: usize) -> String {
        let image = r#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}"#;
        let quoted = text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
        let mut content = vec![format!(r#"{{"type":"text","text":"{quoted}"}}"#)];
        content.extend(std::iter::repeat_n(image.to_owned(), images));
        format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{}]}},"imagePasteIds":[1,2],"origin":{{"kind":"human"}},"promptSource":"typed","uuid":"{uuid}","timestamp":"2026-10-22T10:00:00.000Z","sessionId":"{SESSION}"}}"#,
            content.join(",")
        ) + "\n"
    }

    /// A user record as a chat.attachments client sees it (core attachments::view).
    fn shown(record: &Record) -> (String, Vec<Block>) {
        let root = std::path::Path::new("/home/sam/.dispatch/attachments");
        match &record.attached {
            Some(attached) => attachment::typed(Some(root), attached.text.as_deref().unwrap_or(&record.text), &attached.images),
            None => (record.text.clone(), record.blocks.clone()),
        }
    }

    #[test]
    fn pasted_images_become_blocks_and_leave_the_typed_text_for_attachment_clients() {
        let file = "/home/sam/.dispatch/attachments/0123456789abcdef0123456789abcdef/notes.txt";
        let mut parser = Parser::new(SESSION.into());
        let typed = format!("[Image #1] [Image #2]Describe these\n\n{file}");
        let records = parser.feed(pasted("u1", &typed, 2).as_bytes()).unwrap();
        let user = records.iter().find(|record| record.kind == RecordKind::User).unwrap();
        // Every other client: the record as before the feature.
        assert_eq!((user.text.clone(), user.blocks.len()), (format!("{typed}\n[Image]\n[Image]"), 0));
        let (text, blocks) = shown(user);
        assert_eq!(text, "Describe these");
        assert_eq!(
            blocks,
            [
                attachment::block(None, None, true),
                attachment::block(None, None, true),
                attachment::block(Some(file), Some("notes.txt"), false),
            ]
        );
        let records = Parser::new(SESSION.into()).feed(pasted("u2", "[Image #3]", 1).as_bytes()).unwrap();
        let user = records.iter().find(|record| record.kind == RecordKind::User).unwrap();
        assert_eq!(user.text, "[Image #3]\n[Image]");
        let (text, blocks) = shown(user);
        assert_eq!((text.as_str(), blocks.len()), ("", 1));
        // A message without attachments is as before, with nothing on the side.
        let records = Parser::new(SESSION.into()).feed(pasted("u3", "hello", 0).as_bytes()).unwrap();
        let user = records.iter().find(|record| record.kind == RecordKind::User).unwrap();
        assert_eq!((user.text.as_str(), user.blocks.len(), user.attached.is_none()), ("hello", 0, true));
    }

    /// Claude 2.1.330's user line for a prompt typed as a bracketed paste (the shape of a real
    /// record, its text made up): the paste inside `<pasted_content>` lines, as a string.
    fn wrapped(uuid: &str, text: &str) -> String {
        let quoted = format!("\n\n<pasted_content id=\"b76a\">\n{text}\n</pasted_content id=\"b76a\">\n")
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        format!(
            r#"{{"type":"user","message":{{"role":"user","content":"{quoted}"}},"origin":{{"kind":"human"}},"promptSource":"typed","uuid":"{uuid}","timestamp":"2026-11-23T23:10:25.828Z","sessionId":"{SESSION}","version":"2.1.330"}}"#
        ) + "\n"
    }

    #[test]
    fn a_pasted_prompt_is_its_text_and_keeps_its_attachment_paths() {
        let file = "/home/sam/.dispatch/attachments/0123456789abcdef0123456789abcdef/clip.mov";
        let typed = format!("Compare these:\n- adding\n- sorting\n\n{file}");
        let records = Parser::new(SESSION.into()).feed(wrapped("u1", &typed).as_bytes()).unwrap();
        let user = records.iter().find(|record| record.kind == RecordKind::User).unwrap();
        assert_eq!(user.text, typed);
        let (text, blocks) = shown(user);
        assert_eq!((text.as_str(), blocks), ("Compare these:\n- adding\n- sorting", vec![attachment::block(Some(file), Some("clip.mov"), false)]));
        let records = Parser::new(SESSION.into()).feed(wrapped("u2", "hello").as_bytes()).unwrap();
        assert!(records.iter().any(|record| record.kind == RecordKind::User && record.text == "hello"));
    }

    #[test]
    fn unpasted_takes_only_whole_spans() {
        assert_eq!(unpasted("a\n\n<pasted_content id=\"1\">\nb\n</pasted_content id=\"1\">\nc"), "a\n\nb\nc");
        // A span closed by another id, or never closed, is text.
        for s in ["<pasted_content id=\"1\">\nb\n</pasted_content id=\"2\">", "x <pasted_content id=\"1\">\nb", "plain\n"] {
            assert_eq!(unpasted(s), s);
        }
        let two = "<pasted_content id=\"1\">\nb\n</pasted_content id=\"1\"> <pasted_content id=\"2\">\nc\n</pasted_content id=\"2\">";
        assert_eq!(unpasted(two), "b c");
    }

    /// A Bash call and its result, as Claude 2.1.311 records them; `result` is the record's
    /// `toolUseResult`.
    fn bash(call: &str, input: &str, result: &str) -> String {
        format!(
            r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"{call}","name":"Bash","input":{input}}}],"stop_reason":"tool_use"}},"uuid":"a-{call}","timestamp":"2026-10-20T12:30:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n"
            + &format!(
                r#"{{"parentUuid":"a-{call}","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{call}","content":"done"}}]}},"toolUseResult":{result},"uuid":"r-{call}","timestamp":"2026-10-20T12:32:00.000Z","sessionId":"{SESSION}"}}"#
            )
            + "\n"
    }

    /// The task notification Claude queues when a background task ends.
    fn queued(task: &str) -> String {
        format!(
            r#"{{"type":"queue-operation","operation":"enqueue","timestamp":"2026-10-20T12:40:00.000Z","sessionId":"{SESSION}","content":"<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n<summary>Background command \"Serve the docs\" completed (exit code 0)</summary>\n</task-notification>"}}"#
        ) + "\n"
    }

    #[test]
    fn a_background_bash_call_runs_a_shell_until_its_notification_is_queued() {
        let mut parser = Parser::new(SESSION.into());
        let input = r#"{"command":"python3 -m http.server 8000","description":"Serve the docs","run_in_background":true}"#;
        parser.feed(bash("toolu_1", input, r#"{"stdout":"","backgroundTaskId":"b1x2y3z4"}"#).as_bytes()).unwrap();
        parser.feed(bash("toolu_2", r#"{"command":"ls"}"#, r#"{"stdout":"a","exitCode":0}"#).as_bytes()).unwrap();
        // Sent to the background when it outran its timeout: timed from its call, not its result.
        let slow = r#"{"command":"make test"}"#;
        parser.feed(bash("toolu_3", slow, r#"{"backgroundTaskId":"b5","timedOutAfterMs":120000}"#).as_bytes()).unwrap();
        let shells = &parser.state.shells;
        assert_eq!(shells.len(), 2);
        assert_eq!(
            (shells[0].id.as_str(), shells[0].name.as_deref(), shells[0].command.as_deref()),
            ("b1x2y3z4", Some("Serve the docs"), Some("python3 -m http.server 8000"))
        );
        assert_eq!((shells[1].id.as_str(), shells[1].name.as_deref(), shells[1].command.as_deref()), ("b5", None, Some("make test")));
        assert_eq!(shells[1].started_ms, Some(time("2026-10-20T12:30:00.000Z") as u64));
        // The queued notification ends it at once; the notice that hands it to the model later is a repeat.
        let records = parser.feed(queued("b1x2y3z4").as_bytes()).unwrap();
        assert!(records.is_empty());
        assert_eq!(parser.state.shells.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b5"]);
        let notice = format!(
            r#"{{"parentUuid":null,"isSidechain":false,"type":"user","origin":{{"kind":"task-notification"}},"message":{{"role":"user","content":"<task-notification>\n<task-id>b5</task-id>\n<status>failed</status>\n</task-notification>"}},"uuid":"n1","timestamp":"2026-10-20T12:41:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n";
        parser.feed(notice.as_bytes()).unwrap();
        assert!(parser.state.shells.is_empty());
    }

    fn tool(call: &str, name: &str, input: &str, result: &str, error: bool) -> String {
        format!(
            r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"{call}","name":"{name}","input":{input}}}],"stop_reason":"tool_use"}},"uuid":"a-{call}","timestamp":"2026-10-20T12:35:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n"
            + &format!(
                r#"{{"parentUuid":"a-{call}","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{call}","content":"stopped","is_error":{error}}}]}},"toolUseResult":{result},"uuid":"r-{call}","timestamp":"2026-10-20T12:35:01.000Z","sessionId":"{SESSION}"}}"#
            )
            + "\n"
    }

    /// Claude queues no notification for a shell it stops (Claude Code 2.1.318: `TaskStop`'s result is
    /// `{command, message, task_id, task_type}`): the stop itself ends it.
    #[test]
    fn a_stopped_shell_ends_with_its_stop() {
        let mut parser = Parser::new(SESSION.into());
        let serve = r#"{"command":"python3 -m http.server 8000","description":"Serve the docs","run_in_background":true}"#;
        parser.feed(bash("toolu_1", serve, r#"{"backgroundTaskId":"b1"}"#).as_bytes()).unwrap();
        parser.feed(bash("toolu_2", r#"{"command":"sleep 600"}"#, r#"{"backgroundTaskId":"b2"}"#).as_bytes()).unwrap();
        parser.feed(bash("toolu_3", r#"{"command":"tail -f log"}"#, r#"{"backgroundTaskId":"b3"}"#).as_bytes()).unwrap();
        assert_eq!(parser.state.shells.len(), 3);
        // A failed stop (the task already ended, or never was) leaves the shell as it is.
        parser.feed(tool("toolu_4", "TaskStop", r#"{"task_id":"b2"}"#, r#""No task found with ID: b2""#, true).as_bytes()).unwrap();
        assert_eq!(parser.state.shells.len(), 3);
        let stop = r#"{"command":"sleep 600","message":"Successfully stopped task: b2 (sleep 600)","task_id":"b2","task_type":"local_bash"}"#;
        parser.feed(tool("toolu_5", "TaskStop", r#"{"task_id":"b2"}"#, stop, false).as_bytes()).unwrap();
        assert_eq!(parser.state.shells.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b1", "b3"]);
        // Earlier Claude Code: KillShell, its result naming the shell.
        let kill = r#"{"message":"Successfully killed shell: b3 (tail -f log)","shell_id":"b3"}"#;
        parser.feed(tool("toolu_6", "KillShell", r#"{"shell_id":"b3"}"#, kill, false).as_bytes()).unwrap();
        assert_eq!(parser.state.shells.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b1"]);
        // Another tool's result with a task id is no stop.
        parser.feed(tool("toolu_7", "TaskOutput", r#"{"task_id":"b1"}"#, r#"{"task_id":"b1"}"#, false).as_bytes()).unwrap();
        assert_eq!(parser.state.shells.len(), 1);
    }

    #[test]
    fn a_shell_whose_call_lies_before_the_page_still_runs() {
        let mut parser = Parser::new(SESSION.into());
        let result = format!(
            r#"{{"parentUuid":"a0","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_9","content":"Command running in background with ID: b9"}}]}},"toolUseResult":{{"backgroundTaskId":"b9"}},"uuid":"r9","timestamp":"2026-10-20T12:32:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n";
        parser.feed(result.as_bytes()).unwrap();
        let shell = &parser.state.shells[0];
        assert_eq!((shell.id.as_str(), shell.name.as_deref(), shell.command.as_deref()), ("b9", None, None));
        assert_eq!(shell.started_ms, Some(time("2026-10-20T12:32:00.000Z") as u64));
        // Another task's notification leaves it running.
        parser.feed(queued("other").as_bytes()).unwrap();
        assert_eq!(parser.state.shells.len(), 1);
    }

    /// An Agent call, then its result (Claude Code 2.1.4xx: a background launch's `toolUseResult` is
    /// `{isAsync, status: "async_launched", agentId, description, prompt, outputFile, …}`).
    fn agent(call: &str, input: &str, result: &str, text: &str) -> String {
        format!(
            r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"{call}","name":"Agent","input":{input}}}],"stop_reason":"tool_use"}},"uuid":"a-{call}","timestamp":"2026-10-20T12:30:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n"
            + &format!(
                r#"{{"parentUuid":"a-{call}","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{call}","content":[{{"type":"text","text":"{text}"}}]}}]}},"toolUseResult":{result},"uuid":"r-{call}","timestamp":"2026-10-20T12:30:02.000Z","sessionId":"{SESSION}"}}"#
            )
            + "\n"
    }

    fn launched(parser: &Parser) -> Vec<(String, Option<&str>, &str, Option<&str>)> {
        parser.launched.iter().map(|a| (a.call.clone(), a.agent.as_deref(), a.kind.as_str(), a.name.as_deref())).collect()
    }

    /// A background agent runs from its call until its task notification, under the id its launch names.
    #[test]
    fn a_background_agent_runs_until_its_notification_is_queued() {
        let mut parser = Parser::new(SESSION.into());
        let input = r#"{"description":"Review the wire layer","prompt":"Read it.","subagent_type":"general-purpose","run_in_background":true}"#;
        let result = r#"{"isAsync":true,"status":"async_launched","agentId":"ab9c014c","description":"Review the wire layer"}"#;
        parser.feed(agent("toolu_1", input, result, r"Async agent launched successfully.\nagentId: ab9c014c (internal ID)").as_bytes()).unwrap();
        assert_eq!(launched(&parser), [("toolu_1".to_owned(), Some("ab9c014c"), "general-purpose", Some("Review the wire layer"))]);
        assert_eq!(parser.launched[0].started_ms, Some(time("2026-10-20T12:30:00.000Z") as u64), "timed from its call");
        parser.feed(queued("other").as_bytes()).unwrap();
        assert_eq!(parser.launched.len(), 1);
        parser.feed(queued("ab9c014c").as_bytes()).unwrap();
        assert!(parser.launched.is_empty());
    }

    /// A foreground agent runs while its call waits for its result; any other result ends it. One the
    /// result's text alone names as launched (several results in one record) runs on.
    #[test]
    fn a_foreground_agent_runs_until_its_result() {
        let mut parser = Parser::new(SESSION.into());
        let call = format!(
            r#"{{"parentUuid":"p0","isSidechain":false,"type":"assistant","message":{{"role":"assistant","model":"claude-opus-5-5","content":[{{"type":"tool_use","id":"toolu_2","name":"Task","input":{{"description":"Find the callers"}}}}],"stop_reason":"tool_use"}},"uuid":"a-2","timestamp":"2026-10-20T12:31:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n";
        parser.feed(call.as_bytes()).unwrap();
        assert_eq!(launched(&parser), [("toolu_2".to_owned(), None, "general-purpose", Some("Find the callers"))]);
        let done = r#"{"status":"completed","agentId":"af00","content":[{"type":"text","text":"Three callers."}]}"#;
        parser.feed(agent("toolu_2", r#"{"description":"Find the callers"}"#, done, "Three callers.").as_bytes()).unwrap();
        assert!(parser.launched.is_empty());
        let input = r#"{"description":"Watch the build"}"#;
        parser.feed(agent("toolu_3", input, r#"{}"#, r"Async agent launched successfully.\nagentId: ac11 (internal ID)").as_bytes()).unwrap();
        assert_eq!(launched(&parser), [("toolu_3".to_owned(), Some("ac11"), "general-purpose", Some("Watch the build"))]);
    }

    /// A background agent whose call lies before the page runs from its launch's result, named by it;
    /// a successful stop naming it ends it.
    #[test]
    fn a_background_agent_whose_call_lies_before_the_page_runs_until_stopped() {
        let mut parser = Parser::new(SESSION.into());
        let result = format!(
            r#"{{"parentUuid":"a0","isSidechain":false,"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_8","content":"Async agent launched successfully."}}]}},"toolUseResult":{{"isAsync":true,"status":"async_launched","agentId":"ad22","description":"Profile the reader"}},"uuid":"r8","timestamp":"2026-10-20T12:33:00.000Z","sessionId":"{SESSION}"}}"#
        ) + "\n";
        parser.feed(result.as_bytes()).unwrap();
        assert_eq!(launched(&parser), [("toolu_8".to_owned(), Some("ad22"), "agent", Some("Profile the reader"))]);
        assert_eq!(parser.launched[0].started_ms, Some(time("2026-10-20T12:33:00.000Z") as u64));
        let stop = r#"{"message":"Successfully stopped task: ad22","task_id":"ad22","task_type":"local_agent"}"#;
        parser.feed(tool("toolu_9", "TaskStop", r#"{"task_id":"ad22"}"#, stop, false).as_bytes()).unwrap();
        assert!(parser.launched.is_empty());
    }
}
