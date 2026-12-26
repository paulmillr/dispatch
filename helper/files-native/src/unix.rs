//! Pinned filesystem operations retained from OUR57d58c2.
use std::{ffi::{CStr,OsStr,c_char,c_void},fs::File,io,os::{fd::{AsRawFd,FromRawFd},unix::ffi::OsStrExt},path::Path};
pub const EEXIST: i32 = 17;
pub(super) const ENOTDIR: i32 = 20;
pub(super) const ELOOP: i32 = if cfg!(target_vendor = "apple") { 62 } else { 40 };
pub const ESTALE: i32 = if cfg!(target_vendor = "apple") { 70 } else { 116 };
// open(2) flags. Linux arm64 swaps O_DIRECTORY and O_NOFOLLOW with x86-64's O_DIRECT and O_LARGEFILE.
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "x86_64", target_arch = "aarch64"))
))]
compile_error!("open(2) flags are defined for x86-64 and arm64 Linux only");
pub const O_NONBLOCK: i32 = if cfg!(target_vendor = "apple") { 4 } else { 0x800 };
pub const O_NOFOLLOW: i32 = if cfg!(target_vendor = "apple") {
    0x100
} else if cfg!(target_arch = "aarch64") {
    0x8000
} else {
    0x20000
};
pub const O_DIRECTORY: i32 = if cfg!(target_vendor = "apple") {
    0x100000
} else if cfg!(target_arch = "aarch64") {
    0x4000
} else {
    0x10000
};
pub const O_CLOEXEC: i32 = if cfg!(target_vendor = "apple") {
    0x1000000
} else {
    0x80000
};
/// A terminal opened by mistake (a walk meeting a device) never becomes the controlling one.
const O_NOCTTY: i32 = if cfg!(target_vendor = "apple") { 0x20000 } else { 0x100 };

/// Open a directory without following a symlink.
pub fn pinned(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options().read(true).custom_flags(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK).open(path)
}

/// Pin the parent once; guarded transactions reject a symlink, plain IO accepts path aliases.
pub fn directory(path: &Path, expected: bool) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = if expected {
        pinned(path)?
    } else {
        File::options().read(true).custom_flags(O_DIRECTORY | O_CLOEXEC | O_NONBLOCK).open(path)?
    };
    if expected && unsafe { flock(file.as_raw_fd(), 2) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

fn component(name: &OsStr) -> io::Result<std::ffi::CString> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    std::ffi::CString::new(bytes).map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// Open only this pinned directory's child, never follow the child's symlink.
pub fn open(parent: &File, name: &OsStr, mode: Option<u32>) -> io::Result<File> {
    child(parent, name, mode, 0)
}

/// Open an existing regular file for append through a pinned directory.
pub(super) fn append(parent: &File, name: &OsStr) -> io::Result<File> {
    existing(parent, name, if cfg!(target_os = "linux") { 0x400 } else { 0x8 })
}

/// Open an existing file for writing through a pinned directory, its contents left as they are.
pub(super) fn writable(parent: &File, name: &OsStr) -> io::Result<File> {
    existing(parent, name, 0)
}

fn existing(parent: &File, name: &OsStr, extra: i32) -> io::Result<File> {
    let name = component(name)?;
    let flags = O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK | O_NOCTTY | 1 | extra;
    unsafe extern "C" {
        fn openat(fd: i32, path: *const c_char, flags: i32, ...) -> i32;
    }
    // SAFETY: validated one-component name and borrowed live directory.
    let fd = unsafe { openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Create one symbolic link through a pinned parent without traversing paths outside it.
pub(super) fn symlink(parent: &File, target: &[u8], name: &OsStr) -> io::Result<()> {
    let target = std::ffi::CString::new(target).map_err(|_| io::ErrorKind::InvalidInput)?;
    let name = component(name)?;
    unsafe extern "C" {
        fn symlinkat(target: *const c_char, fd: i32, path: *const c_char) -> i32;
    }
    // SAFETY: validated NUL-terminated target and one-component child name beneath borrowed pinned directory.
    if unsafe { symlinkat(target.as_ptr(), parent.as_raw_fd(), name.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Create one child directory through a pinned parent.
pub fn mkdir(parent: &File, name: &OsStr, mode: u32) -> io::Result<()> {
    let name = component(name)?;
    #[cfg(target_vendor = "apple")]
    type Mode = u16;
    #[cfg(not(target_vendor = "apple"))]
    type Mode = u32;
    unsafe extern "C" {
        fn mkdirat(fd: i32, path: *const c_char, mode: Mode) -> i32;
    }
    let mode = Mode::try_from(mode & 0o7777).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: validated one-component name and borrowed live directory.
    if unsafe { mkdirat(parent.as_raw_fd(), name.as_ptr(), mode) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// This pinned directory's child folder, never through a symlink (ELOOP) and never anything else (ENOTDIR).
pub fn folder(parent: &File, name: &OsStr) -> io::Result<File> {
    child(parent, name, None, O_DIRECTORY)
}

fn child(parent: &File, name: &OsStr, mode: Option<u32>, extra: i32) -> io::Result<File> {
    let name = component(name)?;
    let flags = O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK | O_NOCTTY | extra
        | mode.map_or(0, |_| {
            if cfg!(target_os = "linux") {
                1 | 0x40 | 0x80
            } else {
                1 | 0x200 | 0x800
            }
        });
    unsafe extern "C" {
        fn openat(fd: i32, path: *const c_char, flags: i32, ...) -> i32;
    }
    // SAFETY: validated one-component name, borrowed live directory, valid native flags.
    let fd = unsafe { openat(parent.as_raw_fd(), name.as_ptr(), flags, mode.unwrap_or(0)) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new uniquely owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// The names in an open directory, read through its descriptor (so a path swapped meanwhile cannot change what is
/// listed), without `.` and `..`, each with its readdir type (DT_*; 0 when the file system does not say).
pub(super) fn entries(directory: &File) -> io::Result<Vec<(std::ffi::OsString, u8)>> {
    entries_with_limit(directory, None)
}

/// The names in `directory`, refusing before retaining more than `limit`. Packing uses this because its entry
/// bound must also bound memory for one exceptionally wide directory.
pub(super) fn entries_bounded(directory: &File, limit: usize) -> io::Result<Vec<(std::ffi::OsString, u8)>> {
    entries_with_limit(directory, Some(limit))
}

fn entries_with_limit(directory: &File, limit: Option<usize>) -> io::Result<Vec<(std::ffi::OsString, u8)>> {
    use std::os::fd::IntoRawFd;
    unsafe extern "C" {
        // Intel Macs: the 64-bit-inode entries (their dirent and DIR layouts) are the $INODE64 symbols, as the SDK
        // headers bind them; the bare names are the legacy 32-bit-inode ones.
        #[cfg_attr(all(target_vendor = "apple", target_arch = "x86_64"), link_name = "fdopendir$INODE64")]
        fn fdopendir(fd: i32) -> *mut c_void;
        #[cfg_attr(all(target_vendor = "apple", target_arch = "x86_64"), link_name = "readdir$INODE64")]
        fn readdir(stream: *mut c_void) -> *const u8;
        #[cfg_attr(all(target_vendor = "apple", target_arch = "x86_64"), link_name = "rewinddir$INODE64")]
        fn rewinddir(stream: *mut c_void);
        fn closedir(stream: *mut c_void) -> i32;
        #[cfg(target_vendor = "apple")]
        fn __error() -> *mut i32;
        #[cfg(target_os = "linux")]
        fn __errno_location() -> *mut i32;
    }
    // struct dirent: d_type and d_name after the 64-bit d_ino and seek offset, the 16-bit record length and, on
    // Apple platforms, the 16-bit name length (sys/dirent.h; Linux's dirent.h for 64-bit targets).
    const TYPE: usize = if cfg!(target_vendor = "apple") { 20 } else { 18 };
    const NAME: usize = TYPE + 1;
    // The stream takes its own descriptor: the caller's stays open and is read from the start.
    let fd = directory.try_clone()?.into_raw_fd();
    // SAFETY: fd is a fresh descriptor this call owns; fdopendir takes it on success.
    let stream = unsafe { fdopendir(fd) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: fdopendir failed, so the descriptor is still ours to close.
        drop(unsafe { File::from_raw_fd(fd) });
        return Err(error);
    }
    // SAFETY: errno is this thread's; the stream is live until closedir below.
    let errno = unsafe {
        #[cfg(target_vendor = "apple")]
        let location = __error();
        #[cfg(target_os = "linux")]
        let location = __errno_location();
        rewinddir(stream);
        location
    };
    let mut names = Vec::new();
    let result = loop {
        // SAFETY: readdir's NULL is its end only when errno is still 0.
        unsafe { *errno = 0 };
        let entry = unsafe { readdir(stream) };
        if entry.is_null() {
            let number = unsafe { *errno };
            break if number == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(number)) };
        }
        // SAFETY: a non-NULL entry is a whole dirent valid until the next readdir; d_name is NUL-terminated.
        let (kind, name) = unsafe { (*entry.add(TYPE), CStr::from_ptr(entry.add(NAME).cast())) };
        let name = name.to_bytes();
        if name != b"." && name != b".." {
            if limit.is_some_and(|limit| names.len() == limit) {
                break Err(io::Error::new(
                    io::ErrorKind::QuotaExceeded,
                    "more entries than the limit",
                ));
            }
            names.push((OsStr::from_bytes(name).to_owned(), kind));
        }
    };
    // SAFETY: the stream from fdopendir, closed once (with its descriptor).
    unsafe { closedir(stream) };
    result.map(|()| names)
}

/// A symbolic link's target, read through the pinned parent; EINVAL when `name` is not a link.
pub(super) fn read_link(parent: &File, name: &OsStr) -> io::Result<Vec<u8>> {
    let name = component(name)?;
    unsafe extern "C" {
        fn readlinkat(fd: i32, path: *const c_char, buffer: *mut c_char, size: usize) -> isize;
    }
    let mut buffer = vec![0u8; 4096];
    loop {
        // SAFETY: validated one-component name, borrowed live directory, writable buffer of its length.
        let length = unsafe { readlinkat(parent.as_raw_fd(), name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) };
        let Ok(length) = usize::try_from(length) else {
            return Err(io::Error::last_os_error());
        };
        // A target that filled the buffer may be longer: read it again into a larger one, within reason.
        if length < buffer.len() {
            buffer.truncate(length);
            return Ok(buffer);
        }
        if buffer.len() >= 1 << 16 {
            return Err(io::Error::other("a symbolic link target over 64 KiB"));
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

/// The owner's permission bits on this pinned directory's child set to `mode`, never through a symlink (refused).
pub(super) fn chmod(parent: &File, name: &OsStr, mode: u32) -> io::Result<()> {
    let name = component(name)?;
    #[cfg(target_vendor = "apple")]
    type Mode = u16;
    #[cfg(target_os = "linux")]
    type Mode = u32;
    unsafe extern "C" {
        fn fchmodat(fd: i32, path: *const c_char, mode: Mode, flags: i32) -> i32;
    }
    const AT_SYMLINK_NOFOLLOW: i32 = if cfg!(target_vendor = "apple") { 0x20 } else { 0x100 };
    let mode = Mode::try_from(mode & 0o7777).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: validated one-component name, borrowed live directory, permission bits only.
    if unsafe { fchmodat(parent.as_raw_fd(), name.as_ptr(), mode, AT_SYMLINK_NOFOLLOW) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[repr(C, align(8))]
struct StatBuf([u8; 256]);

fn lstat_at(parent: &File, name: &OsStr) -> io::Result<[u8; 256]> {
    let name = component(name)?;
    unsafe extern "C" {
        // Intel Macs: the 64-bit-inode struct stat is fstatat$INODE64's (the bare name is the legacy layout).
        #[cfg_attr(all(target_vendor = "apple", target_arch = "x86_64"), link_name = "fstatat$INODE64")]
        fn fstatat(fd: i32, path: *const c_char, value: *mut c_void, flags: i32) -> i32;
    }
    const AT_SYMLINK_NOFOLLOW: i32 = if cfg!(target_vendor = "apple") { 0x20 } else { 0x100 };
    // 8-byte aligned room for struct stat (144 bytes on Apple and x86-64 Linux, 128 on arm64 Linux).
    let mut value = StatBuf([0u8; 256]);
    // SAFETY: validated one-component name, borrowed live directory, 8-byte aligned storage larger than struct stat on supported ABIs.
    if unsafe { fstatat(parent.as_raw_fd(), name.as_ptr(), value.0.as_mut_ptr().cast(), AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value.0)
}

/// Whether anything is at `name` in the pinned `parent`, never following it: a symlink (even dangling), a socket
/// or a file this account cannot open is there all the same.
pub fn exists(parent: &File, name: &OsStr) -> io::Result<bool> {
    match lstat_at(parent, name) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Device and inode of one child of a pinned directory, without following a symlink and without needing read
/// permission or opening special files.
pub(super) fn identity(parent: &File, name: &OsStr) -> io::Result<messages::api::FilesIdentity> {
    let value = lstat_at(parent, name)?;
    #[cfg(target_vendor = "apple")]
    let device = u32::from_ne_bytes(value[..4].try_into().unwrap()).into();
    #[cfg(not(target_vendor = "apple"))]
    let device = u64::from_ne_bytes(value[..8].try_into().unwrap());
    let inode = u64::from_ne_bytes(value[8..16].try_into().unwrap());
    Ok(messages::api::FilesIdentity { device, inode })
}

pub fn remove(parent: &File, name: &OsStr) -> io::Result<()> {
    let name = component(name)?;
    unsafe extern "C" {
        fn unlinkat(fd: i32, path: *const c_char, flags: i32) -> i32;
    }
    // SAFETY: pinned directory and validated child name, no symlink traversal.
    if unsafe { unlinkat(parent.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    // unlink(dir) is EISDIR on Linux, EPERM on Darwin; keep both operations pinned.
    if error.raw_os_error() != Some(if cfg!(target_vendor = "apple") { 1 } else { 21 }) {
        return Err(error);
    }
    let flags = if cfg!(target_vendor = "apple") {
        0x80
    } else {
        0x200
    };
    // SAFETY: validated child beneath a borrowed pinned parent, nonrecursive AT_REMOVEDIR.
    if unsafe { unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } == 0 {
        return Ok(());
    }
    let directory = io::Error::last_os_error();
    Err(if directory.raw_os_error() == Some(20) {
        error
    } else {
        directory
    })
}

fn rename_with_flags(
    from: &File,
    source: &OsStr,
    to: &File,
    target: &OsStr,
    linux_flags: u32,
    darwin_flags: u32,
) -> io::Result<()> {
    let source = component(source)?;
    let target = component(target)?;
    let (first, second) = (from.as_raw_fd(), to.as_raw_fd());
    #[cfg(target_os = "linux")]
    let status = {
        let _ = darwin_flags;
        unsafe extern "C" {
            fn syscall(number: std::ffi::c_long, ...) -> std::ffi::c_long;
        }
        #[cfg(target_arch = "x86_64")]
        const NUMBER: std::ffi::c_long = 316;
        #[cfg(target_arch = "aarch64")]
        const NUMBER: std::ffi::c_long = 276;
        // SAFETY: native renameat2 ABI, pinned fds and validated child names.
        unsafe { syscall(NUMBER, first, source.as_ptr(), second, target.as_ptr(), linux_flags) }
    };
    #[cfg(target_vendor = "apple")]
    let status = {
        let _ = linux_flags;
        unsafe extern "C" {
            fn renameatx_np(first: i32, source: *const c_char, second: i32, target: *const c_char, flags: u32) -> i32;
        }
        // SAFETY: Darwin renameatx_np with pinned fds and validated child names.
        unsafe { renameatx_np(first, source.as_ptr(), second, target.as_ptr(), darwin_flags) as std::ffi::c_long }
    };
    if status == 0 {
        Ok(())
    } else {
        Err(unreplacing(io::Error::last_os_error()))
    }
}

/// Atomic publication relative to the same parent used for checking and writing.
pub fn publish(
    parent: &File,
    source: &OsStr,
    target: &OsStr,
    replace: bool,
) -> io::Result<()> {
    if !replace {
        return rename_with_flags(parent, source, parent, target, 1, 4);
    }
    let source = component(source)?;
    let target = component(target)?;
    let fd = parent.as_raw_fd();
    unsafe extern "C" {
        fn renameat(first: i32, source: *const c_char, second: i32, target: *const c_char) -> i32;
    }
    // SAFETY: owned pinned directory and valid terminated child names.
    if unsafe { renameat(fd, source.as_ptr(), fd, target.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Atomically swap two children of one pinned directory. A checked replacement uses this so it can inspect the
/// exact object displaced by publication and roll the swap back if it is not the object the caller authorized.
pub fn exchange(parent: &File, first: &OsStr, second: &OsStr) -> io::Result<()> {
    rename_with_flags(parent, first, parent, second, 2, 2)
}

/// A no-replace rename's failure: a file system without it (Linux renameat2 EINVAL, Darwin renameatx_np ENOTSUP)
/// says so plainly, as Unsupported without an OS number.
pub fn unreplacing(error: io::Error) -> io::Error {
    let unsupported = if cfg!(target_vendor = "apple") { 45 } else { 22 };
    if error.raw_os_error() == Some(unsupported) {
        io::Error::new(io::ErrorKind::Unsupported, "this file system cannot rename without replacing")
    } else {
        error
    }
}

unsafe extern "C" { pub fn flock(fd: i32, operation: i32) -> i32; pub fn getuid() -> u32; }

pub(super) fn rename(from: &File, source: &OsStr, to: &File, target: &OsStr) -> io::Result<()> {
    rename_with_flags(from, source, to, target, 1, 4)
}

/// The entries, identities and existence read here are std's (whose bindings are the platform's own): a struct read
/// with another symbol's layout (Intel Macs' legacy 32-bit-inode `readdir`/`fstatat`) gives other names and numbers.
#[cfg(test)]
mod abi {
    use std::{ffi::OsStr, fs::{self, File}, os::unix::fs::MetadataExt};

    #[test]
    fn entries_identity_and_existence_agree_with_std() {
        if isolation::isolated() { return; }
        let root = std::env::temp_dir().join(format!("dispatch-files-native-abi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("folder")).unwrap();
        fs::write(root.join("a file"), b"x").unwrap();
        fs::write(root.join("ü-named"), b"y").unwrap();
        let directory = File::open(&root).unwrap();
        let mut listed = super::entries(&directory).unwrap();
        listed.sort();
        let mut expected = fs::read_dir(&root).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), if entry.file_type().unwrap().is_dir() { 4u8 } else { 8u8 })
        }).collect::<Vec<_>>();
        expected.sort();
        assert_eq!(listed, expected, "readdir's names and d_type at this ABI's offsets");
        for name in ["a file", "ü-named", "folder"] {
            let metadata = fs::symlink_metadata(root.join(name)).unwrap();
            let identity = super::identity(&directory, OsStr::new(name)).unwrap();
            assert_eq!(identity.inode, metadata.ino(), "{name}'s inode");
            #[cfg(target_os = "macos")]
            assert_eq!(identity.device, u64::from(metadata.dev() as u32), "{name}'s device");
            #[cfg(target_os = "linux")]
            assert_eq!(identity.device, metadata.dev(), "{name}'s device");
            assert!(super::exists(&directory, OsStr::new(name)).unwrap());
        }
        assert!(!super::exists(&directory, OsStr::new("absent")).unwrap());
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Gives `to` what `from` has beside its bytes, mode and owner: extended attributes and access control lists. False when
/// a new file cannot have them all, so replacing `from` by `to` would lose some.
#[cfg(target_vendor = "apple")]
pub(super) fn carry(from: &File, to: &File) -> bool {
    unsafe extern "C" {
        fn fcopyfile(from: i32, to: i32, state: *mut c_void, flags: u32) -> i32;
    }
    const COPYFILE_ACL: u32 = 1;
    const COPYFILE_XATTR: u32 = 4;
    // SAFETY: two live descriptors and no state.
    unsafe { fcopyfile(from.as_raw_fd(), to.as_raw_fd(), std::ptr::null_mut(), COPYFILE_ACL | COPYFILE_XATTR) == 0 }
}

/// Linux has no one call for it: a file with any attribute but its SELinux label (which a new file gets from its folder)
/// is not carried.
#[cfg(target_os = "linux")]
pub(super) fn carry(from: &File, _to: &File) -> bool {
    unsafe extern "C" {
        fn flistxattr(fd: i32, list: *mut c_char, size: usize) -> isize;
    }
    let mut names = vec![0u8; 65_536];
    // SAFETY: a live descriptor and a buffer of the size given.
    let length = unsafe { flistxattr(from.as_raw_fd(), names.as_mut_ptr().cast(), names.len()) };
    if length < 0 {
        // EOPNOTSUPP: the file system keeps none.
        return io::Error::last_os_error().raw_os_error() == Some(95);
    }
    names[..length as usize].split(|byte| *byte == 0).all(|name| name.is_empty() || name == b"security.selinux")
}
