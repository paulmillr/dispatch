use std::{io,ffi::{CString,c_char},mem::MaybeUninit};
fn invalid()->io::Error { io::ErrorKind::InvalidData.into() }
#[cfg(all(target_os = "linux", target_env = "musl"))]
type Word = u64;
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
type Word = i64;

#[cfg(target_os = "linux")]
#[repr(C)]
pub(super) struct Statfs {
    pub kind: Word,
    pub block: Word,
    pub blocks: u64,
    pub free: u64,
    pub available: u64,
    pub files: u64,
    pub unused: u64,
    pub identity: [i32; 2],
    pub name: Word,
    pub fragment: Word,
    pub flags: Word,
    pub reserved: [Word; 4],
}

#[cfg(target_os = "macos")]
#[repr(C)]
pub(super) struct Statfs {
    pub block: u32,
    pub iosize: i32,
    pub blocks: u64,
    pub free: u64,
    pub available: u64,
    pub files: u64,
    pub unused: u64,
    pub identity: [i32; 2],
    pub owner: u32,
    pub kind: u32,
    pub flags: u32,
    pub subtype: u32,
    pub name: [c_char; 16],
    pub mount: [c_char; 1024],
    pub device: [c_char; 1024],
    pub extended: u32,
    pub reserved: [u32; 7],
}

unsafe extern "C" { fn statfs(path:*const c_char,value:*mut Statfs)->i32; }
/// Bytes this account may still write on the file system holding `path` (statfs's available blocks).
pub(super) fn available(path: &std::path::Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut value = MaybeUninit::zeroed();
    // SAFETY: terminated path and exact statfs storage, as in disk.
    if unsafe { statfs(name.as_ptr(), value.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let value = unsafe { value.assume_init() };
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    let block = u64::try_from(value.block).map_err(|_| invalid())?;
    #[cfg(any(target_os = "macos", target_env = "musl"))]
    let block = u64::from(value.block);
    Ok(value.available.saturating_mul(block))
}

