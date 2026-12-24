//! The files part's read cache, moved here from the helper's cache.rs: files.read fills it, files.release ends a
//! lease.
//!
//! Verified local read cache. The state tree checks file contents; leases hold each returned path while it is used. Its
//! answers (a ready entry's path, a filled one's) go through the files part's I/O (source.rs `Io::cache`): a capture
//! records them, a replay answers them while its own cache, in its place, only holds data.
mod store;

use filestates::state::{Cached, CHUNK, PARK_BYTES, WriteBudget, hash::Hash};
use std::{collections::BTreeMap, fs::{self, File, FileTimes}, io, os::unix::fs::{DirBuilderExt, FileExt}, path::{Path, PathBuf}, sync::Arc, time::{Duration, SystemTime}};
use store::{Locked, Record, entries, error, guard, lock, same};

/// Incomplete entries expire after a day without a request or new data.
const GRACE: Duration = Duration::from_secs(24 * 60 * 60);
/// Cap on abandoned partial downloads when `limit == 0` disables completed-entry retention (512 MiB).
const PARTIAL_LIMIT: u64 = 512 << 20;
/// Bound active writers independently of completed-entry retention. Allow one maximum-size transfer.
const ACTIVE_DOWNLOADS: usize = 32;
const ACTIVE_BYTES: u64 = super::stream::SIZE;

/// Shared wall clock for requests, cleanup and outstanding writers.
pub type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Spec {
    pub host: String,
    pub path: Vec<u8>,
    pub revision: Vec<u8>,
    pub length: u64,
    /// The content's full digest its source said (`filestates::state::Digest`): part of its identity, and what its copy
    /// is checked against when it is filled and whenever it is used again. None: a copy only its tree root checks.
    pub digest: Option<filestates::state::Digest>,
}

impl Spec {
    /// Its identity: the protocol's own tree of its fields (messages `Value`), as the record holds it.
    fn bytes(&self) -> Vec<u8> {
        use messages::wire::Value;
        let mut bytes = Vec::new();
        Value::Map(vec![
            ("host".into(), Value::String(self.host.clone())), ("path".into(), Value::Bytes(self.path.clone())),
            ("revision".into(), Value::Bytes(self.revision.clone())), ("length".into(), Value::Unsigned(self.length)),
        ].into_iter().chain(self.digest.map(|digest| ("digest".into(), Value::Bytes(digest.to_vec())))).collect()).write(&mut bytes);
        bytes
    }
    pub fn name(&self) -> String { messages::sha256::hash(&self.bytes()).iter().map(|byte| format!("{byte:02x}")).collect() }
    fn count(&self) -> u64 { self.length.div_ceil(CHUNK as u64) }
    fn size(&self, index: u64) -> u64 { (self.length - index * CHUNK as u64).min(CHUNK as u64) }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ticket { pub id: u64, pub path: PathBuf }
#[derive(Debug)]
pub enum Open { Ready(Ticket), Pending(Writer) }
#[derive(Debug, PartialEq, Eq)]
pub struct Clean {
    /// Data bytes remaining, including protected entries that may exceed the cap.
    pub bytes: u64,
    pub removed: Vec<PathBuf>,
}
struct Lease { app: u64, _file: Option<Locked> }

pub struct Cache {
    root: PathBuf,
    limit: u64,
    clock: Clock,
    leases: BTreeMap<u64, Lease>,
    active: Vec<std::sync::Weak<u64>>,
    serial: u64,
    io: Arc<dyn super::source::Io>,
    /// Its transactions' stream in the files part's I/O: caches number in the order they open.
    stream: String,
}

impl Cache {
    /// A capture fixture's real cache, stable across helpers recording the same case. It is not a spelling
    /// substituted into replies: files.read, the app's read, and files.release all use these physical files.
    #[cfg(feature = "frames")]
    pub(super) fn fixture(base: &Path, pattern: &Path) -> io::Result<PathBuf> {
        use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
        let case = std::path::absolute(pattern)?.parent().ok_or(io::ErrorKind::InvalidInput)?.as_os_str().as_bytes().to_vec();
        let name: String = messages::sha256::hash(&case).iter().map(|byte| format!("{byte:02x}")).collect();
        let canonical = base.canonicalize()?;
        let mut path = base.to_path_buf();
        unsafe extern "C" { fn getuid() -> u32; }
        // SAFETY: getuid observes the executing account without pointers.
        let uid = unsafe { getuid() };
        for (index, name) in ["dt-journal", "cache", name.as_str()].into_iter().enumerate() {
            path.push(name);
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {},
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {},
                Err(error) => return Err(error),
            }
            let metadata = fs::symlink_metadata(&path)?;
            // The existing fixture journal can be readable; cached data and leases remain owner-only.
            let denied = if index == 0 { 0o022 } else { 0o077 };
            if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & denied != 0 {
                return Err(error(io::ErrorKind::PermissionDenied, "fixture cache directory is not owned and private"));
            }
        }
        let actual = path.canonicalize()?;
        let expected = canonical.join(path.strip_prefix(base).map_err(|_|io::ErrorKind::InvalidInput)?);
        if actual != expected {
            return Err(error(io::ErrorKind::PermissionDenied, "fixture cache directory leaves its physical root"));
        }
        Ok(actual)
    }

    /// Use an app-owned directory without other writers. Cache instances coordinate through OS locks.
    pub fn open(root: &Path, limit: u64, io: Arc<dyn super::source::Io>) -> io::Result<Self> {
        Self::open_with(root, limit, Arc::new(SystemTime::now), io)
    }

    /// The supplied clock also timestamps writes held beyond this cache instance's lifetime.
    pub fn open_with(root: &Path, limit: u64, clock: Clock, io: Arc<dyn super::source::Io>) -> io::Result<Self> {
        #[cfg(feature = "local")]
        let stream = {
            static OPENED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            format!("cache/{}", OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        };
        // Linked helpers share the app's process, but each has its own I/O capture and replay namespace.
        #[cfg(not(feature = "local"))]
        let stream = format!("cache/{}", io.sequence());
        let root = &io.place(root);
        fs::DirBuilder::new().recursive(true).mode(0o700).create(root)?;
        let metadata = fs::symlink_metadata(root)?;
        use std::os::unix::fs::PermissionsExt;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o022 != 0 {
            return Err(error(io::ErrorKind::InvalidInput, "cache directory is not private"));
        }
        let root = root.canonicalize()?;
        let _guard = guard(&root)?;
        Ok(Self { root, limit, clock, leases: BTreeMap::new(), active: Vec::new(), serial: 0, io, stream })
    }

    /// The entry for `spec`: ready (its path, leased to `app`) or for the caller to fill (Pending).
    pub fn begin(&mut self, app: u64, spec: Spec) -> io::Result<Open> {
        let (io, stream, name) = (self.io.clone(), self.stream.clone(), spec.name());
        let mut opened = None;
        let path = io.cache(&stream, "cache.begin", name.as_bytes(), &mut || {
            let open = self.start(app, spec.clone())?;
            let path = match &open { Open::Ready(ticket) => Some(ticket.path.clone()), Open::Pending(_) => None };
            opened = Some(open);
            Ok(path)
        })?;
        match (path, opened) {
            (None, Some(open @ Open::Pending(_))) => Ok(open),
            (Some(path), Some(Open::Ready(ticket))) => Ok(Open::Ready(Ticket { id: ticket.id, path })),
            // A replay of an entry an earlier run filled: its own cache has none, the answer is the recorded path.
            (Some(path), _) => Ok(Open::Ready(self.lease(app, path, None))),
            (None, _) => Err(error(io::ErrorKind::InvalidData, "the recorded entry to fill is ready here")),
        }
    }

    fn start(&mut self, app: u64, spec: Spec) -> io::Result<Open> {
        let _guard = guard(&self.root)?;
        let name = spec.name();
        let path = self.root.join(&name);
        if path.try_exists()? {
            let file = lock(&path, false, true)?;
            let mut record = Record::open(&self.root, &name, spec, false, (self.clock)())?;
            drop(_guard);
            if record.whole != Some(whole(file.try_clone()?, &record.spec)?) {
                return Err(error(io::ErrorKind::InvalidData, "completed cache data changed"));
            }
            let _guard = guard(&self.root)?;
            same(&file, &path)?;
            same(&record.file, &self.root.join(format!("{name}.record")))?;
            record.touch(&self.root)?;
            return Ok(Open::Ready(self.lease(app, path, Some(file))));
        }
        self.active.retain(|length| length.strong_count() > 0);
        let held: u64 = self.active.iter().filter_map(std::sync::Weak::upgrade).map(|length| *length).sum();
        if self.active.len() >= ACTIVE_DOWNLOADS || spec.length > ACTIVE_BYTES - held {
            return Err(error(io::ErrorKind::QuotaExceeded, "active download limit exceeded"));
        }
        let mut budget = WriteBudget::default();
        budget.charge(&File::open(&self.root)?, 1)?;
        let path = self.root.join(format!("{name}.download"));
        let file = match lock(&path, true, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                Record::request(&self.root, &name, &spec, (self.clock)())?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let mut record = Record::open(&self.root, &name, spec, true, (self.clock)())?;
        drop(_guard);
        // Parked data and legacy sparse tails must never determine how much the worker hashes.
        let length = file.metadata()?.len();
        record.prefix = record.prefix.min(length);
        if length > record.prefix { file.set_len(record.prefix)?; }
        let reservation = Arc::new(record.spec.length);
        self.active.push(Arc::downgrade(&reservation));
        Ok(Open::Pending(Writer { root: self.root.clone(), name, app, file, record, clock: self.clock.clone(),
            budget, _reservation: reservation, parked: Default::default() }))
    }

    /// A filled entry, verified against `hash`, as ready.
    pub fn finish(&mut self, writer: Writer, hash: Hash) -> io::Result<Ticket> {
        let (io, stream, name) = (self.io.clone(), self.stream.clone(), writer.name.clone());
        let (mut writer, mut ticket) = (Some(writer), None);
        let path = io.cache(&stream, "cache.finish", name.as_bytes(), &mut || {
            let done = self.complete(writer.take().expect("a cache entry finishes once"), hash)?;
            let path = done.path.clone();
            ticket = Some(done);
            Ok(Some(path))
        })?.ok_or_else(|| error(io::ErrorKind::InvalidData, "a finished cache entry has a path"))?;
        Ok(Ticket { id: ticket.ok_or_else(|| error(io::ErrorKind::InvalidData, "the cache entry did not finish here"))?.id, path })
    }

    fn complete(&mut self, mut writer: Writer, hash: Hash) -> io::Result<Ticket> {
        assert_eq!(self.root, writer.root, "writer belongs to another cache");
        if whole(writer.file()?, &writer.record.spec)? != hash { return Err(error(io::ErrorKind::InvalidData, "cache state tree root differs")); }
        let _guard = guard(&self.root)?;
        let path = self.root.join(&writer.name);
        let partial = self.root.join(format!("{}.download", writer.name));
        same(&writer.file, &partial)?;
        same(&writer.record.file, &self.root.join(format!("{}.record", writer.name)))?;
        if path.try_exists()? { return Err(error(io::ErrorKind::AlreadyExists, "cache entry already completed")); }
        writer.file.sync_all()?;
        writer.record.complete(hash)?;
        writer.record.touch(&self.root)?;
        fs::rename(&partial, &path)?;
        File::open(&self.root)?.sync_all()?;
        // Re-locking a locked handle has platform-dependent semantics. Directory ownership excludes eviction
        // while the exclusive writer lock is replaced by a fresh shared lease.
        writer.file.unlock()?;
        let file = lock(&path, false, true)?;
        Ok(self.lease(writer.app, path, Some(file)))
    }

    fn lease(&mut self, app: u64, path: PathBuf, file: Option<Locked>) -> Ticket {
        self.serial = self.serial.checked_add(1).expect("cache lease id exhausted");
        assert!(self.leases.insert(self.serial, Lease { app, _file: file }).is_none(), "cache lease id reused");
        Ticket { id: self.serial, path }
    }

    pub fn release(&mut self, app: u64, id: u64) -> bool {
        if self.leases.get(&id).is_none_or(|lease| lease.app != app) { return false; }
        self.leases.remove(&id);
        true
    }

    /// Immediately removes an invalidated partial entry (e.g., protocol violation or hash mismatch).
    pub fn discard(&mut self, writer: Writer) -> io::Result<()> {
        assert_eq!(self.root, writer.root, "writer belongs to another cache");
        let _guard = guard(&self.root)?;
        let partial = self.root.join(format!("{}.download", writer.name));
        if same(&writer.file, &partial).is_ok() {
            let _ = fs::remove_file(&partial);
        }
        for suffix in ["record", "record.new"] {
            let record = self.root.join(format!("{}.{suffix}", writer.name));
            let _ = fs::remove_file(record);
        }
        drop(writer);
        Ok(())
    }

    /// Call after reads/releases and periodically for abandoned partials. Pinned bytes can exceed the limit.
    pub fn clean(&mut self) -> io::Result<Clean> {
        let _guard = guard(&self.root)?;
        let now = (self.clock)();
        let mut entries = entries(&self.root)?;
        entries.sort_by_key(|entry| (entry.used, entry.name.clone(), entry.partial));
        let mut result = Clean { bytes: 0, removed: Vec::new() };
        for entry in &entries { result.bytes = result.bytes.checked_add(entry.length).ok_or_else(|| error(io::ErrorKind::InvalidData, "cache byte count overflow"))?; }
        // Partial cleanup is separate from LRU: an active or recent partial is kept for its download to resume, and is
        // evicted for size only last (below).
        let mut resumable = Vec::new();
        for partial in [true, false] {
            for entry in entries.iter().filter(|entry| entry.partial == partial) {
                // Zero disables retention, including empty entries whose byte count already meets the cap.
                if !partial && self.limit != 0 && result.bytes <= self.limit { continue; }
                let file = match lock(&entry.path, false, false) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(error) => return Err(error),
                };
                same(&file, &entry.path)?;
                if partial {
                    let activity = match fs::metadata(self.root.join(format!("{}.record", entry.name))) {
                        Ok(metadata) => metadata.modified()?,
                        // A crash may leave the data file before its initial record was published.
                        Err(error) if error.kind() == io::ErrorKind::NotFound => file.metadata()?.modified()?,
                        Err(error) => return Err(error),
                    };
                    let activity = activity.max(file.metadata()?.modified()?);
                    if !now.duration_since(activity).is_ok_and(|age| age >= GRACE) { resumable.push((activity, entry)); continue; }
                }
                self.remove(entry, &mut result)?;
            }
        }
        // Still over the limit with what LRU could evict gone: the partials no download holds go too, the oldest first,
        // so downloads left unfinished (a host's declared sizes, up to the read's bound) never hold the disk past the
        // limit for their grace. One a writer holds stays (its lock).
        let partial_limit = if self.limit == 0 { PARTIAL_LIMIT } else { self.limit };
        if result.bytes > partial_limit {
            resumable.sort_by_key(|(activity, entry)| (*activity, entry.name.clone()));
            for (_, entry) in resumable {
                if result.bytes <= partial_limit { break }
                let file = match lock(&entry.path, false, false) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(error) => return Err(error),
                };
                same(&file, &entry.path)?;
                self.remove(entry, &mut result)?;
            }
        }
        File::open(&self.root)?.sync_all()?;
        Ok(result)
    }

    /// Removes `entry` (its data and records), counted in `result`. The caller holds its lock and the cache's guard.
    fn remove(&self, entry: &store::Entry, result: &mut Clean) -> io::Result<()> {
        fs::remove_file(&entry.path)?;
        for suffix in ["record", "record.new"] {
            let record = self.root.join(format!("{}.{suffix}", entry.name));
            match fs::remove_file(record) { Ok(()) => {}, Err(e) if e.kind() == io::ErrorKind::NotFound => {}, Err(e) => return Err(e) }
        }
        result.bytes -= entry.length;
        result.removed.push(entry.path.clone());
        Ok(())
    }
}

pub struct Writer {
    root: PathBuf,
    name: String,
    app: u64,
    file: Locked,
    record: Record,
    budget: WriteBudget,
    _reservation: Arc<u64>,
    parked: std::collections::BTreeSet<u64>,
    clock: Clock,
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Writer").field("spec", &self.record.spec).finish_non_exhaustive()
    }
}

impl Writer {
    pub fn spec(&self) -> &Spec { &self.record.spec }

    pub fn progress(&mut self, prefix: u64) {
        self.record.prefix = prefix.min(self.record.spec.length);
    }

    /// Seed only from bytes actually copied. Check the same reserve as for network writes.
    pub fn seed(&mut self, mut source: File) -> io::Result<()> {
        use std::io::Read;
        let mut buffer = vec![0; 128 << 10];
        while self.record.prefix < self.record.spec.length {
            let take = (self.record.spec.length - self.record.prefix).min(buffer.len() as u64) as usize;
            let n = source.read(&mut buffer[..take])?;
            if n == 0 { break }
            self.budget.charge(&self.file, n as u64)?;
            self.file.write_all_at(&buffer[..n], self.record.prefix)?;
            self.record.prefix += n as u64;
        }
        Ok(())
    }

    /// Its state chunks.
    pub fn count(&self) -> u64 { self.record.spec.count() }

    /// A read-write handle for `Cached`. Keep this writer until the replica is dropped and the entry is finalized.
    pub fn file(&self) -> io::Result<File> { self.file.try_clone() }

    /// Writes a chunk at its state offset. Integrity belongs to the state tree, never a second block protocol.
    pub fn put(&mut self, index: u64, bytes: &[u8]) -> io::Result<()> {
        if index >= self.record.spec.count() || bytes.len() as u64 != self.record.spec.size(index) {
            return Err(error(io::ErrorKind::InvalidInput, "chunk index or length differs"));
        }
        let offset = index * CHUNK as u64;
        if offset > self.record.prefix + PARK_BYTES {
            return Err(error(io::ErrorKind::InvalidInput, "chunk outside download window"));
        }
        self.budget.charge(&self.file, bytes.len() as u64)?;
        self.file.write_all_at(bytes, offset)?;
        if offset > self.record.prefix {
            self.parked.insert(index);
        } else {
            self.record.prefix = self.record.prefix.max(offset + bytes.len() as u64);
            while self.parked.remove(&(self.record.prefix / CHUNK as u64)) {
                self.record.prefix = (self.record.prefix + CHUNK as u64).min(self.record.spec.length);
            }
        }
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // Persist the contiguous prefix before the data lock is released.
        let _ = self.record.checkpoint();
        let now = (self.clock)();
        let activity = self.record.file.metadata().and_then(|m| m.modified()).map_or(now, |last| last.max(now));
        let _ = self.record.file.set_times(FileTimes::new().set_modified(activity));
    }
}

/// A copy's tree root, once its length and (when its source said one) its full digest are what `spec` says.
fn whole(file: File, spec: &Spec) -> io::Result<Hash> {
    if file.metadata()?.len() != spec.length { return Err(error(io::ErrorKind::InvalidData, "cache length changed")); }
    let (state, digest) = Cached::open_with_digest(file)?;
    if spec.digest.is_some_and(|expected| expected != digest) { return Err(error(io::ErrorKind::InvalidData, "cache content digest differs")); }
    Ok(state.root())
}
