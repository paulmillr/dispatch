//! The files plugin's transfer jobs (system.rs execute): packing a selection into a temporary `.tar.zst`
//! (tar.rs inside zstd.rs's level-1 encoder), appending to a staged archive, extracting and moving one in, removing
//! a tree, and sweeping old archives. Each runs whole on a worker; nothing here follows a symlink it did not make
//! the caller name.
//!
//! Extraction writes only below `<staging>/tree/` and then renames top-level entries into the target with
//! no-replace renames on pinned directories. Symbolic links are created after every other entry and no entry may
//! lie beneath one, so while files and folders are created no link exists in the tree to lead a path outside it.
use super::{unix as native, space as stats, tar};
use zstd::stream as zstd;
use super::{Staging, Stop, UnpackJob};
use messages::api::{FilesKind, FilesIdentity as FileIdentity, FilesPacked as Packed, FilesPolicy as Policy, FilesUnpacked as Unpacked};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The name prefix of the staging directory files.unpack.open makes inside a target.
pub(crate) const STAGING: &str = ".dispatch-copy-";
/// Entries one extraction accepts; the names it keeps for checking stay bounded.
pub(crate) const UNPACK_LIMIT: u64 = 1_000_000;
/// "name 2" … "name 10000": past that a conflict fails instead of searching on.
const NUMBERS: u32 = 10_000;
/// Bytes of names (and link targets) one extraction keeps for its late passes over folders and links.
const NAMES_HELD: u64 = 64 << 20;
/// File content one extraction writes at most.
pub(crate) const CONTENT: u64 = 64 << 30;
/// Compressed bytes staged for one incoming transfer. Expanded content and headers have their own bounds; this
/// prevents an endless upload that never reaches an archive end.
const ARCHIVE_LIMIT: u64 = 128 << 30;
/// Free space an extraction leaves on the target's file system.
const RESERVE: u64 = 64 << 20;

/// Refuses before a packed archive consumes the free-space reserve measured when the pack began, or passes its
/// budget.
struct Reserved<'a> {
    file: &'a File,
    left: u64,
    /// Why `left` ends there.
    full: &'static str,
}

/// The bytes a pack may write: the volume's free space less RESERVE, and at most `budget`; why it ends there.
fn room(available: u64, budget: u64) -> (u64, &'static str) {
    let free = available.saturating_sub(RESERVE);
    if budget < free {
        (budget, "the copy archives this helper keeps would pass their budget")
    } else {
        (free, "not enough free space for the archive")
    }
}

impl Write for Reserved<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.left {
            return Err(limited(self.full));
        }
        let mut file = self.file;
        let written = file.write(bytes)?;
        self.left -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut file = self.file;
        file.flush()
    }
}

fn refused(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("archive: {message}"))
}

/// A bound: QuotaExceeded without an OS number, which the plugin reports as `limit`.
fn limited(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::QuotaExceeded, message.to_owned())
}

fn exceeded() -> io::Error {
    limited("more entries than the limit")
}

/// A file that changed while it was packed (its identity or its size): StaleNetworkFileHandle without an OS
/// number, which the plugin reports as `changed`.
fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::StaleNetworkFileHandle, "a file changed while packing")
}

/// A job stopped by its Stop: Interrupted without an OS number.
fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

/// `path` with `.` and `..` resolved lexically; None for a relative path.
pub(crate) fn normal(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut result = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            Component::Normal(name) => result.push(name),
            Component::Prefix(_) => return None,
        }
    }
    Some(result)
}

/// A child directory of a pinned directory, opened without following a symlink.
fn directory(parent: &File, name: &OsStr) -> io::Result<File> {
    let file = native::open(parent, name, None)?;
    if !file.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(file)
}

fn time(seconds: i64, nanos: u32) -> Option<SystemTime> {
    if seconds >= 0 {
        UNIX_EPOCH.checked_add(Duration::new(seconds as u64, nanos))
    } else {
        UNIX_EPOCH.checked_sub(Duration::new(seconds.unsigned_abs(), 0))?.checked_add(Duration::new(0, nanos))
    }
}

/// Job::Pack.
pub(super) fn pack(base: &Path, paths: &[PathBuf], archive: &Path, limit: u64, budget: u64, stop: &Stop) -> io::Result<Packed> {
    let base = normal(base).ok_or(io::ErrorKind::InvalidInput)?;
    let mut selected = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let path = normal(path).ok_or(io::ErrorKind::InvalidInput)?;
        let name = path.strip_prefix(&base).map_err(|_| io::ErrorKind::InvalidInput)?;
        if name.as_os_str().is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let name = name.as_os_str().as_bytes().to_vec();
        selected.push((path, name, index));
    }
    // A path inside another selected one is already in the archive: storing it twice would make the copy fail.
    selected.sort_by(|a, b| a.1.split(|&c| c == b'/').cmp(b.1.split(|&c| c == b'/')));
    let mut kept: Vec<(PathBuf, Vec<u8>, usize)> = Vec::new();
    for (path, name, index) in selected {
        let inside = kept.last().is_some_and(|(_, last, _)| {
            name == *last || (name.starts_with(last) && name.get(last.len()) == Some(&b'/'))
        });
        if !inside {
            kept.push((path, name, index));
        }
    }
    let directory = archive.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let file_name = archive.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = native::directory(directory, false)?;
    let file = native::open(&parent, file_name, Some(0o600))?;
    let result = (|| {
        let own = file.metadata()?;
        let mut packed = Packed {
            archive: archive.as_os_str().as_bytes().to_vec(),
            kinds: vec![FilesKind::OTHER; paths.len()],
            ..Packed::default()
        };
        let (left, full) = room(stats::available(directory)?, budget);
        let output = Reserved { file: &file, left, full };
        let mut writer = tar::Writer::new(zstd::Encoder::live(output)?);
        let mut stack: Vec<Walked> = kept.into_iter().rev().map(|(path, name, index)| Walked { selected: Some(index), holder: None, path, name, kind: UNKNOWN }).collect();
        while let Some(walked) = stack.pop() {
            if stop.is_set() {
                return Err(stopped());
            }
            // A selected path's folder is opened as named (the caller may reach it through a symlink); every entry
            // below comes through the descriptor of the folder it was listed in.
            let holder = match walked.holder {
                Some(holder) => holder,
                None => {
                    let parent = walked.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
                    std::rc::Rc::new(native::directory(parent, false)?)
                }
            };
            let leaf = walked.path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            // The readdir type when the listing gave one, else the path's lstat, whose identity the entry opened
            // through `holder` must then have.
            let (kind, seen) = match walked.kind {
                UNKNOWN => {
                    let m = fs::symlink_metadata(&walked.path)?;
                    let t = m.file_type();
                    let kind = if t.is_dir() { DIRECTORY } else if t.is_file() { REGULAR } else if t.is_symlink() { LINK } else { OTHER };
                    (kind, Some((m.dev(), m.ino())))
                }
                kind => (kind, None),
            };
            let same = |m: &fs::Metadata| seen.is_none_or(|(dev, ino)| m.dev() == dev && m.ino() == ino);
            let header = |m: &fs::Metadata, kind| tar::Header {
                name: walked.name.clone(),
                kind,
                mode: m.mode() & 0o7777,
                uid: m.uid().into(),
                gid: m.gid().into(),
                size: 0,
                modified: (m.mtime(), u32::try_from(m.mtime_nsec()).unwrap_or(0)),
                link: Vec::new(),
            };
            match kind {
                DIRECTORY => {
                    // A folder this account cannot read is skipped and counted: its content could not be sent.
                    let folder = match native::folder(&holder, leaf) {
                        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                            packed.skipped += 1;
                            continue;
                        }
                        Err(e) if e.raw_os_error().is_some_and(|n| n == native::ELOOP || n == native::ENOTDIR) => {
                            return Err(changed());
                        }
                        folder => folder?,
                    };
                    let m = folder.metadata()?;
                    if !m.is_dir() || !same(&m) {
                        return Err(changed());
                    }
                    // If the immediate children alone do not fit, fail before retaining the whole directory.
                    let remaining = limit.saturating_sub(packed.entries.saturating_add(1));
                    let remaining = usize::try_from(remaining).unwrap_or(usize::MAX);
                    let mut children = match native::entries_bounded(&folder, remaining) {
                        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                            packed.skipped += 1;
                            continue;
                        }
                        children => children?,
                    };
                    count(&mut packed, limit)?;
                    if let Some(i) = walked.selected { packed.kinds[i] = FilesKind::DIRECTORY; }
                    packed.folders += 1;
                    writer.entry(&header(&m, tar::Kind::Directory))?;
                    children.sort();
                    let folder = std::rc::Rc::new(folder);
                    for (child, kind) in children.into_iter().rev() {
                        let name = [walked.name.as_slice(), b"/", child.as_bytes()].concat();
                        let path = walked.path.join(&child);
                        stack.push(Walked { selected: None, holder: Some(folder.clone()), path, name, kind });
                    }
                }
                REGULAR => {
                    let mut source = match native::open(&holder, leaf, None) {
                        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                            packed.skipped += 1;
                            continue;
                        }
                        // ELOOP: a link now where a file was listed.
                        Err(e) if e.raw_os_error() == Some(native::ELOOP) => return Err(changed()),
                        source => source?,
                    };
                    let m = source.metadata()?;
                    if !m.is_file() || !same(&m) {
                        return Err(changed());
                    }
                    // The archive itself when the selection holds the temporary directory.
                    if m.dev() == own.dev() && m.ino() == own.ino() {
                        continue;
                    }
                    count(&mut packed, limit)?;
                    let mut header = header(&m, tar::Kind::File);
                    header.size = m.len();
                    let bytes = packed.bytes.checked_add(header.size).filter(|&bytes| bytes <= CONTENT);
                    let bytes = bytes.ok_or_else(|| limited("more than 64 GiB of content"))?;
                    if let Some(i) = walked.selected { packed.kinds[i] = FilesKind::FILE; }
                    packed.files += 1;
                    packed.bytes = bytes;
                    writer.entry(&header)?;
                    // Check cancellation within one large file instead of only between entries.
                    let mut left = header.size;
                    let mut buffer = [0u8; 1 << 17];
                    while left > 0 {
                        if stop.is_set() {
                            return Err(stopped());
                        }
                        let length = buffer.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                        let read = source.read(&mut buffer[..length])?;
                        if read == 0 {
                            return Err(changed());
                        }
                        writer.write_all(&buffer[..read])?;
                        left -= read as u64;
                    }
                    let after = source.metadata()?;
                    if after.dev() != m.dev()
                        || after.ino() != m.ino()
                        || after.len() != m.len()
                        || after.mtime() != m.mtime()
                        || after.mtime_nsec() != m.mtime_nsec()
                        || after.ctime() != m.ctime()
                        || after.ctime_nsec() != m.ctime_nsec()
                    {
                        return Err(changed());
                    }
                }
                LINK => {
                    // EINVAL: no longer a link. Not the client's doing, so not invalid_request.
                    let target = native::read_link(&holder, leaf).map_err(|e| {
                        if e.raw_os_error() == Some(22) { io::Error::other("a symbolic link changed while packing") } else { e }
                    })?;
                    // A link's own mode, owner and time, which nothing restores, come from its path.
                    let m = fs::symlink_metadata(&walked.path)?;
                    if !m.file_type().is_symlink() || !same(&m) {
                        return Err(changed());
                    }
                    count(&mut packed, limit)?;
                    let mut header = header(&m, tar::Kind::Symlink);
                    if let Some(i) = walked.selected { packed.kinds[i] = FilesKind::SYMLINK; }
                    header.link = target;
                    writer.entry(&header)?;
                }
                _ => packed.skipped += 1,
            }
        }
        writer.finish()?.finish()?;
        file.sync_all()?;
        packed.size = file.metadata()?.len();
        Ok(packed)
    })();
    if result.is_err() {
        let _ = native::remove(&parent, file_name);
    }
    result
}

// readdir's d_type values (the same on macOS and Linux); OTHER stands for every kind a pack leaves out.
const UNKNOWN: u8 = 0;
const DIRECTORY: u8 = 4;
const REGULAR: u8 = 8;
const LINK: u8 = 10;
const OTHER: u8 = 1;

/// One entry the pack walk will store: its folder's descriptor (None for a selected path, whose folder is opened by
/// path), its path for messages and a link's metadata, its archive name and its readdir type.
struct Walked {
    selected: Option<usize>,
    holder: Option<std::rc::Rc<File>>,
    path: PathBuf,
    name: Vec<u8>,
    kind: u8,
}

/// One more stored entry, within `limit`.
fn count(packed: &mut Packed, limit: u64) -> io::Result<()> {
    packed.entries += 1;
    if packed.entries > limit {
        return Err(exceeded());
    }
    Ok(())
}

/// Job::Append.
pub(super) fn append(staging: &Staging, bytes: &[u8]) -> io::Result<u64> {
    let (_, folder, _) = pinned(staging)?;
    let folder = folder.ok_or(io::ErrorKind::NotFound)?;
    let mut file = native::append(&folder, OsStr::new(ARCHIVE))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if metadata.len().checked_add(bytes.len() as u64).is_none_or(|total| total > ARCHIVE_LIMIT) {
        return Err(limited("more than 128 GiB of archive data"));
    }
    if bytes.len() as u64 > stats::available(&staging.target)?.saturating_sub(RESERVE) {
        return Err(limited("not enough free space for the archive"));
    }
    file.write_all(bytes)?;
    Ok(file.metadata()?.len())
}

/// Opens a relative path of components beneath a pinned directory fd without following symlinks at any step.
fn open_rel(root: &File, parts: &[OsString]) -> io::Result<File> {
    let mut iter = parts.iter();
    let Some(first) = iter.next() else { return root.try_clone() };
    let mut current = native::folder(root, first)?;
    for part in iter {
        current = native::folder(&current, part)?;
    }
    Ok(current)
}

/// Job::Rename across volumes, as a move there is (Foundation's moveItem): `from` copied to `to`, which must not exist
/// (AlreadyExists), iteratively through pinned directory descriptors (`O_NOFOLLOW | O_NONBLOCK`, bounded by `CONTENT`,
/// `UNPACK_LIMIT`, `RESERVE`, and `stop`, stripping set-id bits), then `from` removed. Holds O(1) open descriptors so
/// deep or wide trees never hit `RLIMIT_NOFILE`. A copy that fails is removed again, `from` left as it was.
pub(super) fn moved(from: &Path, to: &Path, stop: &Stop) -> io::Result<()> {
    let (Some(src_parent), Some(src_name), Some(dst_parent), Some(dst_name)) =
        (from.parent(), from.file_name(), to.parent(), to.file_name())
    else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let src_root = native::directory(src_parent, false)?;
    let dst_root = native::directory(dst_parent, false)?;
    let room = stats::available(dst_parent)?.saturating_sub(RESERVE);
    let mut made = false;
    let mut entries = 0u64;
    let mut copied = 0u64;
    let mut buffer = vec![0u8; 65_536];
    let mut finish_dirs: Vec<(Vec<OsString>, u32, SystemTime)> = Vec::new();

    enum Copied {
        Done,
        Dir(u32, SystemTime),
    }

    let copy_one = |src_dir: &File,
                    src_entry: &OsStr,
                    dst_dir: &File,
                    dst_entry: &OsStr,
                    top: bool,
                    made: &mut bool,
                    entries: &mut u64,
                    copied: &mut u64,
                    buffer: &mut [u8]|
     -> io::Result<Copied> {
        if stop.is_set() {
            return Err(stopped());
        }
        *entries += 1;
        if *entries > UNPACK_LIMIT {
            return Err(exceeded());
        }
        match native::read_link(src_dir, src_entry) {
            Ok(target) => {
                native::symlink(dst_dir, &target, dst_entry)?;
                if top { *made = true; }
                return Ok(Copied::Done);
            }
            Err(e) if e.raw_os_error() == Some(22) => {} // EINVAL: not a symlink.
            Err(e) => return Err(e),
        }
        let mut src_file = native::open(src_dir, src_entry, None)?;
        let metadata = src_file.metadata()?;
        let kind = metadata.file_type();
        let mode = metadata.permissions().mode() & 0o777;
        let modified = metadata.modified()?;
        if kind.is_dir() {
            native::mkdir(dst_dir, dst_entry, 0o700)?;
            if top { *made = true; }
            Ok(Copied::Dir(mode, modified))
        } else if kind.is_file() {
            let mut dst_file = native::open(dst_dir, dst_entry, Some(0o600))?;
            if top { *made = true; }
            loop {
                if stop.is_set() {
                    return Err(stopped());
                }
                let n = src_file.read(buffer)?;
                if n == 0 {
                    break;
                }
                let total = copied.checked_add(n as u64).filter(|&t| t <= CONTENT)
                    .ok_or_else(|| limited("more than 64 GiB of content"))?;
                if total > room {
                    return Err(limited("not enough free space in the target folder"));
                }
                dst_file.write_all(&buffer[..n])?;
                *copied = total;
            }
            dst_file.set_permissions(fs::Permissions::from_mode(mode))?;
            dst_file.set_times(fs::FileTimes::new().set_modified(modified))?;
            Ok(Copied::Done)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "only files, folders and symbolic links move to another volume",
            ))
        }
    };

    let result = (|| -> io::Result<()> {
        if let Copied::Dir(top_mode, top_modified) =
            copy_one(&src_root, src_name, &dst_root, dst_name, true, &mut made, &mut entries, &mut copied, &mut buffer)?
        {
            let src_top = native::folder(&src_root, src_name)?;
            let dst_top = native::folder(&dst_root, dst_name)?;
            let mut pending: Vec<Vec<OsString>> = vec![Vec::new()];
            while let Some(rel) = pending.pop() {
                if stop.is_set() {
                    return Err(stopped());
                }
                let src_holder;
                let dst_holder;
                let (src_dir, dst_dir) = if rel.is_empty() {
                    (&src_top, &dst_top)
                } else {
                    src_holder = open_rel(&src_top, &rel)?;
                    dst_holder = open_rel(&dst_top, &rel)?;
                    (&src_holder, &dst_holder)
                };
                for (name, _) in native::entries_bounded(src_dir, UNPACK_LIMIT as usize)? {
                    if let Copied::Dir(mode, modified) =
                        copy_one(src_dir, &name, dst_dir, &name, false, &mut made, &mut entries, &mut copied, &mut buffer)?
                    {
                        let mut child = rel.clone();
                        child.push(name);
                        finish_dirs.push((child.clone(), mode, modified));
                        pending.push(child);
                    }
                }
            }
            // Apply directory permissions and timestamps deepest-first after populating contents.
            for (rel, mode, modified) in finish_dirs.into_iter().rev() {
                let dir = open_rel(&dst_top, &rel)?;
                dir.set_times(fs::FileTimes::new().set_modified(modified))?;
                dir.set_permissions(fs::Permissions::from_mode(mode))?;
            }
            dst_top.set_times(fs::FileTimes::new().set_modified(top_modified))?;
            dst_top.set_permissions(fs::Permissions::from_mode(top_mode))?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        if made {
            let _ = remove_at(&dst_root, dst_name);
        }
        return Err(error);
    }
    remove_at(&src_root, src_name)
}

/// Job::RemoveTree: the entry at `path`, through its pinned parent (see remove_at).
pub(super) fn remove_tree(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    remove_at(&native::directory(parent, false)?, name)
}

/// `name` in the pinned `parent`, with everything in it when it is a folder: each folder is opened without
/// following a link, listed through its descriptor and emptied through it, so no path swapped meanwhile leads the
/// removal elsewhere. A folder that forbids its owner (copied in read-only) is opened up first: only the owner's
/// bits change, and only on what is being removed.
fn remove_at(parent: &File, name: &OsStr) -> io::Result<()> {
    match native::remove(parent, name) {
        Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
        done => return done,
    }
    // Keep a sliding window of at most `MAX_FDS` open directory descriptors regardless of nesting depth,
    // avoiding both EMFILE on deep trees and O(depth^2) re-walks while ascending.
    const MAX_FDS: usize = 64;
    let (folder, names, own) = opened(parent, name)?;
    let mut stack: Vec<(std::ffi::OsString, Vec<std::ffi::OsString>, Option<File>)> = vec![(own, names, Some(folder))];
    let mut open_fds = 1usize;
    loop {
        let Some(depth) = stack.len().checked_sub(1) else { return Ok(()) };
        if stack[depth].2.is_none() {
            // Reopen from `parent` down to `depth`, caching the deepest `MAX_FDS` descriptors.
            let keep_from = stack.len().saturating_sub(MAX_FDS);
            let mut holder = parent.try_clone()?;
            for (index, level) in stack.iter_mut().enumerate() {
                holder = native::folder(&holder, &level.0)?;
                if index >= keep_from && level.2.is_none() {
                    level.2 = Some(holder.try_clone()?);
                    open_fds += 1;
                }
            }
        }
        match stack[depth].1.pop() {
            Some(child) => {
                let res = native::remove(stack[depth].2.as_ref().expect("active level is open"), &child);
                match res {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {
                        if open_fds >= MAX_FDS {
                            if let Some(oldest) = stack.iter_mut().find(|level| level.2.is_some()) {
                                oldest.2 = None;
                                open_fds -= 1;
                            }
                        }
                        let (folder, names, own) = opened(stack[depth].2.as_ref().expect("active level is open"), &child)?;
                        stack.push((own, names, Some(folder)));
                        open_fds += 1;
                    }
                    Err(e) => return Err(e),
                }
            }
            None => {
                let (own, _, folder) = stack.pop().expect("depth checked above");
                if folder.is_some() { open_fds -= 1; }
                drop(folder);
                let Some(parent_depth) = stack.len().checked_sub(1) else {
                    return native::remove(parent, &own);
                };
                if stack[parent_depth].2.is_none() {
                    let keep_from = stack.len().saturating_sub(MAX_FDS);
                    let mut holder = parent.try_clone()?;
                    for (index, level) in stack.iter_mut().enumerate() {
                        holder = native::folder(&holder, &level.0)?;
                        if index >= keep_from && level.2.is_none() {
                            level.2 = Some(holder.try_clone()?);
                            open_fds += 1;
                        }
                    }
                }
                native::remove(stack[parent_depth].2.as_ref().expect("parent level is open"), &own)?;
            }
        }
    }
}

/// A folder about to be emptied: open, its owner's bits opened up, and its names.
fn opened(parent: &File, name: &OsStr) -> io::Result<(File, Vec<std::ffi::OsString>, std::ffi::OsString)> {
    let folder = match native::folder(parent, name) {
        // Not even readable by its owner: its bits change first, never through a link (fchmodat refuses one).
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            native::chmod(parent, name, 0o700)?;
            native::folder(parent, name)?
        }
        folder => folder?,
    };
    let mode = folder.metadata()?.mode() & 0o7777;
    if mode & 0o700 != 0o700 {
        folder.set_permissions(fs::Permissions::from_mode(mode | 0o700))?;
    }
    let names = native::entries(&folder)?.into_iter().map(|(name, _)| name).collect();
    Ok((folder, names, name.to_owned()))
}

/// Job::Stage: see api.rs. Made through the pinned target, so the identity answered is the folder's that holds the
/// archive.
pub(super) fn stage(path: &Path, expected: FileIdentity) -> io::Result<fs::Metadata> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().filter(|name| name.as_bytes().starts_with(STAGING.as_bytes())).ok_or(io::ErrorKind::InvalidInput)?;
    let target = native::directory(parent, false)?;
    let current = target.metadata()?;
    if current.dev() != expected.device || current.ino() != expected.inode {
        return Err(io::Error::from_raw_os_error(native::ESTALE));
    }
    // Never recursive and never an existing folder: whatever a later removal takes, this job made.
    native::mkdir(&target, name, 0o700)?;
    let made = (|| {
        let folder = native::folder(&target, name)?;
        native::open(&folder, OsStr::new(ARCHIVE), Some(0o600))?;
        folder.metadata()
    })();
    if made.is_err() {
        let _ = remove_at(&target, name);
    }
    made
}

/// The staging folder's archive inside it.
pub(crate) const ARCHIVE: &str = "archive.tar.zst";

/// `staging`'s target and folder, opened and checked to be the ones Job::Stage made; None for the folder when
/// it is gone. A target renamed or replaced since is reported with the folder's path as it was.
fn pinned(staging: &Staging) -> io::Result<(File, Option<File>, &OsStr)> {
    let name = staging
        .path
        .file_name()
        .filter(|name| name.as_bytes().starts_with(STAGING.as_bytes()) && name.len() > STAGING.len())
        .ok_or(io::ErrorKind::InvalidInput)?;
    if staging.path.parent() != Some(staging.target.as_path()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let moved = || {
        io::Error::other(format!(
            "{} moved or was replaced during the copy; its staging folder {} was left in it",
            staging.target.display(),
            name.to_string_lossy()
        ))
    };
    let same = |m: &fs::Metadata, at: &FileIdentity| m.dev() == at.device && m.ino() == at.inode;
    let target = match native::directory(&staging.target, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(moved()),
        target => target?,
    };
    if !same(&target.metadata()?, &staging.parent) {
        return Err(moved());
    }
    let folder = match native::folder(&target, name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((target, None, name)),
        folder => folder?,
    };
    if !same(&folder.metadata()?, &staging.folder) {
        return Err(io::Error::from_raw_os_error(native::ESTALE));
    }
    Ok((target, Some(folder), name))
}

/// Job::Discard.
pub(super) fn discard(staging: &Staging) -> io::Result<()> {
    let (target, folder, name) = pinned(staging)?;
    if folder.is_none() {
        return Ok(());
    }
    drop(folder);
    match remove_at(&target, name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Job::Sweep: never follows a link, never touches another account's file.
pub(super) fn sweep(prefix: &str, age: Duration) -> io::Result<(PathBuf, u64)> {
    let directory = std::env::temp_dir();
    let parent = native::directory(&directory, false)?;
    // SAFETY: getuid only reads the calling process's account.
    let uid = unsafe { native::getuid() };
    let before = SystemTime::now().checked_sub(age);
    let mut removed = 0;
    for entry in fs::read_dir(&directory)?.flatten() {
        let name = entry.file_name();
        if !name.as_bytes().starts_with(prefix.as_bytes()) {
            continue;
        }
        let Ok(m) = entry.metadata() else { continue };
        let old = before.is_some_and(|before| m.modified().is_ok_and(|at| at < before));
        if m.is_file() && m.uid() == uid && old && native::remove(&parent, &name).is_ok() {
            removed += 1;
        }
    }
    Ok((directory, removed))
}

/// An archive entry's name as its relative components: never absolute, empty, `..`, NUL or a staging name.
#[path="extract.rs"] mod extract;
pub(super) use extract::unpack;

#[cfg(test)]
mod move_tests {
    use super::*;

    #[test]
    fn moved_handles_many_subdirectories_without_exhausting_fds() {
        let base = std::env::temp_dir().join(format!("dispatch-move-fds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(&src).unwrap();
        for i in 0..300 {
            let sub = src.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            fs::write(sub.join("f"), format!("v{i}")).unwrap();
        }
        moved(&src, &dst, &Stop::default()).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(dst.join("d299/f")).unwrap(), "v299");
        let _ = fs::remove_dir_all(&base);
    }
}
