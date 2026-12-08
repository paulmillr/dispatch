//! chat.projects (upstream 0.1.6 `projects.recent`, helper/core/src/system/inspect/projects.rs): the folders this
//! host's agents worked in, newest first, from their own session stores (Claude Code projects, Codex rollouts, Pi
//! sessions). Reads only: the first lines of a bounded number of session files and their modification times. A worker
//! reads them, off the reactor; the whole answer is one fact on its tape section, so a replay never reads the disk.
use codegen::json::Json;
use messages::api;
use std::{collections::{BTreeMap, BTreeSet}, fs, io::{self, Read}, path::{Path, PathBuf}, time::UNIX_EPOCH};
use std::os::unix::ffi::OsStrExt;

/// Session files read per agent; a session header is in its first HEADER bytes.
const FILES: usize = 400;
const HEADER: u64 = 64 * 1024;

pub struct Projects {
    tape: crate::tape::Tape,
    section: String,
    home: PathBuf,
    work: Option<crate::parts::work::Worker<io::Result<api::ChatProjects>>>,
    pending: BTreeSet<u64>,
    closed: bool,
    joined: bool,
    failure: Option<io::Error>,
}

impl Projects {
    pub fn new(tape: crate::tape::Tape, section: String, home: PathBuf) -> Self {
        Self { tape, section, home, work: None, pending: BTreeSet::new(), closed: false, joined: false, failure: None }
    }

    /// `limit` 0 is the default, 30; past 200 is refused.
    pub fn start(&mut self, call: u64, params: &api::ChatProjectsParams) -> io::Result<()> {
        if self.closed { return Err(io::ErrorKind::BrokenPipe.into()) }
        if self.pending.contains(&call) { return Err(io::ErrorKind::AlreadyExists.into()) }
        let limit = match params.limit { 0 => 30, limit @ 1..=200 => limit as usize, _ => return Err(io::ErrorKind::InvalidInput.into()) };
        if self.work.is_none() { self.work = Some(crate::parts::work::Worker::new(1, 4, self.tape.clone(), format!("{}/worker", self.section))?); }
        let (tape, section, home) = (self.tape.clone(), format!("{}/{call}", self.section), self.home.clone());
        self.work.as_mut().unwrap().submit(call, move || run(&tape, &section, home, limit))?;
        self.pending.insert(call);
        Ok(())
    }

    pub fn step(&mut self) -> io::Result<Vec<(u64, io::Result<api::ChatProjects>)>> {
        if let Some(error) = self.failure.take() { return Err(error) }
        if self.joined { return Ok(Vec::new()) }
        let mut results = Vec::new();
        if let Some(work) = &mut self.work { work.drain_with(|done, _| results.push((done.id, done.value.unwrap_or_else(|| Err(io::ErrorKind::Interrupted.into())))))?; }
        for (id, _) in &results { if !self.pending.remove(id) { return Err(io::ErrorKind::InvalidData.into()) } }
        Ok(results)
    }

    pub fn descriptors(&self) -> Vec<(crate::io::Descriptor, bool)> { self.work.as_ref().and_then(|work| work.descriptor()).into_iter().collect() }
    pub fn cancel(&mut self, call: u64) -> bool {
        if !self.pending.contains(&call) { return false }
        if let Some(work) = &mut self.work && let Err(error) = work.cancel(call) { self.failure.get_or_insert(error); }
        true
    }
    pub fn close(&mut self) { self.closed = true; if let Some(work) = &mut self.work && let Err(error) = work.close() { self.failure.get_or_insert(error); } }
    pub fn finish(&mut self) -> io::Result<bool> {
        if let Some(error) = self.failure.take() { return Err(error) }
        if self.joined { return Ok(true) }
        if !self.closed { return Ok(false) }
        let joined = match self.work.as_mut().map_or(Ok(true), |work| work.finish()) {
            Ok(joined) => joined,
            Err(error) => { self.joined = true; return Err(error) }
        };
        if !self.pending.is_empty() { return Ok(false) }
        self.joined = joined;
        Ok(joined)
    }
}

/// The agents' roots from this helper's own environment (as their installs read them: an empty variable is unset), then
/// their folders; recorded whole.
fn run(tape: &crate::tape::Tape, section: &str, home: PathBuf, limit: usize) -> io::Result<api::ChatProjects> {
    let bytes = tape.call(section, "recent", crate::value::unsigned(limit as u64).encoded(), || {
        let process = crate::process::identity(std::process::id())?;
        let environment = crate::process::environment(&process, &["HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "PI_CODING_AGENT_DIR"])?;
        let variable = |name: &str| environment.get(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        let base = variable("HOME").unwrap_or(home);
        let root = |name: &str, default: &str| {
            let directory = variable(name).unwrap_or_else(|| base.join(default));
            match directory.strip_prefix("~") { Ok(path) => base.join(path), Err(_) => directory }
        };
        let (claude, codex, pi) = (root("CLAUDE_CONFIG_DIR", ".claude"), root("CODEX_HOME", ".codex"), root("PI_CODING_AGENT_DIR", ".pi/agent"));
        Ok(collect(Some(&claude), Some(&codex), Some(&pi), limit).encoded())
    })?;
    api::ChatProjects::decode(&bytes).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

#[derive(Default)]
struct Project {
    time_ms: i64,
    agents: Vec<&'static str>,
}

fn modified(path: &Path) -> Option<i64> {
    let time = fs::metadata(path).ok()?.modified().ok()?;
    i64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok().and_then(super::date::bounded)
}

/// Regular `*.jsonl` files directly under `directory`, newest first, at most `limit`.
fn sessions(directory: &Path, limit: usize) -> Vec<(i64, PathBuf)> {
    let mut files: Vec<_> = fs::read_dir(directory).into_iter().flatten().flatten().take(10_000)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|path| Some((modified(&path)?, path)))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.truncate(limit);
    files
}

fn directories(directory: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<_> = fs::read_dir(directory).into_iter().flatten().flatten().take(10_000)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    entries
}

/// The first `cwd` of a session file: a top-level "cwd" (Claude, Pi) or "payload.cwd" (Codex session_meta), within the
/// first lines of the file.
fn cwd(path: &Path) -> Option<PathBuf> {
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(HEADER).read_to_end(&mut bytes).ok()?;
    for line in bytes.split(|byte| *byte == b'\n').take(16) {
        let Ok(text) = std::str::from_utf8(line) else { continue };
        let Ok(json) = Json::parse(text) else { continue };
        let value = json.get("cwd").or_else(|| json.get("payload").and_then(|payload| payload.get("cwd"))).and_then(Json::text);
        if let Some(value) = value.filter(|value| value.starts_with('/') && value.len() <= 4096 && !value.contains('\0')) {
            return Some(PathBuf::from(value));
        }
    }
    None
}

fn add(projects: &mut BTreeMap<PathBuf, Project>, agent: &'static str, files: Vec<(i64, PathBuf)>) {
    for (time, file) in files {
        let Some(folder) = cwd(&file) else { continue };
        let project = projects.entry(folder).or_default();
        project.time_ms = project.time_ms.max(time);
        if !project.agents.contains(&agent) { project.agents.push(agent); }
    }
}

/// The agents' config roots (None: skip) and how many rows.
pub(super) fn collect(claude: Option<&Path>, codex: Option<&Path>, pi: Option<&Path>, limit: usize) -> api::ChatProjects {
    let mut projects = BTreeMap::new();
    // One folder per project (Claude) or per session folder (Pi); its newest conversation names the folder and the time.
    for (agent, root) in [("claude", claude.map(|root| root.join("projects"))), ("pi", pi.map(|root| root.join("sessions")))] {
        let Some(root) = root else { continue };
        let mut files: Vec<_> = directories(&root).iter().filter_map(|folder| sessions(folder, 1).pop()).collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        files.truncate(FILES);
        add(&mut projects, agent, files);
    }
    if let Some(codex) = codex {
        // sessions/YYYY/MM/DD/rollout-*.jsonl: the newest days first, FILES rollouts at most.
        let mut files = Vec::new();
        'walk: for year in directories(&codex.join("sessions")).into_iter().rev() {
            for month in directories(&year).into_iter().rev() {
                for day in directories(&month).into_iter().rev() {
                    files.extend(sessions(&day, FILES - files.len()));
                    if files.len() >= FILES { break 'walk; }
                }
            }
        }
        add(&mut projects, "codex", files);
    }
    let mut rows: Vec<_> = projects.into_iter().collect();
    rows.sort_by(|a, b| b.1.time_ms.cmp(&a.1.time_ms).then_with(|| a.0.cmp(&b.0)));
    rows.truncate(limit);
    api::ChatProjects { projects: rows.into_iter().map(|(path, project)| api::ChatProject {
        exists: path.is_dir(),
        path: path.as_os_str().as_bytes().to_vec(),
        time_ms: project.time_ms,
        agents: project.agents.into_iter().map(String::from).collect(),
    }).collect() }
}

#[cfg(test)]
#[path = "projects.test.rs"]
mod tests;
