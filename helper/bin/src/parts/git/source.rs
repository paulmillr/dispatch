//! Git's physical observations. Policy and typed state stay in the helper; providers supply only raw I/O.
use std::{io, os::fd::RawFd, path::Path};

pub trait Io: Send + Sync {
    /// A physical provider may keep independent filesystem namespaces below one dispatch prefix (`namespaces`).
    fn logical(&self, path: &Path) -> std::path::PathBuf { self.namespaces().map_or_else(|| path.to_path_buf(), |root| logical(root, path)) }
    fn physical(&self, owner: &Path, path: &Path) -> std::path::PathBuf { self.namespaces().map_or_else(|| path.to_path_buf(), |root| physical(root, owner, path)) }
    /// The dispatch prefix its namespaces are below, if it keeps any.
    fn namespaces(&self) -> Option<&Path> { None }
    fn call(&self, root: &Path, operation: &str, args: &[u8], cancel: RawFd, live: Box<dyn FnOnce() -> io::Result<Vec<u8>> + '_>) -> io::Result<Vec<u8>>;
}

/// `path` as seen inside its namespace below `root` (the first component under it names the namespace).
fn logical(root: &Path, path: &Path) -> std::path::PathBuf {
    let Some(namespace) = path.strip_prefix(root).ok().and_then(|p| p.components().next()) else { return path.to_path_buf() };
    Path::new("/").join(path.strip_prefix(root.join(namespace)).expect("below its namespace"))
}

/// `path` seen inside `owner`'s namespace below `root`, as a path of its provider.
fn physical(root: &Path, owner: &Path, path: &Path) -> std::path::PathBuf {
    let Some(namespace) = owner.strip_prefix(root).ok().and_then(|p| p.components().next()) else { return path.to_path_buf() };
    root.join(namespace).join(path.strip_prefix("/").unwrap_or(path))
}

/// A provider's namespaces with no I/O of its own: what a replay maps the recorded prefix by (`taped`).
struct Namespaced(std::path::PathBuf);
impl Io for Namespaced {
    fn namespaces(&self) -> Option<&Path> { Some(&self.0) }
    fn call(&self, _root: &Path, _operation: &str, _args: &[u8], _cancel: RawFd, live: Box<dyn FnOnce() -> io::Result<Vec<u8>> + '_>) -> io::Result<Vec<u8>> { live() }
}

/// The provider a reactor's Git part reads through, its namespaces on `tape` (`git/source`): live, `source`, the
/// prefix it keeps namespaces below kept (a provider that keeps none keeps nothing); a replay's, that prefix over the
/// recorded I/O (none recorded: none kept).
pub fn taped(tape: &crate::tape::Tape, source: std::sync::Arc<dyn Io>) -> io::Result<std::sync::Arc<dyn Io>> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    const SECTION: &str = "git/source";
    if tape.replaying() {
        if !tape.holds(SECTION) { return Ok(source) }
        let root = tape.fact(SECTION, "namespaces", Vec::new(), || unreachable!("replayed"), |bytes| {
            let value = crate::value::read(bytes)?;
            crate::value::view(&value).bytes().map(|bytes| std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))).ok_or_else(|| io::ErrorKind::InvalidData.into())
        })?;
        return Ok(std::sync::Arc::new(Namespaced(root)))
    }
    if let Some(root) = source.namespaces() {
        tape.call(SECTION, "namespaces", Vec::new(), || Ok(crate::value::bytes(root.as_os_str().as_bytes()).encoded()))?;
    }
    Ok(source)
}

#[derive(Default)]
pub struct Native;
impl Io for Native {
    fn call(&self, _root: &Path, _operation: &str, _args: &[u8], _cancel: RawFd, live: Box<dyn FnOnce() -> io::Result<Vec<u8>> + '_>) -> io::Result<Vec<u8>> { live() }
}

#[cfg(feature = "capture")]
#[path = "source/socket.rs"]
mod socket;
#[cfg(feature = "capture")]
pub use socket::Socket;
