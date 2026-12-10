//! Blocking file preparation and cache transactions. Only tree hashes and file handles return to the link loop.
use super::cache::{Cache, Open, Spec, Ticket, Writer};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use filestates::state::{Cached, Disk, Recovery, Replica, hash::Hash};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use std::{fs::File, io::{self, Read}, os::unix::ffi::OsStringExt, path::PathBuf};

/// An image's bytes a terminal holds (immutable: the state names them by their hash), sent as a file's.
#[cfg(feature = "local")]
struct Blob(std::sync::Arc<[u8]>);
#[cfg(feature = "local")]
impl std::fmt::Debug for Blob {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { out.debug_tuple("Blob").field(&self.0.len()).finish() }
}
#[cfg(feature = "local")]
impl filestates::state::Source for Blob {
    fn length(&self) -> io::Result<u64> { Ok(self.0.len() as u64) }
    fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize> {
        let rest = self.0.get(usize::try_from(offset).unwrap_or(usize::MAX)..).unwrap_or_default();
        let size = data.len().min(rest.len());
        data[..size].copy_from_slice(&rest[..size]);
        Ok(size)
    }
}

pub enum Op {
    #[cfg(feature = "local")]
    Source { path: Vec<u8>, revision: messages::api::FilesRevision, offset: u64, length: Option<u64>, io: std::sync::Arc<dyn super::source::Io> },
    #[cfg(feature = "local")]
    Blob { bytes: std::sync::Arc<[u8]>, offset: u64, length: Option<u64> },
    Open { spec: Spec, seed: Option<PathBuf> },
    Finish { writer: Writer, root: Hash },
    Discard(Writer),
    Release(u64),
}

pub enum Ready {
    #[cfg(feature = "local")]
    Source(Disk, u64),
    Pending(Writer, Replica<Cached>),
    Ticket(Ticket),
    Released,
}

impl Op {
    pub fn run(self, cache: &mut Cache, owner:(&str,u64)) -> io::Result<Ready> {
        match self {
            #[cfg(feature = "local")]
            Self::Source { path, revision, offset, length, io } => {
                let file = io.open(owner,&PathBuf::from(std::ffi::OsString::from_vec(path)))?;
                let before = file.metadata()?;
                if !before.regular || revision.kind != messages::api::FilesKind::FILE || revision.size != before.size
                    || revision.device != before.device || revision.inode != before.inode
                    || i128::from(revision.modified_ns) != before.modified || i128::from(revision.changed_ns) != before.changed {
                    return Err(io::Error::other("file changed since the authorized read"));
                }
                let after: std::sync::Arc<dyn super::source::File> = std::sync::Arc::from(file);
                let mut disk = Disk::default();
                let size = before.size.saturating_sub(offset).min(length.unwrap_or(u64::MAX));
                disk.range(after.clone(), offset, size, Recovery::Ask)?;
                let now = after.metadata()?;
                if before != now {
                    return Err(io::Error::other("file changed while hashing"));
                }
                Ok(Ready::Source(disk, size))
            }
            #[cfg(feature = "local")]
            Self::Blob { bytes, offset, length } => {
                let size = (bytes.len() as u64).saturating_sub(offset).min(length.unwrap_or(u64::MAX));
                let mut disk = Disk::default();
                disk.range(Blob(bytes), offset, size, Recovery::Ask)?;
                Ok(Ready::Source(disk, size))
            }
            Self::Open { spec, seed } => {
                let length = spec.length;
                match cache.begin(super::APP, spec)? {
                Open::Ready(ticket) => Ok(Ready::Ticket(ticket)),
                Open::Pending(writer) => {
                    // Enforce `PARTIAL_LIMIT` on abandoned unlocked partials whenever a new download begins.
                    let _ = cache.clean();
                    let mut file = writer.file()?;
                    if file.metadata()?.len() == 0 && let Some(seed) = seed {
                        match File::open(seed) {
                            Ok(source) => { io::copy(&mut source.take(length), &mut file)?; }
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(Ready::Pending(writer, Cached::open(file)?.into()))
                }
                }
            },
            Self::Finish { writer, root } => cache.finish(writer, root).map(Ready::Ticket),
            Self::Discard(writer) => { cache.discard(writer)?; let _ = cache.clean(); Ok(Ready::Released) }
            Self::Release(id) => { cache.release(super::APP, id); cache.clean()?; Ok(Ready::Released) }
        }
    }
}
