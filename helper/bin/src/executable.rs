//! Stable hook commands point to immutable builds. Publishing another build never unlinks
//! an executable that a launcher, hook, or older connected helper is still running.
//! Native publisher and mapped-vnode policy retained from OUR57d58c2 system/executable.rs and inspect/darwin.rs.
//!
//! Every app that sets up a host (the Mac app, the iPhone app, on any number of devices) publishes
//! its own helper build there, and the stable link goes to the newest Dispatch version among them:
//! a build stamped with an older version than the linked one's (`launchers/<sha256>/release`)
//! leaves the link alone, so hooks, shell startup files, the queue drainer and `uninstall` always
//! run the newest helper, which understands what older helpers wrote. Builds of the same version
//! relink as they always did (the last one wins), and a build without a stamp, from an older app or
//! built outside scripts/build-ssh-helper.py, counts as older than every stamped one.
use crate::parts::chat::write::native;
use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
unsafe extern "C" { fn getuid()->u32; fn flock(fd:i32,op:i32)->i32; }
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn directory(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.uid() != unsafe { getuid() } || m.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// A build published by this process: the bin directory it went to and its digest. Every later
/// call needs the link alone, never the image again (reading, hashing and comparing a helper
/// binary inline on the reactor stalls every tab while two builds relink past each other).
static BUILD: std::sync::Mutex<Option<(PathBuf, String)>> = std::sync::Mutex::new(None);

/// A first publication waits for collectors and other publishers; a relink of a known build
/// only briefly, since an immutable path serves the caller meanwhile.
const FULL: Duration = Duration::from_secs(30);
const SHORT: Duration = Duration::from_secs(2);

/// This build's Dispatch version, `MARKETING_VERSION` in project.yml, which every app shares
/// (scripts/build-ssh-helper.py sets it).
const RELEASE: Option<&str> = option_env!("DISPATCH_HELPER_RELEASE");

/// A version's numeric components, as the Mac updater reads them (Dispatch/Updates/UpdateRelease.swift):
/// one to four dot-separated runs of at most nine digits.
fn components(version: &str) -> Option<Vec<u64>> {
    let parts: Vec<&str> = version.split('.').collect();
    if !(1..=4).contains(&parts.len())
        || !parts.iter().all(|part| !part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    parts.iter().map(|part| part.parse().ok()).collect()
}

/// Whether a build stamped `theirs` is newer than one stamped `ours`. Missing or unreadable
/// stamps are older than any readable one; components missing at the end count as zeros.
fn newer(theirs: Option<&str>, ours: Option<&str>) -> bool {
    match (theirs.and_then(components), ours.and_then(components)) {
        (Some(mut theirs), Some(mut ours)) => {
            let length = theirs.len().max(ours.len());
            theirs.resize(length, 0);
            ours.resize(length, 0);
            theirs > ours
        }
        (theirs, ours) => theirs.is_some() && ours.is_none(),
    }
}

/// The stamp next to the build `bin/dispatch-helper` links to; `Err` when the link names no
/// published build (missing, a legacy copy, a foreign target), which any build may replace.
fn linked(bin: &Path) -> Result<Option<String>, ()> {
    let target = fs::read_link(bin.join("dispatch-helper")).map_err(drop)?;
    let mut parts = target.components().map(|part| part.as_os_str().to_str());
    let digest = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Some("launchers")), Some(Some(digest)), Some(Some("dispatch-helper")), None) => digest,
        _ => return Err(()),
    };
    if digest.len() != 64 || !digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(());
    }
    let folder = bin.join("launchers").join(digest);
    if !fs::symlink_metadata(folder.join("dispatch-helper")).is_ok_and(|m| m.is_file()) {
        return Err(());
    }
    Ok(read_stamp(&folder))
}

fn read_stamp(folder: &Path) -> Option<String> {
    let file = fs::File::open(folder.join("release")).ok()?;
    let mut text = String::new();
    file.take(64).read_to_string(&mut text).ok()?;
    Some(text.trim_end_matches('\n').to_owned())
}

/// Whether the link already names a build newer than `release`, which this build leaves linked.
fn yields(bin: &Path, release: Option<&str>) -> bool {
    linked(bin).is_ok_and(|theirs| newer(theirs.as_deref(), release))
}

fn bins(base: &Path) -> io::Result<PathBuf> {
    directory(&base)?;
    let bin = base.join("bin");
    directory(&bin)?;
    Ok(bin)
}

fn image() -> io::Result<Vec<u8>> {
    // Linux current_exe() can end in " (deleted)" after an old stable copy was replaced.
    // Open the running image through the OS, never read a replacement at its former path.
    #[cfg(target_os="linux")]
    let mut image = fs::File::open("/proc/self/exe")?;
    #[cfg(target_vendor="apple")]
    let mut image = darwin::image(std::process::id(), &std::env::current_exe()?)?;
    let mut bytes = Vec::new();
    image.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn relative(digest: &str) -> PathBuf {
    PathBuf::from("launchers").join(digest).join("dispatch-helper")
}

/// The stable hook command path, pointing at this build.
pub(crate) fn stable(base: &Path) -> io::Result<PathBuf> {
    let bin = bins(base)?;
    let mut build = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    resolve(&bin, &mut build, &image, RELEASE)
}

/// Publishes this process's image once (`memo` remembers it), then keeps `bin/dispatch-helper`
/// pointing at it, unless it points at a newer version's build, with at most a link and a stamp
/// read per call. Returns the stable path, or the immutable one while another process holds the
/// link lock.
fn resolve(
    bin: &Path,
    memo: &mut Option<(PathBuf, String)>,
    image: &dyn Fn() -> io::Result<Vec<u8>>,
    release: Option<&str>,
) -> io::Result<PathBuf> {
    let path = bin.join("dispatch-helper");
    // A collector may remove an unlinked build after a day; then it is published again.
    let known = memo
        .as_ref()
        .filter(|(known, _)| known == bin)
        .map(|(_, digest)| digest.clone())
        .filter(|digest| fs::symlink_metadata(bin.join(relative(digest))).is_ok_and(|m| m.is_file()));
    let digest = match known {
        Some(digest) => digest,
        None => {
            let bytes = image()?;
            let _lock = advisory(&bin.join(".lock"), Instant::now() + FULL)?;
            let digest = publish(bin, &bytes, release)?;
            *memo = Some((bin.to_path_buf(), digest));
            return Ok(path);
        }
    };
    let relative = relative(&digest);
    if fs::read_link(&path).is_ok_and(|current| current == relative) || yields(bin, release) {
        return Ok(path);
    }
    match advisory(&bin.join(".lock"), Instant::now() + SHORT) {
        Ok(_lock) => {
            if !yields(bin, release) {
                link(bin, &relative)?;
            }
            Ok(path)
        }
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            // Whoever holds the lock may have relinked to this build, or a newer one, meanwhile.
            if fs::read_link(&path).is_ok_and(|current| current == relative) || yields(bin, release) {
                Ok(path)
            } else {
                Ok(bin.join(relative))
            }
        }
        Err(error) => Err(error),
    }
}

/// Caller holds bin/.lock. The shared storage lock excludes collection until the new link
/// protects its target; active processes separately hold their version's lifetime lock.
/// Stores the build and its `release` stamp, then links it unless a newer version's build is
/// linked. Returns the build's digest.
fn publish(bin: &Path, bytes: &[u8], release: Option<&str>) -> io::Result<String> {
    let base = bin.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let _storage = advisory(&base.join("lock"), Instant::now() + FULL)?;
    let digest: String = messages::sha256::hash(bytes).iter().map(|b| format!("{b:02x}")).collect();
    // SSH bootstrap can repair/replace entries in its upload cache. Keep hook/launcher
    // builds in a separate immutable store so those repairs cannot unlink live images.
    let versions = bin.join("launchers");
    directory(&versions)?;
    let version = versions.join(&digest);
    directory(&version)?;
    let target = version.join("dispatch-helper");
    let valid = || -> io::Result<()> {
        let file = private(&target)?;
        let m = file.metadata()?;
        if !m.is_file() || m.uid() != unsafe { getuid() } || m.mode() & 0o777 != 0o700 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut saved = Vec::new();
        file.take(bytes.len() as u64 + 1).read_to_end(&mut saved)?;
        if saved != bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Stored helper build does not match its digest",
            ));
        }
        Ok(())
    };
    match valid() {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Publish complete bytes without replacing an existing build.
            let mut nonce = [0u8; 16];
            random(&mut nonce)?;
            let name = format!(
                ".dispatch-{}.tmp",
                nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
            );
            let parent = native::pinned(&version)?;
            let mut file = native::open(&parent, name.as_ref(), Some(0o700))?;
            let result = (|| {
                file.write_all(bytes)?;
                file.sync_all()?;
                match native::publish(&parent, name.as_ref(), "dispatch-helper".as_ref(), false) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => valid(),
                    Err(error) => Err(error),
                }
            })();
            let _ = native::remove(&parent, name.as_ref());
            result?;
        }
        Err(error) => return Err(error),
    }
    if let Some(release) = release {
        stamp(&version, release)?;
    }
    if !yields(bin, release) {
        link(bin, &relative(&digest))?;
    }
    sweep(base);
    Ok(digest)
}

/// Writes `folder/release` before this build is first linked, unless it has one: a build's bytes
/// fix its version, so a stamp already there stands.
fn stamp(folder: &Path, release: &str) -> io::Result<()> {
    if fs::symlink_metadata(folder.join("release")).is_ok() {
        return Ok(());
    }
    let mut nonce = [0u8; 16];
    random(&mut nonce)?;
    let name = format!(".dispatch-{}.tmp", nonce.iter().map(|b| format!("{b:02x}")).collect::<String>());
    let parent = native::pinned(folder)?;
    let mut file = native::open(&parent, name.as_ref(), Some(0o600))?;
    let result = (|| {
        file.write_all(release.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        match native::publish(&parent, name.as_ref(), "release".as_ref(), false) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    })();
    let _ = native::remove(&parent, name.as_ref());
    result
}

/// Caller holds bin/.lock. Points `bin/dispatch-helper` at `relative` unless it already does,
/// through a staged link and one rename, so the stable path never goes missing.
fn link(bin: &Path, relative: &Path) -> io::Result<()> {
    let path = bin.join("dispatch-helper");
    if fs::read_link(&path).is_ok_and(|current| current == relative) {
        return Ok(());
    }
    let mut nonce = [0u8; 16];
    random(&mut nonce)?;
    let staged = bin.join(format!(
        ".dispatch-{}.tmp",
        nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    symlink(relative, &staged)?;
    let result = fs::rename(&staged, &path);
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}


/// A day: a build used more recently stays even when nothing holds it (0.1.9 hooks/storage.rs RECENT).
const RECENT: Duration = Duration::from_secs(24 * 60 * 60);

fn digest(name: &str) -> bool { name.len() == 64 && name.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) }

/// 0.1.9 hooks/storage.rs `collect`: removes what no running helper holds. Under `bin/versions` (SSH bootstrap uploads)
/// and `bin/launchers` (published builds) a build folder nothing changed for a day, that no running helper holds
/// (`hold`) and that the stable `bin/dispatch-helper` does not name; a run folder whose helper is gone (`run`); a chat
/// attachment folder nothing changed for a day that no queued message names. The caller holds the storage lock
/// (`publish`'s, `collect`'s); anything unsafe or unknown stays.
fn sweep(base: &Path) {
    let bin = base.join("bin");
    let linked = bin.join("dispatch-helper").canonicalize().ok().and_then(|path| path.parent().map(Path::to_path_buf));
    for store in ["versions", "launchers"] {
        for (name, path) in entries(&bin.join(store)) {
            if !digest(&name) || linked.as_ref().is_some_and(|target| path.canonicalize().ok().as_ref() == Some(target)) { continue }
            let _ = unused(&path);
        }
    }
    for (name, path) in entries(&base.join("run")) {
        if name.strip_prefix("native-").is_some_and(|rest| rest.split('-').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))) { let _ = run(&path); }
    }
    let queued = queued(base);
    for (name, path) in entries(&base.join(crate::parts::chat::attachments::DIRECTORY)) {
        if name.len() == 32 && name.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) && !queued.contains(&name) { let _ = unused(&path); }
    }
}

/// Up to 1024 entries of `directory`, by name.
fn entries(directory: &Path) -> Vec<(String, PathBuf)> {
    fs::read_dir(directory).into_iter().flatten().take(1024).flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path()))).collect()
}

/// 0.1.9 storage.rs `run`: a helper's run folder (native/startup.rs `native-<pid>-<n>`) whose `lock` nobody holds, holding
/// only that lock and its generated shell startup folders, is removed. A live, foreign or unknown one stays. Unlike
/// 0.1.9's, a starting helper makes its folder without the storage lock (native/startup.rs `get`): one younger than
/// a minute may not hold its lock yet, and stays.
fn run(path: &Path) -> io::Result<()> {
    let anchor = native::pinned(path)?;
    let m = anchor.metadata()?;
    if !m.is_dir() || m.uid() != unsafe { getuid() } || m.mode() & 0o077 != 0 { return Err(io::ErrorKind::PermissionDenied.into()) }
    if m.modified()?.elapsed().map_or(true, |age| age < Duration::from_secs(60)) { return Ok(()) }
    let lock = fs::File::open(path.join("lock"))?;
    if unsafe { flock(lock.as_raw_fd(), 2 | 4) } != 0 { return Ok(()) }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let m = entry.path().symlink_metadata()?;
        let known = name == "lock" && m.is_file() || name.to_str().is_some_and(digest) && m.is_dir();
        if !known || m.uid() != unsafe { getuid() } || m.mode() & 0o077 != 0 { return Err(io::ErrorKind::InvalidData.into()) }
    }
    // Never follows links; the folder holds only what the helper put there.
    anchored(path, &anchor)
}

/// `path` removed whole only while it still names the folder `anchor` holds open (0.1.11 storage.rs `same`), the one
/// checked above: a folder put in its place meanwhile is never the one removed.
fn anchored(path: &Path, anchor: &fs::File) -> io::Result<()> {
    let (now, held) = (fs::symlink_metadata(path)?, anchor.metadata()?);
    if !now.is_dir() || (now.dev(), now.ino()) != (held.dev(), held.ino()) { return Err(io::ErrorKind::PermissionDenied.into()) }
    fs::remove_dir_all(path)
}

/// 0.1.9 storage.rs `queued`: the attachment folders queued messages name (`state/queue/*.q`, chat/queue/store.rs): a
/// message may wait longer than a day for its agent. Read as bytes, `attachments/` or JSON's `attachments\/` then the
/// folder, so a file this helper can't parse still keeps what it names.
fn queued(base: &Path) -> std::collections::HashSet<String> {
    let marker = crate::parts::chat::attachments::DIRECTORY.as_bytes();
    let mut names = std::collections::HashSet::new();
    for (name, path) in entries(&base.join("state").join(crate::parts::chat::queue::store::DIRECTORY)) {
        if !name.ends_with(".q") || fs::symlink_metadata(&path).map_or(true, |m| !m.is_file() || m.len() > crate::parts::chat::queue::store::LIMIT) { continue }
        let Ok(bytes) = fs::read(&path) else { continue };
        let mut rest = &bytes[..];
        while let Some(at) = rest.windows(marker.len()).position(|window| window == marker) {
            rest = &rest[at + marker.len()..];
            let after = rest.strip_prefix(b"\\").unwrap_or(rest);
            let Some(after) = after.strip_prefix(b"/") else { continue };
            let name = &after[..after.len().min(32)];
            if name.len() == 32 && name.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
                names.insert(String::from_utf8_lossy(name).into_owned());
            }
        }
    }
    names
}

/// 0.1.9 hooks.rs:233-235: each helper start collects, under the storage lock (`publish`'s); one busy now is left to
/// the next start.
pub(crate) fn collect() {
    let Some(home) = std::env::var_os("HOME") else { return };
    let base = PathBuf::from(home).join(".dispatch");
    if !fs::symlink_metadata(&base).is_ok_and(|m| m.is_dir()) { return }
    let Ok(_storage) = advisory(&base.join("lock"), Instant::now() + Duration::from_millis(200)) else { return };
    sweep(&base);
}

/// Removes a private build folder of ours nothing changed for `RECENT` and no running helper holds (0.1.9 `unused`).
fn unused(path: &Path) -> io::Result<()> {
    let anchor = native::pinned(path)?;
    let m = anchor.metadata()?;
    if !m.is_dir() || m.uid() != unsafe { getuid() } || m.mode() & 0o077 != 0 { return Err(io::ErrorKind::PermissionDenied.into()) }
    let mut newest = m.modified()?;
    for entry in fs::read_dir(path)? { newest = newest.max(entry?.path().symlink_metadata()?.modified()?); }
    if newest.elapsed().map_or(true, |age| age < RECENT) { return Ok(()) }
    // A running build holds its folder's `lock` shared (`hold`): one we cannot take exclusively is someone's.
    let lock = match fs::File::open(path.join("lock")) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if lock.as_ref().is_some_and(|file| unsafe { flock(file.as_raw_fd(), 2 | 4) } != 0) { return Ok(()) }
    anchored(path, &anchor)
}

/// 0.1.9 hooks/storage.rs `version`: a helper running from a stored build holds its folder's `lock` shared for its
/// lifetime and dates it, so `sweep` keeps it. None when this executable is not a stored build.
pub(crate) fn hold() -> Option<fs::File> {
    let executable = std::env::current_exe().ok()?.canonicalize().ok()?;
    let folder = executable.parent()?;
    let store = folder.parent()?;
    if executable.file_name()? != "dispatch-helper" || !digest(folder.file_name()?.to_str()?)
        || !matches!(store.file_name()?.to_str()?, "versions" | "launchers") || store.parent()?.file_name()? != "bin" { return None }
    let file = fs::File::options().read(true).write(true).create(true).mode(0o600).open(folder.join("lock")).ok()?;
    if unsafe { flock(file.as_raw_fd(), 1 | 4) } != 0 { return None }
    let _ = file.set_modified(std::time::SystemTime::now());
    Some(file)
}

fn random(bytes: &mut [u8]) -> io::Result<()> { fs::File::open("/dev/urandom")?.read_exact(bytes) }
fn private(path:&Path)->io::Result<fs::File> {
    let flags=if cfg!(target_vendor="apple"){0x100|4|0x1000000}else if cfg!(target_arch="aarch64"){0x8000|0x800|0x80000}else{0x20000|0x800|0x80000};
    fs::File::options().read(true).custom_flags(flags).open(path)
}
fn advisory(path:&Path,deadline:Instant)->io::Result<fs::File> {
    let flags=if cfg!(target_vendor="apple"){0x100|4|0x1000000}else if cfg!(target_arch="aarch64"){0x8000|0x800|0x80000}else{0x20000|0x800|0x80000};
    let file=fs::File::options().read(true).write(true).create(true).mode(0o600).custom_flags(flags).open(path)?;
    let m=file.metadata()?;
    if !m.is_file() || m.uid()!=unsafe{getuid()} || m.mode()&0o077!=0 || m.nlink()!=1 || m.len()!=0 {return Err(io::ErrorKind::PermissionDenied.into())}
    loop {
        if Instant::now()>=deadline{return Err(io::ErrorKind::TimedOut.into())}
        if unsafe{flock(file.as_raw_fd(),2|4)}==0{return Ok(file)}
        let error=io::Error::last_os_error();
        if !matches!(error.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted){return Err(error)}
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_vendor="apple")]
mod darwin {
use std::{io, mem::size_of_val};
fn invalid()->io::Error {io::ErrorKind::InvalidData.into()}
unsafe extern "C" {fn proc_pidinfo(pid:i32,flavor:i32,arg:u64,buffer:*mut std::ffi::c_void,size:i32)->i32;}
#[repr(C)]
struct Stat {
    device: u32,
    mode: u16,
    links: u16,
    inode: u64,
    uid: u32,
    gid: u32,
    atime: i64,
    ansec: i64,
    mtime: i64,
    mnsec: i64,
    ctime: i64,
    cnsec: i64,
    birth: i64,
    bnsec: i64,
    size: i64,
    blocks: i64,
    blksize: i32,
    flags: u32,
    generation: u32,
    rdev: u32,
    spare: [i64; 2],
}
#[repr(C)]
struct Vnode {
    stat: Stat,
    kind: i32,
    pad: i32,
    fsid: [i32; 2],
}
#[repr(C)]
struct VnodePath {
    node: Vnode,
    path: [u8; 1024],
}
#[repr(C)]
struct Region {
    protection: u32,
    max: u32,
    inheritance: u32,
    flags: u32,
    offset: u64,
    behavior: u32,
    wired: u32,
    tag: u32,
    resident: u32,
    private: u32,
    swapped: u32,
    dirtied: u32,
    references: u32,
    shadow: u32,
    share: u32,
    private_resident: u32,
    shared_resident: u32,
    object: u32,
    depth: u32,
    address: u64,
    size: u64,
}
#[repr(C)]
struct RegionPath {
    region: Region,
    vnode: VnodePath,
}
pub(super) fn image(pid: u32, path: &std::path::Path) -> io::Result<std::fs::File> {
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    // The kernel names a mapped image by its resolved path (/tmp is /private/tmp); the
    // identity itself comes from the mapped vnode below, not from this name.
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let path = resolved.as_path();
    let mut address = 0u64;
    for _ in 0..16_384 {
        // SAFETY: native integer/byte layouts checked against proc_info.h in the ABI test.
        let mut info: RegionPath = unsafe { std::mem::zeroed() };
        if unsafe {
            proc_pidinfo(
                pid as i32,
                8,
                address,
                (&mut info as *mut RegionPath).cast(),
                size_of_val(&info) as i32,
            )
        } != size_of_val(&info) as i32
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        address = info
            .region
            .address
            .checked_add(info.region.size)
            .filter(|next| *next > address)
            .ok_or_else(invalid)?;
        if info.region.protection & 4 == 0 {
            continue;
        }
        let end = info
            .vnode
            .path
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(invalid)?;
        if &info.vnode.path[..end] != path.as_os_str().as_bytes() {
            continue;
        }
        let stat = info.vnode.node.stat;
        if stat.mode & 0o170000 != 0o100000 || stat.mode & 0o111 == 0 || stat.size < 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let file = std::fs::File::open(format!("/.vol/{}/{}", stat.device, stat.inode))?;
        let m = file.metadata()?;
        if !m.is_file()
            || m.mode() & 0o111 == 0
            || m.dev() as u32 != stat.device
            || m.ino() != stat.inode
            || m.len() != stat.size as u64
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        return Ok(file);
    }
    Err(io::ErrorKind::PermissionDenied.into())
}


}

#[cfg(test)]
#[path="executable.test.rs"]
mod tests;
#[cfg(test)]
#[path="executable.collect.test.rs"]
mod collect_tests;
