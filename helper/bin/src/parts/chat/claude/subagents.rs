//! What Claude Code keeps of its running subagents, in a folder beside the parent's transcript
//! (`<session>/subagents/`, 2.1.358): `agent-<id>.meta.json`, whose `description` is the task the parent gave it and whose
//! `toolUseId` the call that started it, and `agent-<id>.jsonl`, its own transcript, whose assistant records count tokens
//! as the parent's do. The hooks and the parent's transcript say which run (`super::agents`); this only adds to those.
use super::{super::json, text, spent};
use crate::{parts::work::LazyWorker, tape::Tape, value::{self, View}};
use std::{collections::BTreeMap, fs::File, io::{self, Read, Seek, SeekFrom}, os::unix::ffi::{OsStrExt, OsStringExt}, path::{Path, PathBuf}};

/// How long (ms) after a read the next begins, while a chat with running subagents is on a client's screen.
const PACE: u64 = 2000;
/// Longest meta file read, and how much of a transcript's end: its last record of the model's is usually in the first,
/// one before a large tool result in the second.
const META: u64 = 65_536;
const TAILS: [u64; 2] = [262_144, 4_194_304];
/// Meta reads that found none before the agent goes without a task.
const MISSES: u8 = 3;

/// What was read of one subagent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Known {
    pub name: Option<String>,
    /// The parent's call that started it.
    pub call: Option<String>,
    /// The tokens in its context.
    pub tokens: Option<u64>,
    misses: u8,
    /// Its transcript's length when last read.
    length: u64,
}

/// An agent id Claude could name a file with: nothing that leaves the folder.
fn safe(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// A regular file's last `size` bytes, or nothing.
fn tail(path: &Path, size: u64) -> Option<Vec<u8>> {
    let length = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?.len();
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(length.saturating_sub(size))).ok()?;
    let mut bytes = Vec::new();
    file.take(size).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The tokens the newest record of the model's counts, among the lines of a transcript's end.
fn tokens(end: &[u8]) -> Option<u64> {
    end.split(|byte| *byte == b'\n').rev()
        .filter(|line| line.windows(11).any(|word| word == b"\"assistant\""))
        .filter_map(|line| json::read(line).ok())
        .find_map(|root| spent(root.get("message").filter(|_| text(&root, "type") == Some("assistant"))?.get("usage")?))
        .filter(|tokens| *tokens > 0)
}

/// Reads what is new of one agent: a meta file until it gave a task, a transcript that grew.
fn look(folder: &Path, id: &str, mut known: Known) -> Known {
    if known.name.is_none() && known.misses < MISSES {
        let meta = Some(folder.join(format!("agent-{id}.meta.json"))).filter(|path| std::fs::metadata(path).is_ok_and(|file| file.len() <= META))
            .and_then(|path| json::read(&tail(&path, META)?).ok());
        let word = |key| meta.as_ref().and_then(|meta| text(meta, key)).map(str::trim).filter(|word| !word.is_empty());
        (known.name, known.call) = (word("description").map(super::task), word("toolUseId").map(str::to_owned));
        known.misses += u8::from(known.name.is_none());
    }
    let transcript = folder.join(format!("agent-{id}.jsonl"));
    let length = std::fs::metadata(&transcript).map_or(0, |file| file.len());
    if length != known.length {
        known.length = length;
        let found = TAILS.iter().find_map(|size| tokens(&tail(&transcript, *size)?));
        known.tokens = found.or(known.tokens);
    }
    known
}

fn encode(id: &str, known: &Known) -> messages::api::SystemValue {
    value::list(vec![value::text(id), value::text(known.name.as_deref().unwrap_or_default()), value::text(known.call.as_deref().unwrap_or_default()),
        value::unsigned(known.tokens.unwrap_or(0)), value::unsigned(known.misses.into()), value::unsigned(known.length)])
}

fn decode(row: View) -> Option<(String, Known)> {
    let parts = row.array()?.collect::<Vec<_>>();
    let [id, name, call, tokens, misses, length] = parts[..] else { return None };
    let some = |word: &str| (!word.is_empty()).then(|| word.to_owned());
    Some((id.string()?.to_owned(), Known { name: some(name.string()?), call: some(call.string()?), tokens: tokens.unsigned().filter(|tokens| *tokens > 0),
        misses: misses.unsigned()?.try_into().ok()?, length: length.unsigned()? }))
}

fn rows(bytes: &[u8]) -> Option<Vec<(String, Known)>> {
    let value = value::read(bytes).ok()?;
    value::view(&value).array()?.map(decode).collect()
}

/// A running subagent and its parent's transcript.
pub(crate) type Running = (PathBuf, String);

pub(crate) struct Reader {
    tape: Tape,
    section: String,
    worker: LazyWorker<Vec<u8>>,
    /// Whether this helper reads them: not in a recording from before it did, whose chats then stay as they were.
    active: Option<bool>,
    serial: u64,
    reading: bool,
    next: u64,
    known: BTreeMap<String, Known>,
}

impl Reader {
    pub fn new(tape: Tape, section: String) -> Self {
        let worker = LazyWorker::new(1, tape.clone(), section.clone());
        Self { tape, section, worker, active: None, serial: 0, reading: false, next: 0, known: BTreeMap::new() }
    }

    pub fn active(&mut self) -> bool {
        *self.active.get_or_insert_with(|| !self.tape.replaying() || self.tape.holds(&format!("{}/worker", self.section)))
    }

    pub fn known(&self, id: &str) -> Option<&Known> {
        self.known.get(id)
    }

    /// When `step` has something to begin, with `running` what a client sees run.
    pub fn deadline(&self, running: &[Running]) -> Option<u64> {
        (self.active != Some(false) && !self.reading && !self.worker.is_closed() && running.iter().any(|(_, id)| safe(id))).then_some(self.next)
    }

    /// Takes what was read, and begins the next read when it is time. Whether anything known changed.
    pub fn step(&mut self, now: u64, running: &[Running]) -> io::Result<bool> {
        let mut changed = false;
        for (_, read) in self.worker.step()? {
            self.reading = false;
            for (id, known) in rows(&read?).ok_or(io::ErrorKind::InvalidData)? {
                changed |= self.known.get(&id).is_none_or(|old| (&old.name, &old.call, old.tokens) != (&known.name, &known.call, known.tokens));
                self.known.insert(id, known);
            }
        }
        if self.deadline(running).is_none_or(|at| now < at) || !self.active() {
            return Ok(changed);
        }
        self.known.retain(|id, _| running.iter().any(|(_, running)| running == id));
        self.next = now.saturating_add(PACE);
        let query = value::list(running.iter().filter(|(_, id)| safe(id)).map(|(transcript, id)| {
            value::list(vec![value::bytes(transcript.as_os_str().as_bytes()), encode(id, &self.known.get(id).cloned().unwrap_or_default())])
        }).collect()).encoded();
        self.serial += 1;
        let (tape, section) = (self.tape.clone(), format!("{}/{}", self.section, self.serial));
        self.worker.submit(self.serial, move || tape.call(&section, "read", query.clone(), || read(&query)))?;
        self.reading = true;
        Ok(changed)
    }

    pub fn descriptors(&self) -> Vec<(crate::io::Descriptor, bool)> {
        self.worker.descriptors()
    }
    pub fn close(&mut self) {
        self.worker.close()
    }
    pub fn finish(&mut self) -> io::Result<bool> {
        self.worker.finish()
    }
}

fn read(query: &[u8]) -> io::Result<Vec<u8>> {
    let query = value::read(query)?;
    let rows = value::view(&query).array().ok_or(io::ErrorKind::InvalidData)?.map(|row| {
        let mut parts = row.array()?;
        let transcript = PathBuf::from(std::ffi::OsString::from_vec(parts.next()?.bytes()?.to_vec()));
        let (id, known) = decode(parts.next()?)?;
        // `<session>.jsonl` keeps its agents in `<session>/subagents`.
        Some(encode(&id, &look(&transcript.with_extension("").join("subagents"), &id, known)))
    }).collect::<Option<Vec<_>>>().ok_or(io::ErrorKind::InvalidData)?;
    Ok(value::list(rows).encoded())
}

#[cfg(test)]
#[path = "subagents.test.rs"]
mod tests;
