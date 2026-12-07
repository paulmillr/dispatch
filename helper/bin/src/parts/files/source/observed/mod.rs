//! Actual source-file observations, disk-job readiness and read-cache answers, kept on the reactor's tape (tape.rs).
//! File bytes are spooled to disk during replay; the replay's own cache lives in its scratch.
mod tape;
mod model;
pub use tape::owns;
use super::{self as api, Io, Metadata};
use std::{ffi::OsString, fs, io, os::unix::ffi::OsStringExt, path::{Path, PathBuf}, sync::{Arc, Mutex, atomic::{AtomicU64, Ordering::Relaxed}}};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Request { Open(Vec<u8>), Metadata, Read(u64, usize), Close, Queue, Ready, Cache(&'static str, Vec<u8>) }
enum Value { Unit, Metadata(Metadata), Bytes(Vec<u8>), Path(Option<Vec<u8>>) }
enum Mode { Record(tape::Recorder), Replay(tape::Replay) }
struct Shared { private: Mutex<Option<PathBuf>>, mode: Mutex<Mode>, clock: AtomicU64, tick: AtomicU64, next: AtomicU64, owners:Mutex<std::collections::BTreeMap<(String,u64),u64>>, jobs: AtomicU64, error: Mutex<Option<String>>, scratch: Option<PathBuf> }

#[derive(Clone)]
pub struct Files(Arc<Shared>);

impl Files {
    pub fn record(tape: crate::tape::Tape) -> Self { Self::new(Mode::Record(tape::Recorder::new(tape)), None) }
    /// From a tape's rows (the files part's own: `owns`; others are left to their parts).
    pub fn replay(rows: Vec<captures::trace::Record>, scratch: &Path, stable: bool) -> io::Result<Self> {
        Ok(Self::new(Mode::Replay(tape::Replay::new(rows, scratch, stable)?), Some(scratch.join("cache"))))
    }
    fn new(mode: Mode, scratch: Option<PathBuf>) -> Self {
        Self(Arc::new(Shared { private: Default::default(), mode: Mutex::new(mode), clock: AtomicU64::new(0), tick: AtomicU64::new(0), next: AtomicU64::new(0), owners:Default::default(), jobs: AtomicU64::new(1), error: Mutex::new(None), scratch }))
    }
    fn call(&self, stream: &str, request: &Request, live: impl FnOnce() -> io::Result<Value>) -> io::Result<Value> {
        match &mut *self.0.mode.lock().unwrap() {
            Mode::Record(recorder) => recorder.call(stream, self.0.clock.load(Relaxed), self.0.tick.load(Relaxed), request, live()),
            Mode::Replay(replay) => replay.call(stream, request),
        }
    }
    fn close(&self, stream: &str) {
        if let Err(error) = self.call(stream, &Request::Close, || Ok(Value::Unit)) {
            let mut first = self.0.error.lock().unwrap();
            if first.is_none() { *first = Some(error.to_string()); }
        }
    }
    pub fn finish(&self) -> io::Result<()> {
        if let Some(error) = self.0.error.lock().unwrap().as_ref() { return Err(io::Error::other(error.clone())) }
        match &mut *self.0.mode.lock().unwrap() {
            Mode::Record(recorder) => recorder.finish(), Mode::Replay(replay) => replay.finish(),
        }
    }
}

impl Io for Files {
    fn sequence(&self) -> u64 {
        self.0.jobs.fetch_update(Relaxed,Relaxed,|id|id.checked_add(1)).expect("source job id exhausted")
    }
    fn private(&self, root: &Path) -> io::Result<()> { api::protect(&mut self.0.private.lock().unwrap(), root) }
    fn finish(&self) -> io::Result<()> { Files::finish(self) }
    fn place(&self, root: &Path) -> PathBuf { self.0.scratch.clone().unwrap_or_else(|| root.to_path_buf()) }
    fn cache(&self, stream: &str, op: &str, args: &[u8], live: &mut dyn FnMut() -> io::Result<Option<PathBuf>>) -> io::Result<Option<PathBuf>> {
        let op = match op { "cache.begin" => "cache.begin", "cache.finish" => "cache.finish", _ => return Err(io::Error::other("unknown cache transaction")) };
        let request = Request::Cache(op, args.to_vec());
        let value = match &mut *self.0.mode.lock().unwrap() {
            Mode::Record(recorder) => {
                let result = live().map(|path| Value::Path(path.map(|path| path.into_os_string().into_vec())));
                recorder.call(stream, self.0.clock.load(Relaxed), self.0.tick.load(Relaxed), &request, result)?
            }
            Mode::Replay(replay) => {
                // The work happens in the replay's own cache; the answer is the recorded one.
                let _ = live();
                replay.call(stream, &request)?
            }
        };
        match value {
            Value::Path(path) => Ok(path.map(|path| PathBuf::from(OsString::from_vec(path)))),
            _ => Err(io::Error::other("cache observation has the wrong type")),
        }
    }
    fn clock(&self, now: u64) {
        assert!(now >= self.0.clock.swap(now, Relaxed), "file I/O clock is monotonic");
        assert_ne!(self.0.tick.fetch_add(1, Relaxed), u64::MAX, "file pass counter fits u64");
    }
    fn open(&self, owner:(&str,u64), path:&Path)->io::Result<Box<dyn api::File>>{
        let ordinal={let mut owners=self.0.owners.lock().unwrap();let ordinal=owners.entry((owner.0.into(),owner.1)).or_default();let value=*ordinal;*ordinal=ordinal.checked_add(1).expect("source owner ordinal exhausted");value};
        let allocated=self.0.next.fetch_add(1,Relaxed);
        let id=match &mut *self.0.mode.lock().unwrap(){
            Mode::Record(recorder)=>recorder.bind(owner,ordinal,allocated)?,
            Mode::Replay(replay)=>replay.bind(owner,ordinal)?.unwrap_or(allocated),
        };
        let stream=format!("file/{id}");
        let mut file = None;
        let result = self.call(&stream, &Request::Open(path.as_os_str().as_encoded_bytes().to_vec()), || {
            file = Some(api::open(path, self.0.private.lock().unwrap().as_deref())?); Ok(Value::Unit)
        });
        if let Err(error) = result { self.close(&stream); return Err(error) }
        Ok(Box::new(Handle { io: self.clone(), stream, file }))
    }
    fn job(&self, id: u64, ready: bool, now: u64) -> io::Result<Option<u64>> {
        assert!(now >= self.0.clock.swap(now, Relaxed), "file I/O clock is monotonic");
        let stream = format!("job/{id}");
        let request = if ready { Request::Ready } else { Request::Queue };
        match &mut *self.0.mode.lock().unwrap() {
            Mode::Record(recorder) => { recorder.call(&stream, now, self.0.tick.load(Relaxed), &request, Ok(Value::Unit))?; Ok(None) }
            Mode::Replay(replay) => replay.job(&stream, &request, now, self.0.tick.load(Relaxed)),
        }
    }
}

struct Handle { io: Files, stream: String, file: Option<fs::File> }
impl std::fmt::Debug for Handle {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { out.debug_struct("File").field("stream", &self.stream).finish() }
}
impl api::File for Handle {
    fn metadata(&self) -> io::Result<Metadata> {
        match self.io.call(&self.stream, &Request::Metadata, || {
            Ok(Value::Metadata(api::File::metadata(self.file.as_ref().expect("a recording file is open"))?))
        })? {
            Value::Metadata(value) => Ok(value), _ => Err(io::Error::other("file metadata observation has the wrong type")),
        }
    }
}
impl state::Source for Handle {
    fn length(&self) -> io::Result<u64> { Ok(api::File::metadata(self)?.size) }
    fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize> {
        match self.io.call(&self.stream, &Request::Read(offset, data.len()), || {
            use std::os::unix::fs::FileExt;
            let mut bytes = vec![0; data.len()];
            let read = FileExt::read_at(self.file.as_ref().expect("a recording file is open"), &mut bytes, offset)?;
            bytes.truncate(read); Ok(Value::Bytes(bytes))
        })? {
            Value::Bytes(bytes) if bytes.len() <= data.len() => { data[..bytes.len()].copy_from_slice(&bytes); Ok(bytes.len()) }
            _ => Err(io::Error::other("file read observation has the wrong type or length")),
        }
    }
}
impl Drop for Handle { fn drop(&mut self) { self.io.close(&self.stream) } }
