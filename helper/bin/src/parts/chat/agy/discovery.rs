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

/// Longest annotations file read, and the most of a name kept.
const ANNOTATIONS: u64 = 65_536;
const TITLE: usize = 256;

/// agy's own name for a conversation: it makes one after the first reply, and `/rename` sets it. Its terminal's title
/// has the name too, but not always (1.6.2), and nothing in the transcript does.
fn named(root: &Path, session: &str) -> Option<String> {
    use std::io::Read;
    let file = std::fs::File::open(root.join("annotations").join(format!("{session}.pbtxt"))).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(ANNOTATIONS).read_to_string(&mut text).ok()?;
    title(&text)
}

/// The top-level `title` of a protobuf text message ('title:"Harbour plans" last_user_view_time:{seconds:1} …'; a space
/// may follow the colon), on one line.
fn title(text: &str) -> Option<String> {
    let (mut depth, mut field, mut chars) = (0, String::new(), text.chars());
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                let value = quoted(c, &mut chars)?;
                if depth == 0 && field.trim_end_matches(':') == "title" {
                    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
                    return (!line.is_empty()).then(|| line.chars().take(TITLE).collect());
                }
                field.clear();
            }
            '{' | '<' => (depth, field) = (depth + 1, String::new()),
            '}' | '>' => (depth, field) = (depth - 1, String::new()),
            c if c.is_alphanumeric() || c == '_' => {
                // Another word after a field's value.
                if field.ends_with(':') {
                    field.clear();
                }
                field.push(c);
            }
            ':' => field.push(c),
            c if c.is_whitespace() && field.ends_with(':') => {}
            _ => field.clear(),
        }
    }
    None
}

/// The rest of a text-format string that `quote` opened, its escapes read; None when it does not end.
fn quoted(quote: char, chars: &mut std::str::Chars) -> Option<String> {
    let mut bytes = Vec::new();
    let mut push = |c: char| bytes.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
    loop {
        match chars.next()? {
            c if c == quote => break,
            '\\' => match chars.next()? {
                'n' | 'r' | 't' => push(' '),
                'u' => {
                    let code = u32::from_str_radix(chars.as_str().get(..4)?, 16).ok()?;
                    chars.nth(3);
                    push(char::from_u32(code)?);
                }
                c if c.is_ascii_digit() || c == 'x' => return None,
                c => push(c),
            },
            c => push(c),
        }
    }
    String::from_utf8(bytes).ok()
}

pub(crate) fn verify(binding: &crate::chat::Binding) -> io::Result<Vec<u8>> {
    let environment = process::environment(&binding.process, &NAMES)?;
    Ok(present(&binding.process, &root(environment.get("HOME"))?)?.into_bytes())
}

pub(crate) struct Session {
    pub found: discovery::Found,
    pub session: Option<String>,
    pub transcript: Option<PathBuf>,
    pub title: Option<String>,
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
                let title = (!session.is_empty()).then(|| named(&root, &session)).flatten().unwrap_or_default();
                rows.push(value::map(vec![
                    ("process", value::bytes(&agent.process.encoded())),
                    ("id", value::bytes(session.as_bytes())),
                    ("title", value::bytes(title.as_bytes())),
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
            // A recording made before the name was read has none.
            let title = row.get("title").and_then(View::bytes).and_then(|title| std::str::from_utf8(title).ok())
                .filter(|title| !title.is_empty()).map(str::to_owned);
            sessions.push(Session {
                found,
                session,
                transcript,
                title,
            });
        }
        Ok(Some(sessions))
    }
}

#[test]
fn a_conversations_name_is_its_annotations_title() {
    // As agy 1.6.2 writes it; protobuf's text form puts a space after a colon as it likes.
    let written = r#"title:"Harbour plans" last_user_view_time:{seconds:1797929404 nanos:555346000} marked_as_unread:false"#;
    assert_eq!(title(written).as_deref(), Some("Harbour plans"));
    assert_eq!(title(r#"marked_as_unread:false  title:  "A \"quoted\" caf\u00e9\nname""#).as_deref(), Some("A \"quoted\" café name"));
    assert_eq!(title(r#"note:{title:"inner"} subtitle:"no" marked_as_unread:true"#), None);
    for text in ["", "title:\"\"", "title:\"never ends", "marked_as_unread:false"] {
        assert_eq!(title(text), None, "{text}");
    }
    let root = std::env::temp_dir().join(format!("dispatch-agy-names-{}", std::process::id()));
    std::fs::create_dir_all(root.join("annotations")).unwrap();
    std::fs::write(root.join("annotations/one.pbtxt"), written).unwrap();
    assert_eq!((self::named(&root, "one").as_deref(), self::named(&root, "two")), (Some("Harbour plans"), None));
    std::fs::remove_dir_all(root).unwrap();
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
