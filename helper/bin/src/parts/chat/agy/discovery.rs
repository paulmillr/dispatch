//! Only an interactive foreground agy can supply a session. Its open presence
//! lock changes immediately on /fork and /resume, before its next hook fires.
use crate::{
    process::{self, discovery},
    value::{self, View},
};
use messages::api;
use std::{
    io,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

const NAMES: [&str; 1] = ["HOME"];
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(crate) fn accepts(program: &api::MuxProgram) -> bool {
    program.name == "agy"
}

fn found(processes: &[u8], panes: &[u8]) -> io::Result<Vec<discovery::Found>> {
    discovery::found(
        processes,
        panes,
        &NAMES,
        |process| {
            Path::new(&process.executable)
                .file_name()
                .is_some_and(|name| name == "agy")
        },
        |args| {
            args.first().is_some_and(|arg| !arg.is_empty())
                && crate::launch::configures("agy", &args[1..])
        },
    )
}

fn root(home: Option<&String>) -> io::Result<PathBuf> {
    let home = Path::new(home.ok_or_else(invalid)?);
    if !home.is_absolute() || home.as_os_str().len() > 4096 {
        return Err(invalid());
    }
    Ok(home.join(".gemini/antigravity-cli"))
}

fn present(process: &api::SshProcess, root: &Path) -> io::Result<String> {
    process::contained(root)?;
    let presence = root.join("presence");
    let resolved = std::fs::canonicalize(&presence).ok();
    let mut held = String::new();
    for (path, _, _) in process::locks(process.pid)? {
        let Some(parent) = path.parent() else {
            continue;
        };
        if parent != presence && Some(parent) != resolved.as_deref() {
            continue;
        }
        let session = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| super::super::hooks::uuid(s))
            .ok_or_else(invalid)?;
        if !held.is_empty() && held != session {
            return Err(invalid());
        }
        held = session.into();
    }
    if process::identity(process.pid)? != *process {
        return Err(invalid());
    }
    Ok(held)
}

pub(crate) fn verify(binding: &crate::chat::Binding) -> io::Result<Vec<u8>> {
    let environment = process::environment(&binding.process, &NAMES)?;
    Ok(present(&binding.process, &root(environment.get("HOME"))?)?.into_bytes())
}

pub(crate) struct Session {
    pub found: discovery::Found,
    pub session: Option<String>,
    pub transcript: Option<PathBuf>,
}

pub(crate) struct Discovery {
    pub worker: discovery::worker::Worker,
    pub scanned: discovery::Scanned,
    started: bool,
    sealed: bool,
}
impl Discovery {
    pub fn new(helper: &crate::parts::helper::Helper) -> Self {
        Self {
            worker: discovery::worker::Worker::paced(helper.tape(), "chat/agy/discovery".into()),
            scanned: Default::default(),
            started: false,
            sealed: false,
        }
    }
    pub fn seal(&mut self) {
        self.sealed = true;
        self.worker.close();
    }

    /// The executor will not join until its last completion has been drained,
    /// even when the owner cancelled the scan before it finished.
    pub fn close(&mut self) -> io::Result<bool> {
        self.worker.close();
        self.scanned = Default::default();
        self.started = false;
        self.worker.step(Vec::new)?;
        self.worker.finished()
    }

    pub fn step(
        &mut self,
        native: &crate::native::Native,
        allowed: bool,
        now: u64,
    ) -> io::Result<Option<Vec<Session>>> {
        self.worker.at(now);
        if !allowed || self.sealed {
            self.close()?;
            return Ok(None);
        }
        if self.worker.closed() && !self.close()? {
            return Ok(None);
        }
        // Avoid starting an additional process scanner on hosts without agy.
        if !self.started
            && !native
                .panes
                .values()
                .any(|pane| pane.programs.iter().any(accepts))
        {
            return Ok(None);
        }
        self.started = true;
        if !self.worker.resume()? {
            return Ok(None);
        }
        let query = || {
            value::map(vec![(
                "panes",
                value::bytes(&discovery::panes(native, accepts)),
            )])
            .encoded()
        };
        let complete = self.worker.step_with(query, |query, stop| {
            let query = value::read(query)?;
            let panes = value::view(&query)
                .get("panes")
                .and_then(View::bytes)
                .ok_or_else(invalid)?;
            let processes = discovery::scan(panes, &NAMES, stop)?;
            let mut rows = Vec::new();
            for agent in found(&processes, panes)? {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let Ok(root) = root(agent.environment.get("HOME")) else {
                    continue;
                };
                let Ok(session) = present(&agent.process, &root) else {
                    continue;
                };
                rows.push(value::map(vec![
                    ("process", value::bytes(&agent.process.encoded())),
                    ("id", value::bytes(session.as_bytes())),
                ]));
            }
            Ok(value::map(vec![
                ("processes", value::bytes(&processes)),
                ("rows", value::list(rows)),
            ])
            .encoded())
        })?;
        let Some((query, result)) = complete else {
            return Ok(None);
        };
        let query = value::read(&query)?;
        let panes = value::view(&query)
            .get("panes")
            .and_then(View::bytes)
            .ok_or_else(invalid)?;
        self.scanned.observe(panes)?;
        let result = value::read(&result)?;
        let data = value::view(&result);
        let rows = data
            .get("rows")
            .and_then(View::array)
            .ok_or_else(invalid)?
            .collect::<Vec<_>>();
        let mut sessions = Vec::new();
        for found in found(
            data.get("processes")
                .and_then(View::bytes)
                .ok_or_else(invalid)?,
            panes,
        )? {
            let Some(row) = rows.iter().find(|row| {
                row.get("process").and_then(View::bytes) == Some(found.process.encoded().as_slice())
            }) else {
                continue;
            };
            let id = std::str::from_utf8(row.get("id").and_then(View::bytes).ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            if !id.is_empty() && !super::super::hooks::uuid(id) {
                return Err(invalid());
            }
            let session = (!id.is_empty()).then(|| id.to_owned());
            let root = root(found.environment.get("HOME"))?;
            let transcript = session.as_ref().map(|id| {
                root.join("brain")
                    .join(id)
                    .join(".system_generated/logs/transcript_full.jsonl")
            });
            sessions.push(Session {
                found,
                session,
                transcript,
            });
        }
        Ok(Some(sessions))
    }
}

#[test]
fn agy_only_configures_interactive_invocations() {
    assert!(crate::launch::configures("agy", &[]));
    for arg in [
        "login",
        "logout",
        "acp",
        "-p",
        "--prompt=hello",
        "--print",
        "--help",
        "--version",
        "update",
    ] {
        assert!(!crate::launch::configures("agy", &[arg.into()]));
    }
}

#[test]
fn agy_shutdown_drains_a_scan_in_flight() {
    let helper = crate::parts::helper::Helper::fixture(false);
    let mut discovery = Discovery::new(&helper);
    discovery
        .worker
        .step_with(|| value::null().encoded(), |_, _| Ok(Vec::new()))
        .unwrap();
    assert!(!discovery.worker.descriptors().is_empty());
    discovery.seal();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !discovery.close().unwrap() {
        assert!(
            std::time::Instant::now() < deadline,
            "outstanding discovery completion"
        );
        std::thread::yield_now();
    }
    assert!(discovery.worker.descriptors().is_empty());
}
