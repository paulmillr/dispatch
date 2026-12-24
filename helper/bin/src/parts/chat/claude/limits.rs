//! `chat.limits` for Claude (019 helper/harnesses/claude/src/limits.rs): the claude.ai plan's usage windows, read only
//! when a client asks. Claude Code gives them to its status line command alone, so a read sets one in the session's own
//! `.claude/settings.local.json` (that folder's file alone, above the user's and the project's settings), takes the
//! session's one run of it and puts the file back, byte for byte. The command is the installed hook's; Claude's JSON comes
//! in like a hook's and only `rate_limits` is kept. A status line that arrives with no read waiting was left by a helper
//! that died mid-read: its entry is taken out again (`repair`). docs/security.md, Agent chat.
use json::Json;
use messages::api::ChatLimitWindow;
use std::{io, path::{Path, PathBuf}};
use super::super::write::{self, Expected, Guard};

/// How long Claude Code gets to run the command it was just given (ms).
pub(crate) const WAIT: u64 = 5_000;
/// More than any settings file a person keeps; a larger one is left alone.
const LARGEST: u64 = 1_048_576;
const FILE: &str = "settings.local.json";

fn failure(code: &str, message: &str) -> io::Error { io::Error::other(format!("{code}: {message}")) }
fn invalid() -> io::Error { failure("settings", "The folder's Claude settings could not be read") }

/// The JSON Claude Code gives a status line: no hook event, and the session's `workspace`.
pub(crate) fn status_line(root: &Json) -> bool {
    root.get("hook_event_name").is_none() && matches!(root.get("workspace"), Some(Json::Object(_)))
}

fn real(value: &Json) -> Option<f64> {
    match value { Json::Number(n) => Some(*n as f64), Json::Decimal(text) => text.parse().ok(), _ => None }.filter(|n: &f64| n.is_finite())
}

/// The windows of a status line's `rate_limits`; each may be absent, and the object too.
pub(crate) fn windows(root: &Json) -> Vec<ChatLimitWindow> {
    let Some(limits) = root.get("rate_limits") else { return Vec::new() };
    ["five_hour", "seven_day"].into_iter().filter_map(|name| {
        let window = limits.get(name)?;
        let used = real(window.get("used_percentage")?).filter(|n| (0.0..=1000.0).contains(n))?;
        let resets = real(window.get("resets_at")?).filter(|n| *n > 0.0 && *n < 1e12)?;
        Some(ChatLimitWindow { name: name.into(), used: Some(used.round() as u32), resets_at: Some(resets as i64), group: None })
    }).collect()
}

fn entry(root: &Json) -> Option<&str> { root.get("statusLine")?.get("command")?.text() }

/// `before` with the status line set. A folder with a status line of its own is left alone.
pub(crate) fn with_status_line(before: Option<&[u8]>, command: &str) -> io::Result<Vec<u8>> {
    let mut fields = match before {
        None => Vec::new(),
        Some(bytes) => match Json::parse(std::str::from_utf8(bytes).map_err(|_| invalid())?).map_err(|_| invalid())? {
            Json::Object(fields) => fields,
            _ => return Err(invalid()),
        },
    };
    if fields.iter().any(|(key, _)| key == "statusLine") { return Err(failure("unavailable", "This folder has its own Claude status line")) }
    fields.push(("statusLine".into(), Json::Object(vec![("type".into(), Json::Text("command".into())), ("command".into(), Json::Text(command.into()))])));
    Ok((Json::Object(fields).write_pretty(false) + "\n").into_bytes())
}

/// `current` without a status line running `command`: None when it holds no such entry, empty when nothing is left.
pub(crate) fn without_status_line(current: &[u8], command: &str) -> Option<Vec<u8>> {
    let Json::Object(fields) = Json::parse(std::str::from_utf8(current).ok()?).ok()? else { return None };
    let ours=entry(&Json::Object(fields.clone())).is_some_and(|line|line==command||(line.starts_with(&format!("{command} '"))&&line.ends_with('\'')));
    if !ours { return None }
    let kept = fields.into_iter().filter(|(key, _)| key != "statusLine").collect::<Vec<_>>();
    Some(if kept.is_empty() { Vec::new() } else { (Json::Object(kept).write_pretty(false) + "\n").into_bytes() })
}

/// 019 limits::reading_command: prefer this requester's live route, if one is available.
pub(crate) fn reading_command(command:&str,route:Option<&Path>)->io::Result<String>{
    Ok(match route {
        Some(route)=>format!("{command} '{}'",route.to_str().ok_or_else(invalid)?.replace('\'',"'\\''")),
        None=>command.into(),
    })
}

/// What a read changed, for `restore` to put back.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Written { pub folder: PathBuf, pub made_folder: bool, pub before: Option<Vec<u8>>, pub after: Vec<u8> }

/// The file as `found` read it (its bytes and identity; none: absent), replaced by `bytes` as one atomic, guarded write
/// (chat write.rs, as the installs write and 0.1.11 wrote this file): what changed it since that read is never
/// overwritten, and an interrupted write never leaves it cut short.
fn put(path: &Path, found: Option<&(Vec<u8>, Guard)>, bytes: &[u8]) -> io::Result<()> {
    match found {
        Some((before, guard)) => write::write(path, bytes, 0o600, Expected::Same(*guard), None, Some(before)),
        None => write::write(path, bytes, 0o600, Expected::Absent, None, None),
    }
}

/// The settings file of `folder` (its bytes and identity, unchanged while read), if it is one this module may read.
fn current(path: &Path) -> io::Result<Option<(Vec<u8>, Guard)>> {
    let identity = |metadata: &std::fs::Metadata| -> io::Result<Guard> {
        use std::os::unix::fs::MetadataExt;
        let ns = |seconds: i64, nanos: i64| seconds.checked_mul(1_000_000_000).and_then(|n| n.checked_add(nanos)).ok_or_else(invalid);
        Ok(Guard { kind: Some(messages::api::FilesKind::FILE), size: Some(metadata.size()), device: Some(metadata.dev()), inode: Some(metadata.ino()),
            modified_ns: Some(ns(metadata.mtime(), metadata.mtime_nsec())?), changed_ns: Some(ns(metadata.ctime(), metadata.ctime_nsec())?) })
    };
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= LARGEST => {
            let (guard, bytes) = (identity(&metadata)?, std::fs::read(path)?);
            if identity(&std::fs::symlink_metadata(path)?)? != guard { return Err(invalid()) }
            Ok(Some((bytes, guard)))
        }
        Ok(_) => Err(invalid()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Sets the status line in `directory`'s `.claude/settings.local.json` (made if missing).
pub(crate) fn set(directory: &Path, command: &str) -> io::Result<Written> {
    let folder = directory.join(".claude");
    let made_folder = match std::fs::symlink_metadata(&folder) {
        Ok(metadata) if metadata.is_dir() => false,
        Ok(_) => return Err(invalid()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => { std::fs::create_dir(&folder)?; true }
        Err(error) => return Err(error),
    };
    let path = folder.join(FILE);
    let written = current(&path).and_then(|found| {
        let after = with_status_line(found.as_ref().map(|(bytes, _)| bytes.as_slice()), command)?;
        put(&path, found.as_ref(), &after)?;
        Ok(Written { folder: folder.clone(), made_folder, before: found.map(|(bytes, _)| bytes), after })
    });
    if written.is_err() && made_folder { let _ = std::fs::remove_dir(&folder); }
    written
}

/// Puts the file back as it was, if it still holds what the read wrote (else the next status line repairs it); a folder
/// the read made goes too, when empty.
pub(crate) fn restore(written: &Written) -> io::Result<()> {
    let path = written.folder.join(FILE);
    if let Some(found) = current(&path)?.filter(|(bytes, _)| *bytes == written.after) {
        match &written.before {
            Some(bytes) => put(&path, Some(&found), bytes)?,
            None => write::remove(&path, Expected::Same(found.1), Some(&found.0))?,
        }
    }
    if written.made_folder { let _ = std::fs::remove_dir(&written.folder); }
    Ok(())
}

/// Takes a dead read's status line out of `folder`: only an entry running exactly `command`.
pub(crate) fn repair(folder: &Path, command: &str) -> io::Result<()> {
    let path = folder.join(".claude").join(FILE);
    let Some(found) = current(&path)? else { return Ok(()) };
    let Some(kept) = without_status_line(&found.0, command) else { return Ok(()) };
    if kept.is_empty() { write::remove(&path, Expected::Same(found.1), Some(&found.0)) } else { put(&path, Some(&found), &kept) }
}

/// A `Written` through the tape.
pub(crate) fn encode(written: &Written) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    use crate::value;
    value::map(vec![("folder", value::bytes(written.folder.as_os_str().as_bytes())), ("made", value::boolean(written.made_folder)),
        ("before", written.before.as_deref().map_or_else(value::null, value::bytes)), ("after", value::bytes(&written.after))]).encoded()
}

pub(crate) fn decode(bytes: &[u8]) -> io::Result<Written> {
    use std::os::unix::ffi::OsStrExt;
    use crate::value;
    let owned = value::read(bytes)?;
    let view = value::view(&owned);
    let bytes = |key| view.get(key).and_then(value::View::bytes).ok_or(io::ErrorKind::InvalidData);
    Ok(Written {
        folder: PathBuf::from(std::ffi::OsStr::from_bytes(bytes("folder")?)),
        made_folder: view.get("made").and_then(value::View::boolean).ok_or(io::ErrorKind::InvalidData)?,
        before: view.get("before").filter(|before| !before.is_null()).map(|before| before.bytes().map(<[u8]>::to_vec).ok_or(io::ErrorKind::InvalidData)).transpose()?,
        after: bytes("after")?.to_vec(),
    })
}

#[cfg(test)]
#[path = "limits.test.rs"]
mod tests;
