//! chat.projects (upstream 0.1.6 `projects.recent`, helper/core/src/system/inspect/projects.rs): the folders this
//! host's agents worked in, newest first, from their own session stores (Claude Code projects, Codex rollouts, Pi
//! sessions). Reads only: the first lines of a bounded number of session files and their modification times. A worker
//! reads them, off the reactor; the whole answer is one fact on its tape section, so a replay never reads the disk.
use json::Json;
use messages::api;
use std::{collections::BTreeMap, fs, io::{self, Read}, path::{Path, PathBuf}, time::UNIX_EPOCH};
use std::os::unix::ffi::OsStrExt;

/// Session files read per agent; a session header is in its first HEADER bytes.
const FILES: usize = 400;
const HEADER: u64 = 64 * 1024;

pub struct Projects {
    tape: crate::tape::Tape,
    section: String,
    home: PathBuf,
    worker: crate::parts::work::LazyWorker<api::ChatProjects>,
}

impl Projects {
    pub fn new(tape: crate::tape::Tape, section: String, home: PathBuf) -> Self {
        let worker = crate::parts::work::LazyWorker::new(4, tape.clone(), section.clone());
        Self { tape, section, home, worker }
    }

    /// `limit` 0 is the default, 30; past 200 is refused.
    pub fn start(&mut self, call: u64, params: &api::ChatProjectsParams) -> io::Result<()> {
        if self.worker.is_closed() { return Err(io::ErrorKind::BrokenPipe.into()) }
        if self.worker.contains(call) { return Err(io::ErrorKind::AlreadyExists.into()) }
        let limit = match params.limit { 0 => 30, limit @ 1..=200 => limit as usize, _ => return Err(io::ErrorKind::InvalidInput.into()) };
        let (tape, section, home) = (self.tape.clone(), format!("{}/{call}", self.section), self.home.clone());
        self.worker.submit(call, move || run(&tape, &section, home, limit))
    }

    pub fn step(&mut self) -> io::Result<Vec<(u64, io::Result<api::ChatProjects>)>> { self.worker.step() }
    pub fn descriptors(&self) -> Vec<(crate::io::Descriptor, bool)> { self.worker.descriptors() }
    pub fn cancel(&mut self, call: u64) -> bool { self.worker.cancel(call) }
    pub fn close(&mut self) { self.worker.close() }
    pub fn finish(&mut self) -> io::Result<bool> { self.worker.finish() }
}

/// The agents' roots from this helper's own environment (as their installs read them: an empty variable is unset), then
/// their folders; recorded whole.
fn run(tape: &crate::tape::Tape, section: &str, home: PathBuf, limit: usize) -> io::Result<api::ChatProjects> {
    let bytes = tape.call(section, "recent", crate::value::unsigned(limit as u64).encoded(), || {
        let process = crate::process::identity(std::process::id())?;
        let environment = crate::process::environment(&process, &["HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "PI_CODING_AGENT_DIR", "GROK_HOME"])?;
        let variable = |name: &str| environment.get(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        let base = variable("HOME").unwrap_or(home);
        let root = |name: &str, default: &str| {
            let directory = variable(name).unwrap_or_else(|| base.join(default));
            match directory.strip_prefix("~") { Ok(path) => base.join(path), Err(_) => directory }
        };
        let (claude, codex, pi) = (root("CLAUDE_CONFIG_DIR", ".claude"), root("CODEX_HOME", ".codex"), root("PI_CODING_AGENT_DIR", ".pi/agent"));
        Ok(collect(Some(&claude), Some(&codex), Some(&pi), Some(&root("GROK_HOME", ".grok")), limit).encoded())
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
        if let Some(folder) = folder(value) {
            return Some(folder);
        }
    }
    None
}

fn add(projects: &mut BTreeMap<PathBuf, Project>, agent: &'static str, files: Vec<(i64, PathBuf)>) {
    for (time, file) in files {
        if let Some(folder) = cwd(&file) { noted(projects, agent, folder, time); }
    }
}

fn noted(projects: &mut BTreeMap<PathBuf, Project>, agent: &'static str, folder: PathBuf, time: i64) {
    let project = projects.entry(folder).or_default();
    project.time_ms = project.time_ms.max(time);
    if !project.agents.contains(&agent) { project.agents.push(agent); }
}

/// The folder a Grok conversation's `summary.json` names (`info.cwd`), or 2.0's `meta.json` (`workspacePaths`, its first).
fn summarized(path: &Path) -> Option<PathBuf> {
    let mut text = String::new();
    fs::File::open(path).ok()?.take(HEADER).read_to_string(&mut text).ok()?;
    let root = Json::parse(&text).ok()?;
    folder(root.get("info").and_then(|info| info.get("cwd")).or_else(|| root.get("workspacePaths")?.list()?.first())?.text())
}

fn folder(path: Option<&str>) -> Option<PathBuf> {
    path.filter(|path| path.starts_with('/') && path.len() <= 4096 && !path.contains('\0')).map(PathBuf::from)
}

/// The agents' config roots (None: skip) and how many rows.
pub(super) fn collect(claude: Option<&Path>, codex: Option<&Path>, pi: Option<&Path>, grok: Option<&Path>, limit: usize) -> api::ChatProjects {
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
    if let Some(grok) = grok {
        // sessions/<folder>/<conversation>/: its summary names the folder, its transcript's time is when it was worked in.
        let mut files: Vec<_> = directories(&grok.join("sessions")).iter().filter_map(|folder| {
            directories(folder).into_iter().filter_map(|session| Some((modified(&session.join("updates.jsonl"))?, session.join("summary.json")))).max()
        }).collect();
        // 2.0 keeps each beside the others, with its folders and its own time.
        files.extend(directories(&grok.join("agent-host/sessions")).into_iter().filter_map(|session| {
            let meta = session.join("meta.json");
            Some((modified(&meta)?, meta))
        }));
        files.sort_by(|a, b| b.0.cmp(&a.0));
        files.truncate(FILES);
        for (time, summary) in files {
            if let Some(folder) = summarized(&summary) { noted(&mut projects, "grok", folder, time); }
        }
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
