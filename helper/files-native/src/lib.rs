//! Pinned filesystem operations, tar/zstd archive engine, transfer tracking, packs policy, and verified read cache.
use messages::api::{self, Call, commands};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    os::unix::{ffi::{OsStrExt, OsStringExt}, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicBool, Ordering}},
};

pub mod packs;
pub mod unix;
pub mod archive;
pub mod tar;
pub mod space;
pub mod operations;

#[derive(Clone, Default)]
pub struct Stop(Arc<AtomicBool>);
impl Stop {
    pub fn set(&self) { self.0.store(true, Ordering::Release) }
    pub fn is_set(&self) -> bool { self.0.load(Ordering::Acquire) }
}

pub(crate) struct Staging {
    pub(crate) path: PathBuf,
    pub(crate) target: PathBuf,
    pub(crate) folder: api::FilesIdentity,
    pub(crate) parent: api::FilesIdentity,
}

pub(crate) struct UnpackJob {
    pub(crate) archive: PathBuf,
    pub(crate) staging: Staging,
    pub(crate) policy: api::FilesPolicy,
    pub(crate) names: BTreeMap<Vec<u8>, api::FilesKind>,
    pub(crate) entries: u64,
    pub(crate) bytes: u64,
    /// Files are written without execute permission (a copy from a host to this Mac).
    pub(crate) strip_executable: bool,
    pub(crate) replacements: BTreeMap<Vec<u8>, api::FilesIdentity>,
    pub(crate) stop: Stop,
}

#[derive(Default)]
pub struct Transfers {
    pub(crate) swept: bool,
    pub(crate) packs: BTreeMap<String, PathBuf>,
    pub(crate) unpacks: BTreeMap<String, UnpackJob>,
}

pub fn kind(value: &fs::Metadata) -> api::FilesKind {
    if value.is_file() { api::FilesKind::FILE }
    else if value.is_dir() { api::FilesKind::DIRECTORY }
    else if value.file_type().is_symlink() { api::FilesKind::SYMLINK }
    else { api::FilesKind::OTHER }
}

pub fn revision(value: fs::Metadata) -> io::Result<api::FilesRevision> {
    let stamp = |s: i64, n: i64| i64::try_from(i128::from(s) * 1_000_000_000 + i128::from(n))
        .map_err(|_| io::Error::other("file time is out of range"));
    Ok(api::FilesRevision {
        kind: kind(&value),
        size: value.len(),
        device: value.dev(),
        inode: value.ino(),
        modified_ns: stamp(value.mtime(), value.mtime_nsec())?,
        changed_ns: stamp(value.ctime(), value.ctime_nsec())?,
    })
}

pub fn absolute(path: &Path) -> io::Result<()> {
    if !path.is_absolute() { return Err(io::ErrorKind::InvalidInput.into()) }
    Ok(())
}

pub(crate) fn encoded<C: Call>(value: C::Result) -> Vec<u8> {
    let mut bytes = Vec::new();
    C::write_result(&value, &mut bytes);
    bytes
}

pub(crate) fn path(bytes: Vec<u8>) -> io::Result<PathBuf> {
    let p = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    absolute(&p)?;
    Ok(p)
}

pub(crate) fn nonce() -> io::Result<String> {
    let mut bytes = [0; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
