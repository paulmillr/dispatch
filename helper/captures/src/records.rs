//! Native tape payloads. Offline tools validate these shapes without affecting live calls; they do not guess a codec
//! from printable bytes. Ordinary native values are the generated self-describing SystemValue tree.
use crate::mask::schema::Walks;
use messages::{api::{self, Call, Envelope, SCHEMA}, schema::Form, wire::Cursor};
use std::io;

#[derive(Clone, Copy, Debug)]
pub enum Shape { Value, Text, Bytes, Named(&'static str), Command((u16,u16),bool), Frames, Start, Slot, Fixed(usize) }

pub fn shape(section: &str, op: &str, output: bool) -> Shape {
    if !output && op=="create" && section.strip_prefix("native/pty/").is_some_and(|id|id.parse::<u64>().is_ok()) {return Shape::Named("mux_create_params")}
    if !output && op=="open" && section.strip_prefix("native/pty/").and_then(|s|s.strip_suffix("/master")).is_some_and(|id|id.parse::<u64>().is_ok()) {return Shape::Named("mux_create_params")}
    if output && op=="read" && section.starts_with("native/startup/file/") {return Shape::Bytes}
    if !output&&op=="open"&&section.strip_prefix("stats/job/").is_some_and(|slot|slot.parse::<u8>().is_ok()) {return Shape::Start}
    if !output && section == "native/idle" && matches!(op,"request"|"complete") { return Shape::Named("ssh_process") }
    // A process's facts, asked of it (process/observed.rs `arguments` wherever a process is observed).
    if !output && op == "arguments" { return Shape::Named("ssh_process") }
    // A codex connection's spawn, `spawn` or a restart's `spawn.<generation>` (codex/connection.rs).
    let spawn = section.rsplit_once("/owned/").is_some_and(|(_, last)| last == "spawn" || last.strip_prefix("spawn.").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())));
    if !output && matches!(op, "directory" | "declared") && section.starts_with("chat/codex/") && spawn { return Shape::Named("ssh_process") }
    if !output && (op == "directory" && section.starts_with("ssh/reconnect.") && section.ends_with("/configuration")
        || op == "environment" && section.starts_with("ssh/reconnect.") && section.contains("/configuration/")) { return Shape::Named("ssh_process") }
    if section.starts_with("mux/") {
        if section.ends_with("/disconnect") && !output && op == "signal" { return Shape::Named("mux_disconnect_params") }
        if section.contains("/ssh/") && !output && op == "configure" { return Shape::Named("ssh_destination") }
    }
    if output && (section == "native/hooks" && op == "owner" || section.starts_with("chat/hook/") && op == "agent") { return Shape::Named("ssh_process") }
    if output && section.starts_with("chat/") && section.ends_with("/scope") && op == "process" { return Shape::Named("ssh_process") }
    if output && op == "peer" && (section.starts_with("chat/codex/") && section.ends_with("/channel") || section.starts_with("native/tmux/") || section.strip_prefix("chat/pi/").is_some_and(|id| id.parse::<u64>().is_ok())) { return Shape::Named("ssh_process") }
    if section.starts_with("chat/") && section.contains("/uploads/") && op == "folder" && output { return Shape::Fixed(16) }
    // A host chat queue's random token (its store's owner token, its item ids): eight raw bytes (chat/queue/io.rs `random`).
    if output && op == "random" && section.starts_with("chat/") && section.contains("/queue/") { return Shape::Fixed(8) }
    if op == "said" && output { return Shape::Text }
    // The recorder's last 15 minutes, as it answers them (parts/stats.rs).
    if output && op == "read" && section.strip_prefix("stats/history/").is_some_and(|call| call.parse::<u64>().is_ok()) { return Shape::Named("stats_history") }
    if section == "stats" {
        if op == "os" && output { return Shape::Text }
        if !output && op == "start" { return Shape::Start }
        if !output && matches!(op,"done"|"cancel"|"stopped") { return Shape::Slot }
    }
    if !output && op == "connect" && section.starts_with("ssh/pane.") { return Shape::Named("ssh_process") }
    // When a Codex TUI on a shared app server started, asked of its process, an SshProcess (codex/connection.rs `shown`).
    if !output && op == "started" && section.strip_prefix("chat/codex/").is_some_and(|id| id.parse::<u64>().is_ok()) {
        return Shape::Named("ssh_process")
    }
    // The conversation an Antigravity process has open, asked before its terminal is written (chat/backend.rs `write`):
    // its name as it is, empty before the first one.
    if op == "presence" && section.strip_prefix("chat/agy/").is_some_and(|id| id.parse::<u64>().is_ok()) {
        return if output { Shape::Text } else { Shape::Named("ssh_process") }
    }
    // An unnamed Pi session's transcript head: the file's first bytes as they are (chat/pi.rs `first`).
    if output && op == "read" && section == "chat/pi/first" { return Shape::Bytes }
    if output && op == "session" && section.starts_with("chat/claude/") && section.ends_with("/side") { return Shape::Fixed(16) }
    if section == "ssh/host" && op == "facts" && output { return Shape::Named("ssh_host") }
    if section == "ssh/key/input" && op == "read" && !output { return Shape::Named("ssh_key_params") }
    if section == "ssh/key" && op == "inspect" { return Shape::Named(if output {"ssh_key_info"}else{"ssh_key_params"}) }
    if section.starts_with("ssh/open.") && op == "start" && !output { return Shape::Named("ssh_open_params") }
    if (section.starts_with("ssh/ask.") && op == "ask" || op == "finish") && !output { return Shape::Frames }
    if section == "udp/close" && op == "params" { return Shape::Named("udp_close_params") }
    if section.starts_with("chat/") && section.ends_with("/uploads") && op == "start" && !output {
        return Shape::Named("chat_attachment_put_params")
    }
    if section.starts_with("files/") && section.ends_with("/native") {
        if op == "list" && output { return Shape::Named("files_listing") }
        if let Ok(id) = op.parse::<u16>() { return Shape::Command((<api::commands::FilesOpen as Call>::PART,id),output) }
    }
    // chat.projects records the generated result, not a SystemValue (chat/projects.rs `run`).
    if output && op == "recent" && section.starts_with("chat/")
        && section.rsplit_once("/projects/").is_some_and(|(_, call)| call.parse::<u64>().is_ok()) {
        return Shape::Named("chat_projects")
    }
    Shape::Value
}

impl Shape {
    pub fn form(self) -> Option<Form> {
        match self {
            Self::Value => SCHEMA.form("system_value"),
            Self::Named(name) => SCHEMA.form(name),
            Self::Command(id,output) => SCHEMA.command(id).and_then(|c|if output {c.3}else{Some(c.2)}),
            _ => None,
        }
    }

    /// Empty native values denote unit. All nonempty values must read completely according to their declared
    /// generated shape; a new writer cannot silently introduce an opaque record that the tools accept.
    pub fn validate(self, bytes: &[u8]) -> bool {
        match self {
            Self::Value if bytes.is_empty() => true,
            Self::Command(id,true) if SCHEMA.command(id).is_some_and(|c|c.3.is_none()) => bytes.is_empty(),
            Self::Text => std::str::from_utf8(bytes).is_ok(),
            Self::Bytes => true,
            Self::Start => matches!(bytes, [_,0..=1]),
            Self::Slot => bytes.len()==1,
            Self::Fixed(size) => bytes.len()==size,
            Self::Frames => frames(bytes).is_some(),
            _ => self.form().and_then(|form|SCHEMA.audit(Some(form),bytes)).is_some_and(|unknown|unknown.is_empty()),
        }
    }
}

/// Sized current Envelopes, including an empty queue. Requests and notifications also validate their generated
/// payload; result payloads acquire their command type from the shared inspector's stream/call table.
pub fn frames(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut cursor=Cursor::new(bytes);let mut frames=Vec::new();
    for _ in 0..bytes.len() {
        if !cursor.more() { return Some(frames) }
        let start=bytes.len()-cursor.left();
        let size=usize::try_from(cursor.varint()?).ok()?;let body=cursor.take(size)?;
        match Envelope::decode(body)? {
            Envelope::Call(call) => {
                api::Command::read(call.part,call.command,&call.params)?;
                let form=SCHEMA.command((call.part,call.command))?.2;
                SCHEMA.audit(Some(form),&call.params).filter(|unknown|unknown.is_empty())?;
            }
            Envelope::Notify(notify) => {
                api::Notify::read(notify.part,notify.notify,&notify.data)?;
                let form=SCHEMA.notify((notify.part,notify.notify))?;
                SCHEMA.audit(Some(form),&notify.data).filter(|unknown|unknown.is_empty())?;
            }
            _ => {},
        }
        frames.push(&bytes[start..bytes.len()-cursor.left()]);
    }
    (!cursor.more()).then_some(frames)
}

/// A Channel's inherited environment records the verified parent identity and fixed names, never values.
/// The identity bytes use the same generated SshProcess type as peer records.
pub fn inherited(op: &str, bytes: &[u8]) -> io::Result<Option<Vec<u8>>> {
    if op != "start" || bytes.is_empty() { return Ok(None) }
    let Some(value)=api::SystemValue::decode(bytes) else { return Ok(None) };
    let Some(inherit)=messages::value::view(&value).get("inherit") else { return Ok(None) };
    let process=inherit.get("process").and_then(|v|v.bytes()).ok_or(io::ErrorKind::InvalidData)?;
    let names=inherit.get("names").and_then(|v|v.array()).ok_or(io::ErrorKind::InvalidData)?;
    if names.into_iter().any(|v|v.bytes().is_none()) || !Shape::Named("ssh_process").validate(process) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(process.to_vec()))
}

pub fn validate(section: &str, op: &str, args: &[u8], output: &[u8], error: bool) -> io::Result<()> {
    inherited(op,args)?;
    for (side,shape,bytes) in [("arguments",shape(section,op,false),args),
        ("output",if error {Shape::Value}else{shape(section,op,true)},output)] {
        if !shape.validate(bytes) {
            return Err(io::Error::new(io::ErrorKind::InvalidData,format!("native record {section}:{op} {side} does not match {shape:?}")))
        }
    }
    Ok(())
}
