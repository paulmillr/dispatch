//! One helper types into an agent at a time. The helpers of one account on a host (a Mac's, a phone's) reach the same
//! agent through tmux; two that sent within about 20 ms both found its prompt empty, and the texts joined there.
//!
//! The lock is a byte of `~/.dispatch/run/typing.lock`, the agent's pid its offset: one empty file for every agent, with
//! nothing to clean up. It belongs to the open file (OFD), so it goes when that closes, however its helper ends.
use std::{fs::File, io, os::{fd::AsRawFd, unix::fs::OpenOptionsExt}, path::Path};

/// Held until dropped.
pub(crate) struct Lock(#[allow(dead_code)] File);

#[cfg(target_vendor = "apple")]
#[repr(C)]
struct Range { start: i64, length: i64, pid: i32, kind: i16, whence: i16 }
#[cfg(target_os = "linux")]
#[repr(C)]
struct Range { kind: i16, whence: i16, start: i64, length: i64, pid: i32 }

// F_OFD_SETLK and F_WRLCK, then O_NOFOLLOW.
#[cfg(target_vendor = "apple")]
const NUMBERS: (i32, i16, i32) = (90, 3, 0x100);
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const NUMBERS: (i32, i16, i32) = (37, 1, 0x8000);
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
const NUMBERS: (i32, i16, i32) = (37, 1, 0x20000);

unsafe extern "C" { fn fcntl(fd: i32, command: i32, ...) -> i32; }

/// The lock of agent `pid`, or None while another helper has it. Never waits.
pub(crate) fn take(run: &Path, pid: u32) -> io::Result<Option<Lock>> {
    let (set, write, nofollow) = NUMBERS;
    let file = File::options().read(true).write(true).create(true).mode(0o600).custom_flags(nofollow).open(run.join("typing.lock"))?;
    let range = Range { start: pid.into(), length: 1, pid: 0, kind: write, whence: 0 };
    // SAFETY: an open descriptor, and a `struct flock` of this system that lives through the call.
    if unsafe { fcntl(file.as_raw_fd(), set, &range as *const Range) } == 0 { return Ok(Some(Lock(file))) }
    let error = io::Error::last_os_error();
    // EAGAIN or EACCES, as POSIX lets either say it.
    if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::PermissionDenied) { Ok(None) } else { Err(error) }
}

#[cfg(test)]
#[test]
fn one_has_an_agents_lock_and_its_end_lets_the_next_in() {
    let run = std::env::temp_dir().join(format!("dispatch-typing-{}", std::process::id()));
    std::fs::create_dir_all(&run).unwrap();
    let first = take(&run, 41).unwrap().expect("free");
    assert!(take(&run, 41).unwrap().is_none(), "another has it");
    assert!(take(&run, 42).unwrap().is_some(), "another agent's is free");
    assert!(take(&run, 41).unwrap().is_none(), "a refused try takes nothing from its holder");
    drop(first);
    assert!(take(&run, 41).unwrap().is_some(), "free again");
    std::fs::remove_dir_all(&run).unwrap();
}
