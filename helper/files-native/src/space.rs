use std::{io,ffi::{CString,c_char},mem::MaybeUninit};
fn invalid()->io::Error { io::ErrorKind::InvalidData.into() }
#[cfg(all(target_os = "linux", target_env = "musl"))]
type Word = u64;
#[cfg(all(target_os = "linux", not(target_env = "musl")))]
type Word = i64;

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct Statfs {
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

#[cfg(target_vendor = "apple")]
#[repr(C)]
pub struct Statfs {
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

unsafe extern "C" {
    // Intel Macs: the 64-bit-inode struct statfs above is statfs$INODE64's (the bare name is the legacy layout).
    #[cfg_attr(all(target_vendor = "apple", target_arch = "x86_64"), link_name = "statfs$INODE64")]
    fn statfs(path: *const c_char, value: *mut Statfs) -> i32;
}

pub fn stat(path: &std::path::Path) -> io::Result<Statfs> {
    use std::os::unix::ffi::OsStrExt;
    let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut value = MaybeUninit::zeroed();
    // SAFETY: terminated path and exact statfs storage, as in disk.
    if unsafe { statfs(name.as_ptr(), value.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { value.assume_init() })
}

pub fn block_size(value: &Statfs) -> io::Result<u64> {
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    {
        u64::try_from(value.block).map_err(|_| invalid())
    }
    #[cfg(any(target_vendor = "apple", target_env = "musl"))]
    {
        Ok(u64::from(value.block))
    }
}

/// Bytes this account may still write on the file system holding `path` (statfs's available blocks).
pub(super) fn available(path: &std::path::Path) -> io::Result<u64> {
    let value = stat(path)?;
    Ok(value.available.saturating_mul(block_size(&value)?))
}


/// Free space as `df` reports it (its own statfs): a struct read with another symbol's layout (Intel Macs' legacy
/// `statfs`) puts other fields where the block size and available count are.
#[cfg(test)]
mod abi {
    #[test]
    fn available_agrees_with_df() {
        if isolation::isolated() { return; }
        let path = std::env::temp_dir();
        let before = super::available(&path).unwrap();
        let output = std::process::Command::new("/bin/df").arg("-k").arg(&path).output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let fields = text.lines().nth(1).unwrap().split_whitespace().collect::<Vec<_>>();
        let df = fields[3].parse::<u64>().unwrap() * 1024;
        let after = super::available(&path).unwrap();
        // Other writers move it between the reads: within 1 GiB of df's figure, whose units are kibibytes.
        let (low, high) = (before.min(after), before.max(after));
        assert!(df + (1 << 30) >= low && high + (1 << 30) >= df, "statfs {before}..{after} bytes, df {df}");
    }
}
