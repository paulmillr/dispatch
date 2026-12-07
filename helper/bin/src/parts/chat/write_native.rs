//! Pinned file operations moved from core/system/native.rs.
use std::{
    ffi::{OsStr, c_char, c_void},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
};
pub(super) const EEXIST: i32 = 17;
pub(super) const ESTALE: i32 = if cfg!(target_vendor = "apple") { 70 } else { 116 };
// open(2) flags. Linux arm64 swaps O_DIRECTORY and O_NOFOLLOW with x86-64's O_DIRECT and O_LARGEFILE.
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "x86_64", target_arch = "aarch64"))
))]
compile_error!("open(2) flags are defined for x86-64 and arm64 Linux only");
pub(crate) const O_NONBLOCK: i32 = if cfg!(target_vendor = "apple") { 4 } else { 0x800 };
pub(crate) const O_NOFOLLOW: i32 = if cfg!(target_vendor = "apple") {
    0x100
} else if cfg!(target_arch = "aarch64") {
    0x8000
} else {
    0x20000
};
pub(super) const O_DIRECTORY: i32 = if cfg!(target_vendor = "apple") {
    0x100000
} else if cfg!(target_arch = "aarch64") {
    0x4000
} else {
    0x10000
};
pub(crate) const O_CLOEXEC: i32 = if cfg!(target_vendor = "apple") {
    0x1000000
} else {
    0x80000
};
/// A terminal opened by mistake (a walk meeting a device) never becomes the controlling one.
const O_NOCTTY: i32 = if cfg!(target_vendor = "apple") {
    0x20000
} else {
    0x100
};

/// Pin the parent once; guarded transactions reject a symlink, plain IO accepts path aliases.
pub(crate) fn directory(path: &Path, expected: super::Expected) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    const FLAGS: i32 = O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK;
    let flags = if expected == super::Expected::Any {
        FLAGS & !O_NOFOLLOW
    } else {
        FLAGS
    };
    let file = if expected == super::Expected::Any {
        File::options().read(true).custom_flags(flags).open(path)?
    } else { pinned(path)? };
    if expected != super::Expected::Any && unsafe { flock(file.as_raw_fd(), 2) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

pub(crate) fn pinned(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options().read(true).custom_flags(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK).open(path)
}

fn component(name: &OsStr) -> io::Result<std::ffi::CString> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    std::ffi::CString::new(bytes).map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// Open only this pinned directory's child, never follow the child's symlink.
pub(crate) fn open(parent: &File, name: &OsStr, mode: Option<u32>) -> io::Result<File> {
    child(parent, name, mode, 0)
}

pub(crate) fn mkdir(parent: &File, name: &OsStr, mode: u32) -> io::Result<()> {
    let name = component(name)?;
    #[cfg(target_vendor = "apple")]
    type Mode = u16;
    #[cfg(not(target_vendor = "apple"))]
    type Mode = u32;
    unsafe extern "C" { fn mkdirat(fd: i32, path: *const c_char, mode: Mode) -> i32; }
    let mode = Mode::try_from(mode & 0o7777).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: one validated component beneath the borrowed pinned parent.
    if unsafe { mkdirat(parent.as_raw_fd(), name.as_ptr(), mode) } == 0 { Ok(()) }
    else { Err(io::Error::last_os_error()) }
}

pub(crate) fn folder(parent: &File, name: &OsStr) -> io::Result<File> {
    child(parent, name, None, O_DIRECTORY)
}

fn child(parent: &File, name: &OsStr, mode: Option<u32>, extra: i32) -> io::Result<File> {
    let name = component(name)?;
    let flags = O_NOFOLLOW
        | O_CLOEXEC
        | O_NONBLOCK
        | O_NOCTTY
        | extra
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

/// Whether anything is at `name` in the pinned `parent`, never following it: a symlink (even dangling), a socket
/// or a file this account cannot open is there all the same.
pub(super) fn exists(parent: &File, name: &OsStr) -> io::Result<bool> {
    let name = component(name)?;
    unsafe extern "C" {
        #[cfg_attr(
            all(target_vendor = "apple", target_arch = "x86_64"),
            link_name = "fstatat$INODE64"
        )]
        fn fstatat(fd: i32, path: *const c_char, value: *mut c_void, flags: i32) -> i32;
    }
    const AT_SYMLINK_NOFOLLOW: i32 = if cfg!(target_vendor = "apple") {
        0x20
    } else {
        0x100
    };
    // Room for struct stat (144 bytes on macOS and x86-64 Linux, 128 on arm64 Linux); only the result is read.
    let mut value = [0u64; 32];
    // SAFETY: validated one-component name, borrowed live directory, storage larger than struct stat.
    if unsafe {
        fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            AT_SYMLINK_NOFOLLOW,
        )
    } == 0
    {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::NotFound {
        Ok(false)
    } else {
        Err(error)
    }
}

pub(crate) fn remove(parent: &File, name: &OsStr) -> io::Result<()> {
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

/// Atomic publication relative to the same parent used for checking and writing.
pub(crate) fn publish(
    parent: &File,
    source: &OsStr,
    target: &OsStr,
    replace: bool,
) -> io::Result<()> {
    let source = component(source)?;
    let target = component(target)?;
    let fd = parent.as_raw_fd();
    unsafe extern "C" {
        fn renameat(first: i32, source: *const c_char, second: i32, target: *const c_char) -> i32;
    }
    let status = if replace {
        // SAFETY: owned pinned directory and valid terminated child names.
        unsafe { renameat(fd, source.as_ptr(), fd, target.as_ptr()) as std::ffi::c_long }
    } else {
        #[cfg(target_os = "linux")]
        {
            unsafe extern "C" {
                fn syscall(number: std::ffi::c_long, ...) -> std::ffi::c_long;
            }
            #[cfg(target_arch = "x86_64")]
            const NUMBER: std::ffi::c_long = 316;
            #[cfg(target_arch = "aarch64")]
            const NUMBER: std::ffi::c_long = 276;
            // SAFETY: native renameat2 ABI, pinned fds and RENAME_NOREPLACE.
            unsafe { syscall(NUMBER, fd, source.as_ptr(), fd, target.as_ptr(), 1u32) }
        }
        #[cfg(target_vendor = "apple")]
        {
            unsafe extern "C" {
                fn renameatx_np(
                    first: i32,
                    source: *const c_char,
                    second: i32,
                    target: *const c_char,
                    flags: u32,
                ) -> i32;
            }
            // SAFETY: Darwin RENAME_EXCL and the same pinned directory for both children.
            unsafe { renameatx_np(fd, source.as_ptr(), fd, target.as_ptr(), 4) as std::ffi::c_long }
        }
    };
    if status == 0 {
        Ok(())
    } else if replace {
        Err(io::Error::last_os_error())
    } else {
        Err(unreplacing(io::Error::last_os_error()))
    }
}

/// Atomically swap two children of one pinned directory. A checked replacement uses this so it can inspect the
/// exact object displaced by publication and roll the swap back if it is not the object the caller authorized.
pub(super) fn exchange(parent: &File, first: &OsStr, second: &OsStr) -> io::Result<()> {
    let first = component(first)?;
    let second = component(second)?;
    let fd = parent.as_raw_fd();
    #[cfg(target_os = "linux")]
    let status = {
        unsafe extern "C" {
            fn syscall(number: std::ffi::c_long, ...) -> std::ffi::c_long;
        }
        #[cfg(target_arch = "x86_64")]
        const NUMBER: std::ffi::c_long = 316;
        #[cfg(target_arch = "aarch64")]
        const NUMBER: std::ffi::c_long = 276;
        // SAFETY: native renameat2 ABI, pinned fd, validated names and RENAME_EXCHANGE.
        unsafe { syscall(NUMBER, fd, first.as_ptr(), fd, second.as_ptr(), 2u32) }
    };
    #[cfg(target_vendor = "apple")]
    let status = {
        unsafe extern "C" {
            fn renameatx_np(
                first_fd: i32,
                first: *const c_char,
                second_fd: i32,
                second: *const c_char,
                flags: u32,
            ) -> i32;
        }
        // SAFETY: Darwin RENAME_SWAP, pinned fd and validated names.
        unsafe { renameatx_np(fd, first.as_ptr(), fd, second.as_ptr(), 2) as std::ffi::c_long }
    };
    if status == 0 {
        Ok(())
    } else {
        Err(unreplacing(io::Error::last_os_error()))
    }
}

/// A no-replace rename's failure: a file system without it (Linux renameat2 EINVAL, Darwin renameatx_np ENOTSUP)
/// says so plainly, as Unsupported without an OS number.
pub(super) fn unreplacing(error: io::Error) -> io::Error {
    let unsupported = if cfg!(target_vendor = "apple") { 45 } else { 22 };
    if error.raw_os_error() == Some(unsupported) {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "this file system cannot rename without replacing",
        )
    } else {
        error
    }
}
unsafe extern "C" {
    pub(super) fn flock(fd: i32, operation: i32) -> i32;
}

pub(crate) fn private(path:&Path)->io::Result<File>{
    use std::os::unix::fs::MetadataExt;
    let file=match pinned(path){
        Ok(file)=>file,
        Err(error)if error.kind()==io::ErrorKind::NotFound=>{
            let parent=private(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            let name=path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            match mkdir(&parent,name,0o700){Ok(())=>{},Err(error)if error.kind()==io::ErrorKind::AlreadyExists=>{},Err(error)=>return Err(error)}
            folder(&parent,name)?
        },Err(error)=>return Err(error),
    };
    let metadata=file.metadata()?;
    if metadata.uid()!=crate::process::uid()||metadata.mode()&0o022!=0{return Err(io::ErrorKind::PermissionDenied.into())}
    Ok(file)
}
