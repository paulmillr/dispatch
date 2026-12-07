//! The source file observations, separate from the derived download cache. Recorders wrap this boundary, including
//! each later chunk read; a prepared hash tree does not imply the file stayed unchanged.
use std::{fs, io, os::unix::fs::MetadataExt, path::{Path, PathBuf}};

#[cfg(feature = "capture")]
#[path = "source/observed/mod.rs"]
mod observed;
#[cfg(feature = "capture")]
pub use observed::{Files as Observed, owns};

/// A reactor's source I/O: observed on its tape while it records, else this host's files as they are.
#[cfg_attr(not(feature = "capture"), allow(unused_variables))]
pub fn configured(tape: &crate::tape::Tape) -> std::sync::Arc<dyn Io> {
    #[cfg(feature = "capture")]
    if tape.recording() { return std::sync::Arc::new(Observed::record(tape.clone())) }
    std::sync::Arc::new(Native::default())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub regular: bool,
    pub size: u64,
    pub device: u64,
    pub inode: u64,
    pub modified: i128,
    pub changed: i128,
}

pub trait File: state::Source + Sync {
    fn metadata(&self) -> io::Result<Metadata>;
}

impl File for fs::File {
    fn metadata(&self) -> io::Result<Metadata> {
        let value = fs::File::metadata(self)?;
        Ok(Metadata { regular: value.is_file(), size: value.len(), device: value.dev(), inode: value.ino(),
            modified: i128::from(value.mtime()) * 1_000_000_000 + i128::from(value.mtime_nsec()),
            changed: i128::from(value.ctime()) * 1_000_000_000 + i128::from(value.ctime_nsec()) })
    }
}

pub trait Io: Send + Sync {
    /// One job namespace shared by every consumer of this source recorder.
    fn sequence(&self) -> u64;
    /// Account-owned subtrees must be opened through pinned private descriptors.
    fn private(&self, root: &Path) -> io::Result<()>;
    fn open(&self, owner: (&str,u64), path: &Path) -> io::Result<Box<dyn File>>;
    fn clock(&self, _now: u64) {}
    /// A disk job queued or became ready. A recorded queue names when its replay result becomes available.
    fn job(&self, _id: u64, _ready: bool, _now: u64) -> io::Result<Option<u64>> { Ok(None) }
    fn finish(&self) -> io::Result<()> { Ok(()) }
    /// Where the read cache rooted at `root` keeps its files on this host: a replay keeps them in its own scratch.
    fn place(&self, root: &Path) -> PathBuf { root.to_path_buf() }
    /// A read-cache transaction `op` (cache.rs) on its stream, its answer the path of a ready entry (None: the entry is
    /// for the caller to fill). `live` runs it on this host's cache (a replay's in its place); a recording keeps its
    /// answer and a replay gives the recorded one, whatever this host's cache holds.
    fn cache(&self, _stream: &str, _op: &str, _args: &[u8], live: &mut dyn FnMut() -> io::Result<Option<PathBuf>>) -> io::Result<Option<PathBuf>> { live() }
}

pub struct Native { jobs: std::sync::atomic::AtomicU64, private: std::sync::Mutex<Option<PathBuf>> }
impl Default for Native {
    fn default()->Self {Self { jobs: std::sync::atomic::AtomicU64::new(1), private: Default::default() }}
}
impl Io for Native {
    fn sequence(&self) -> u64 {
        self.jobs.fetch_update(std::sync::atomic::Ordering::Relaxed,std::sync::atomic::Ordering::Relaxed,|id|id.checked_add(1))
            .expect("source job id exhausted")
    }
    fn private(&self, root: &Path) -> io::Result<()> { protect(&mut self.private.lock().unwrap(), root) }
    fn open(&self, _owner: (&str,u64), path: &Path) -> io::Result<Box<dyn File>> { Ok(Box::new(open(path, self.private.lock().unwrap().as_deref())?)) }
}

fn protect(slot: &mut Option<PathBuf>, root: &Path) -> io::Result<()> {
    if !root.is_absolute() || slot.as_ref().is_some_and(|before| before != root) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    *slot = Some(root.to_path_buf());
    Ok(())
}

#[cfg(not(feature = "local"))]
fn open(path: &Path, _root: Option<&Path>) -> io::Result<fs::File> { fs::File::open(path) }

/// The returned descriptor pins every private level; ordinary file paths keep their symlink semantics.
#[cfg(feature = "local")]
pub(super) fn open(path: &Path, root: Option<&Path>) -> io::Result<fs::File> {
    use crate::parts::chat::{attachments, write::native};
    use std::os::unix::fs::OpenOptionsExt;
    let Some(root) = root.filter(|root| path.starts_with(root)) else {
        return fs::File::options().read(true).custom_flags(native::O_NONBLOCK | native::O_CLOEXEC).open(path)
    };
    let (folder, name) = path.to_str().and_then(|path| attachments::stored(root, path)).ok_or(io::ErrorKind::PermissionDenied)?;
    unsafe extern "C" { fn getuid() -> u32; }
    // SAFETY: getuid has no arguments or ownership transfer.
    let uid = unsafe { getuid() };
    let check = |file: &fs::File, directory| -> io::Result<()> {
        let metadata = file.metadata()?;
        if metadata.uid() != uid || metadata.mode() & 0o077 != 0 ||
            if directory { !metadata.is_dir() } else { !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > attachments::LIMIT } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    };
    let parent = native::pinned(root)?;
    check(&parent, true)?;
    let directory = native::folder(&parent, folder.as_ref())?;
    check(&directory, true)?;
    let file = native::open(&directory, name.as_ref(), None)?;
    check(&file, false)?;
    Ok(file)
}
