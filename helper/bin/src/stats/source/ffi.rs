//! Native layouts from c1654cc's pinned libc and the system headers, for 64-bit targets.
use super::{Disk, invalid};
#[cfg(target_os = "macos")]
pub(super) use files_native::space::Statfs;
use std::{
    ffi::{CStr, c_long},
    io,
    path::Path,
};

#[cfg(target_os = "linux")]
type Clock = i32;
#[cfg(target_os = "macos")]
type Clock = u32;

unsafe extern "C" {
    pub(super) fn sysconf(name: i32) -> c_long;
    fn getuid() -> u32;
}

pub(super) fn clock(clock: Clock) -> io::Result<f64> {
    #[repr(C)]
    struct Time { sec: i64, nanos: i64 }
    unsafe extern "C" { fn clock_gettime(clock: Clock, value: *mut Time) -> i32; }
    let mut value = Time { sec: 0, nanos: 0 };
    // SAFETY: the OS initializes exactly one native timespec.
    if unsafe { clock_gettime(clock, &mut value) } != 0 { return Err(io::Error::last_os_error()) }
    Ok(value.sec as f64 + value.nanos as f64 / 1e9)
}

pub(super) fn time(local: bool) -> io::Result<f64> {
    #[cfg(target_os = "linux")]
    let clock = {
        let _ = local;
        1 // CLOCK_MONOTONIC.
    };
    #[cfg(target_os = "macos")]
    let clock = if local { 8 } else { 6 }; // CLOCK_UPTIME_RAW / CLOCK_MONOTONIC.
    self::clock(clock)
}

pub(super) fn home() -> io::Result<String> {
    crate::process::lookup_passwd(unsafe { getuid() }, 65_536, false, |value| {
        if value.home.is_null() || value.shell.is_null() {
            return Err(io::ErrorKind::NotFound.into());
        }
        // SAFETY: successful getpwuid_r returns terminated strings inside the live scratch buffer.
        Ok(unsafe { CStr::from_ptr(value.home) }.to_string_lossy().into_owned())
    })
}

pub(super) fn disk(path: &str) -> io::Result<Option<Disk>> {
    if path.as_bytes().contains(&0) {
        return Err(invalid());
    }
    let Ok(value) = files_native::space::stat(Path::new(path)) else {
        return Ok(None);
    };
    let block = files_native::space::block_size(&value).map_err(|_| invalid())?;
    let Some(total) = value.blocks.checked_mul(block) else {
        return Ok(None);
    };
    let Some(free) = value.available.checked_mul(block) else {
        return Ok(None);
    };
    Ok(Some(Disk {
        identity: value.identity,
        paths: vec![path.into()],
        total,
        free: free.min(total),
    }))
}

#[cfg(target_os = "linux")]
pub(super) fn units() -> io::Result<[u64; 2]> {
    // SAFETY: sysconf has scalar arguments only.
    let values = [2, 30].map(|name| unsafe { sysconf(name) }); // _SC_CLK_TCK / _SC_PAGESIZE.
    if values.iter().any(|value| *value <= 0) {
        return Err(invalid());
    }
    Ok(values.map(|value| value as u64))
}
