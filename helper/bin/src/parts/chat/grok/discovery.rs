//! Which conversations an interactive foreground grok has open. Grok lists them in `active_sessions.json` in its own
//! folder, each with its process's id and start time, from before the first message until it closes them.
use super::Conversation;
use crate::{
    process::{self, discovery},
    value::{self, View},
};
use json::Json;
use messages::api;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

const NAMES: [&str; 2] = ["HOME", "GROK_HOME"];
/// Longest list of open conversations and longest summary read.
const LISTING: u64 = 1_048_576;
/// How far back a transcript is read for its newest message, and a subagent's for its newest count of tokens.
const TAIL: u64 = 1_048_576;
const COUNT: u64 = 65_536;
/// Most conversations of one process looked at.
const OPEN: usize = 32;
/// Most of a name or a message kept.
const TEXT: usize = 256;
/// Grok draws its prompt, a reply's end or a new conversation a moment before it writes its list and its names, and then
/// prints nothing more that would ask for another look: whatever a look found new, and a Grok without any conversation, is
/// looked at again this much later, in milliseconds. Without any, at most `LOOKS` times after it last printed.
const SETTLE: u64 = 1000;
const LOOKS: u8 = 10;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(crate) fn accepts(program: &api::MuxProgram) -> bool {
    super::named(&program.name)
}

/// Whether the executable is Grok's.
pub(crate) fn executable(process: &api::SshProcess) -> bool {
    Path::new(&process.executable).file_name().and_then(|name| name.to_str()).is_some_and(super::named)
}

fn found(processes: &[u8], panes: &[u8]) -> io::Result<Vec<discovery::Found>> {
    discovery::found(processes, panes, &NAMES, executable, |args| {
        args.first().is_some_and(|arg| !arg.is_empty()) && crate::launch::configures("grok", &args[1..])
    })
}

/// Grok's own folder, as its process's environment names it.
fn root(environment: &std::collections::BTreeMap<String, String>) -> io::Result<PathBuf> {
    let home = environment.get("HOME").map(PathBuf::from);
    let root = match environment.get("GROK_HOME").filter(|root| !root.is_empty()) {
        Some(root) => match Path::new(root).strip_prefix("~") {
            Ok(rest) => home.ok_or_else(invalid)?.join(rest),
            Err(_) => PathBuf::from(root),
        },
        None => home.ok_or_else(invalid)?.join(".grok"),
    };
    if !root.is_absolute() || root.as_os_str().len() > 4096 {
        return Err(invalid());
    }
    process::contained(&root)?;
    Ok(root)
}

/// Where 2.0 keeps a conversation, if this is one of its.
fn unified(root: &Path, session: &str) -> Option<PathBuf> {
    Some(root.join("agent-host/sessions").join(session).join(super::unified::NAME)).filter(|path| path.is_file())
}

/// A whole file of Grok's, or nothing when it is absent, too long or no file.
fn text(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > LISTING {
        return None;
    }
    let mut text = String::new();
    file.take(LISTING).read_to_string(&mut text).ok()?;
    Some(text)
}

/// A process's start as the list writes it (`pid_start`), and how far a row's may be from it. Linux's is the kernel's own
/// count, clock ticks since the system started, and so is ours there. A Mac's is microseconds since 1970, which may differ
/// by how each counts them, never by seconds.
fn birth(process: &api::SshProcess, linux: bool) -> (i64, u64) {
    let seconds = i64::try_from(process.seconds).unwrap_or(0);
    if linux {
        return (seconds, 0);
    }
    (seconds.saturating_mul(1_000_000).saturating_add(i64::try_from(process.microseconds).unwrap_or(0)), 1_999_999)
}

/// When a process started, in milliseconds since 1970 on every system.
fn started(process: &api::SshProcess) -> io::Result<u64> {
    let (_, _, _, epoch) = process::registration::read(&process::registration::observe(process)?, process)?;
    Ok((epoch * 1000.0) as u64)
}

/// The conversations the list gives this very process, oldest first, each with the folder it was started in. A crashed
/// grok leaves its rows, and its process id can be another's since: the start time (`birth`) tells.
fn listed(listing: &str, pid: u32, (started, apart): (i64, u64)) -> Vec<(String, String)> {
    let Ok(Json::List(rows)) = Json::parse(listing) else { return Vec::new() };
    let mut open = Vec::<(String, String)>::new();
    for row in &rows {
        let word = |key| row.get(key).and_then(Json::text);
        let (Some(session), Some(folder)) = (word("session_id"), word("cwd")) else { continue };
        if row.get("pid").and_then(Json::number) != Some(pid.into())
            || !super::super::hooks::uuid(session)
            || !row.get("pid_start").and_then(Json::number).is_some_and(|at| at.abs_diff(started) <= apart)
        {
            continue;
        }
        open.retain(|(known, _)| known != session);
        open.push((session.into(), folder.into()));
    }
    open.split_off(open.len().saturating_sub(OPEN))
}

/// A folder's name under `sessions`: its path percent-encoded, as Grok writes it.
fn encoded(folder: &str) -> String {
    let mut out = String::new();
    for byte in folder.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte.into());
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Where a conversation's files are. A path too long for a file name has another one, which only a look through
/// `sessions` finds; a conversation not written yet is where the usual name puts it.
fn directory(root: &Path, folder: &str, session: &str) -> PathBuf {
    let sessions = root.join("sessions");
    let usual = sessions.join(encoded(folder)).join(session);
    if usual.is_dir() {
        return usual;
    }
    std::fs::read_dir(&sessions).into_iter().flatten().flatten()
        .map(|entry| entry.path().join(session)).find(|path| path.is_dir()).unwrap_or(usual)
}

fn line(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| line.chars().take(TEXT).collect())
}

/// A summary's name for its conversation.
fn title(summary: &str) -> Option<String> {
    let doc = Json::parse(summary).ok()?;
    ["generated_title", "session_summary", "title"].iter().find_map(|key| line(doc.get(key)?.text()?))
}

/// The last `size` bytes of a transcript.
fn tail(path: &Path, size: u64) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok().filter(std::fs::Metadata::is_file)?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(size))).ok()?;
    let mut bytes = Vec::new();
    file.take(size).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The newest message typed into a conversation, from the end of its transcript.
fn prompt(path: &Path) -> Option<String> {
    let log = if super::unified::owns(path) { super::unified::read(path).ok()?.0 } else { tail(path, TAIL)? };
    super::transcript::prompt(&log).as_deref().and_then(line)
}

/// The tokens a subagent has now: it is a conversation of its own, beside its parent's or, working in another folder, in
/// that folder's.
fn spent(parent: &Path, agent: &str) -> Option<u64> {
    if super::unified::owns(parent) {
        // 2.0 names a subagent by the call that started it, and its daemon keeps which conversation is whose.
        let (session, sessions) = (parent.parent()?.file_name()?.to_str()?, parent.parent()?.parent()?);
        if !agent.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)) {
            return None;
        }
        let child = super::unified::item(&sessions.parent()?.join("data.sqlite"), &format!("agentHostDaemon:subagentChild:{session}:{agent}"))?;
        let child = Json::parse(std::str::from_utf8(&child).ok()?).ok()?.text()?.to_owned();
        return super::super::hooks::uuid(&child).then(|| super::unified::spent(&sessions.join(child).join(super::unified::NAME)))?;
    }
    if !super::super::hooks::uuid(agent) {
        return None;
    }
    let beside = parent.parent()?.parent()?;
    let transcript = |folder: &Path| Some(folder.join(agent).join("updates.jsonl")).filter(|path| path.is_file());
    let path = transcript(beside).or_else(|| std::fs::read_dir(beside.parent()?).ok()?.flatten().find_map(|entry| transcript(&entry.path())))?;
    super::transcript::tokens(&tail(&path, COUNT)?)
}

/// The rows `root`'s list has for this process.
fn rows(process: &api::SshProcess, root: &Path) -> Vec<(String, String)> {
    let birth = birth(process, cfg!(target_os = "linux"));
    text(&root.join("active_sessions.json")).map(|listing| listed(&listing, process.pid, birth)).unwrap_or_default()
}

fn open(process: &api::SshProcess, root: &Path) -> io::Result<Vec<Conversation>> {
    let rows = rows(process, root);
    let several = rows.len() > 1;
    let open = rows.into_iter().map(|(session, folder)| {
        let (transcript, summary) = match unified(root, &session) {
            Some(path) => (path.clone(), path.with_file_name("meta.json")),
            None => { let directory = directory(root, &folder, &session); (directory.join("updates.jsonl"), directory.join("summary.json")) }
        };
        Conversation {
            title: text(&summary).as_deref().and_then(title),
            prompt: several.then(|| prompt(&transcript)).flatten(),
            session,
            transcript,
        }
    }).collect();
    if process::identity(process.pid)? != *process {
        return Err(invalid());
    }
    Ok(open)
}

/// The conversations the binding's process has open now, before a key is typed into it.
pub(crate) fn verify(binding: &crate::chat::Binding) -> io::Result<Vec<u8>> {
    let root = root(&process::environment(&binding.process, &NAMES)?)?;
    let rows = rows(&binding.process, &root);
    if process::identity(binding.process.pid)? != binding.process {
        return Err(invalid());
    }
    Ok(sessions(rows.iter().map(|(session, _)| session.as_str())))
}

/// The ids of open conversations as `verify` gives them: what a binding was made from against what is there now.
pub(crate) fn sessions<'a>(open: impl Iterator<Item = &'a str>) -> Vec<u8> {
    let mut open: Vec<_> = open.collect();
    open.sort_unstable();
    open.join("\n").into_bytes()
}

pub(crate) struct Session {
    pub found: discovery::Found,
    pub open: Vec<Conversation>,
    /// When its process started, in milliseconds since 1970.
    pub started: u64,
}

pub(crate) struct Discovery {
    pub worker: discovery::worker::Worker,
    pub scanned: discovery::Scanned,
    started: bool,
    sealed: bool,
    /// Changes the query, so that a quiet Grok is looked at again.
    look: u64,
    again: Option<u64>,
    settling: Settling,
}

/// What looks found, to tell when to look again.
#[derive(Default)]
struct Settling {
    last: Vec<(api::SshProcess, Vec<Conversation>)>,
    /// The look under way is one of its own: Grok printed nothing since the last.
    own: bool,
    /// How many of those in a row found a Grok without a conversation.
    bare: u8,
}

impl Settling {
    /// Whether to look again after one that found `found`.
    fn after(&mut self, found: Vec<(api::SshProcess, Vec<Conversation>)>) -> bool {
        let own = std::mem::take(&mut self.own);
        let bare = found.iter().any(|(_, open)| open.is_empty());
        self.bare = if bare && own { self.bare.saturating_add(1) } else { 0 };
        let changed = self.last != found;
        self.last = found;
        changed || bare && self.bare < LOOKS
    }
}

impl Discovery {
    pub fn new(helper: &crate::parts::helper::Helper) -> Self {
        Self {
            worker: discovery::worker::Worker::paced(helper.tape(), "chat/grok/discovery".into()),
            scanned: Default::default(),
            started: false,
            sealed: false,
            look: 0,
            again: None,
            settling: Default::default(),
        }
    }

    /// When to step again though nothing printed.
    pub fn deadline(&self) -> Option<u64> {
        self.worker.deadline().into_iter().chain(self.again).min()
    }

    pub fn seal(&mut self) {
        self.sealed = true;
        self.worker.close();
    }

    /// Drains the scan in flight, as agy's discovery does.
    pub fn close(&mut self) -> io::Result<bool> {
        self.worker.close();
        self.scanned = Default::default();
        self.started = false;
        (self.again, self.settling) = (None, Default::default());
        self.worker.step(Vec::new)?;
        self.worker.finished()
    }

    /// What a look that ended found, and the tokens of the subagents `running`, each with its parent's transcript.
    pub fn step(&mut self, native: &crate::native::Native, allowed: bool, now: u64, running: &[(PathBuf, String)])
        -> io::Result<Option<(Vec<Session>, Vec<(String, u64)>)>> {
        self.worker.at(now);
        if !allowed || self.sealed {
            self.close()?;
            return Ok(None);
        }
        if self.worker.closed() && !self.close()? {
            return Ok(None);
        }
        // No process scanner on hosts without grok.
        if !self.started && !native.panes.values().any(|pane| pane.programs.iter().any(accepts)) {
            return Ok(None);
        }
        self.started = true;
        if !self.worker.resume()? {
            return Ok(None);
        }
        if self.again.is_some_and(|at| now >= at) {
            self.again = None;
            self.look = self.look.wrapping_add(1);
            self.settling.own = true;
        }
        let look = self.look;
        let query = || {
            let agents = running.iter().map(|(parent, agent)| value::list(vec![value::bytes(parent.as_os_str().as_bytes()), value::text(agent)]));
            value::map(vec![("panes", value::bytes(&discovery::panes(native, accepts))), ("look", value::unsigned(look)),
                ("agents", value::list(agents.collect()))]).encoded()
        };
        let complete = self.worker.step_with(query, |query, stop| {
            let query = value::read(query)?;
            let panes = value::view(&query).get("panes").and_then(View::bytes).ok_or_else(invalid)?;
            let processes = discovery::scan(panes, &NAMES, stop)?;
            let mut rows = Vec::new();
            for agent in found(&processes, panes)? {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let Ok(open) = root(&agent.environment).and_then(|root| open(&agent.process, &root)) else { continue };
                let Ok(started) = started(&agent.process) else { continue };
                let open = open.iter().map(|conversation| value::map(vec![
                    ("id", value::text(&conversation.session)),
                    ("transcript", value::bytes(conversation.transcript.as_os_str().as_bytes())),
                    ("title", value::text(conversation.title.as_deref().unwrap_or_default())),
                    ("prompt", value::text(conversation.prompt.as_deref().unwrap_or_default())),
                ])).collect();
                rows.push(value::map(vec![("process", value::bytes(&agent.process.encoded())), ("open", value::list(open)),
                    ("started", value::unsigned(started))]));
            }
            let mut tokens = Vec::new();
            for agent in value::view(&query).get("agents").and_then(View::array).ok_or_else(invalid)? {
                let pair = agent.array().ok_or_else(invalid)?.collect::<Vec<_>>();
                let [parent, agent] = pair[..] else { return Err(invalid()) };
                let (Some(parent), Some(agent)) = (parent.bytes(), agent.string()) else { return Err(invalid()) };
                if let Some(spent) = spent(Path::new(std::ffi::OsStr::from_bytes(parent)), agent) {
                    tokens.push(value::list(vec![value::text(agent), value::unsigned(spent)]));
                }
            }
            Ok(value::map(vec![("processes", value::bytes(&processes)), ("rows", value::list(rows)), ("tokens", value::list(tokens))]).encoded())
        })?;
        let Some((query, result)) = complete else { return Ok(None) };
        let query = value::read(&query)?;
        let panes = value::view(&query).get("panes").and_then(View::bytes).ok_or_else(invalid)?;
        self.scanned.observe(panes)?;
        let result = value::read(&result)?;
        let data = value::view(&result);
        let rows = data.get("rows").and_then(View::array).ok_or_else(invalid)?.collect::<Vec<_>>();
        let mut sessions = Vec::new();
        for found in found(data.get("processes").and_then(View::bytes).ok_or_else(invalid)?, panes)? {
            let Some(row) = rows.iter().find(|row| row.get("process").and_then(View::bytes) == Some(found.process.encoded().as_slice()))
            else { continue };
            let open = row.get("open").and_then(View::array).ok_or_else(invalid)?.map(|row| {
                let word = |key| row.get(key).and_then(View::string).ok_or_else(invalid);
                let some = |text: &str| (!text.is_empty()).then(|| text.to_owned());
                let session = word("id")?.to_owned();
                if !super::super::hooks::uuid(&session) {
                    return Err(invalid());
                }
                let transcript = row.get("transcript").and_then(View::bytes).ok_or_else(invalid)?.to_vec();
                Ok(Conversation {
                    session,
                    transcript: PathBuf::from(std::ffi::OsString::from_vec(transcript)),
                    title: some(word("title")?),
                    prompt: some(word("prompt")?),
                })
            }).collect::<io::Result<Vec<_>>>()?;
            let started = row.get("started").and_then(View::unsigned).ok_or_else(invalid)?;
            sessions.push(Session { found, open, started });
        }
        let tokens = data.get("tokens").and_then(View::array).ok_or_else(invalid)?.map(|row| {
            let pair = row.array()?.collect::<Vec<_>>();
            let [agent, spent] = pair[..] else { return None };
            Some((agent.string()?.to_owned(), spent.unsigned()?))
        }).collect::<Option<Vec<_>>>().ok_or_else(invalid)?;
        if self.settling.after(sessions.iter().map(|session| (session.found.process.clone(), session.open.clone())).collect()) {
            self.again = Some(now.saturating_add(SETTLE));
        }
        Ok(Some((sessions, tokens)))
    }
}

#[cfg(test)]
#[path = "discovery.test.rs"]
mod tests;
