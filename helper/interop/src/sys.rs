//! The system calls the live drivers need and std lacks: waiting on several descriptors, a terminal's size and raw
//! mode, pseudo-terminals, signals as events. Linux (glibc) and macOS: `abi` holds the numbers that differ.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[repr(C)]
#[derive(Default)]
struct Winsize {
    rows: u16,
    cols: u16,
    x: u16,
    y: u16,
}

/// The C `struct termios`, only handed to libc (`abi::Words`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Termios(abi::Words);

/// The numbers that differ between the two systems (from their headers; the `libc` crate lists the same).
#[cfg(target_os = "linux")]
mod abi {
    /// glibc's termios: 60 bytes on x86-64 and aarch64; c_lflag is the fourth word.
    pub type Words = [u32; 15];
    pub const LFLAG: usize = 3;
    pub const ICANON: u32 = 0o2;
    pub const ECHO: u32 = 0o10;
    pub type Nfds = u64;
    pub const TIOCGWINSZ: u64 = 0x5413;
    pub const TIOCSWINSZ: u64 = 0x5414;
    pub const TIOCSCTTY: u64 = 0x540E;
    pub const FIONREAD: u64 = 0x541B;
    pub const O_NOCTTY: i32 = 0o400;
    pub const O_NONBLOCK: i32 = 0o4000;
    pub const O_CLOEXEC: i32 = 0o2000000;
    pub const F_GETFD: i32 = 1;
    pub const F_SETFD: i32 = 2;
    pub const FD_CLOEXEC: i32 = 1;
    pub const SIGUSR1: i32 = 10;
    pub const SIGCHLD: i32 = 17;
    pub const SIGTSTP: i32 = 20;
    /// glibc's sigset_t: 1024 bits.
    pub type Mask = [u64; 16];
    pub const SIG_BLOCK: i32 = 0;
    pub const SIG_SETMASK: i32 = 2;
}

#[cfg(target_vendor = "apple")]
mod abi {
    /// Darwin's termios: four unsigned longs of flags, 20 control characters, two unsigned long speeds (72 bytes);
    /// c_lflag is the fourth word.
    pub type Words = [u64; 9];
    pub const LFLAG: usize = 3;
    pub const ICANON: u64 = 0x100;
    pub const ECHO: u64 = 0x8;
    pub type Nfds = u32;
    pub const TIOCGWINSZ: u64 = 0x40087468;
    pub const TIOCSWINSZ: u64 = 0x80087467;
    pub const TIOCSCTTY: u64 = 0x20007461;
    pub const FIONREAD: u64 = 0x4004667F;
    pub const O_NOCTTY: i32 = 0x20000;
    pub const O_NONBLOCK: i32 = 0x4;
    pub const O_CLOEXEC: i32 = 0x1000000;
    pub const SIGUSR1: i32 = 30;
    pub const SIGCHLD: i32 = 20;
    pub const SIGTSTP: i32 = 18;
    pub const F_SETFL: i32 = 4;
    pub const F_GETFD: i32 = 1;
    pub const F_SETFD: i32 = 2;
    pub const FD_CLOEXEC: i32 = 1;
    /// Darwin's sigset_t: 32 bits.
    pub type Mask = [u32; 1];
    pub const SIG_BLOCK: i32 = 1;
    pub const SIG_SETMASK: i32 = 3;
}

use abi::{FIONREAD, O_CLOEXEC, O_NOCTTY, O_NONBLOCK, TIOCGWINSZ, TIOCSCTTY, TIOCSWINSZ};
pub use abi::SIGUSR1;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: abi::Nfds, timeout: i32) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn tcgetattr(fd: i32, termios: *mut Termios) -> i32;
    fn tcsetattr(fd: i32, when: i32, termios: *const Termios) -> i32;
    fn cfmakeraw(termios: *mut Termios);
    fn posix_openpt(flags: i32) -> i32;
    fn grantpt(fd: i32) -> i32;
    fn unlockpt(fd: i32) -> i32;
    fn ptsname_r(fd: i32, name: *mut u8, len: usize) -> i32;
    fn setsid() -> i32;
    fn getpid() -> i32;
    fn getpgrp() -> i32;
    fn tcgetpgrp(fd: i32) -> i32;
    fn tcsetpgrp(fd: i32, group: i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn sigemptyset(set: *mut abi::Mask) -> i32;
    fn sigaddset(set: *mut abi::Mask, number: i32) -> i32;
    fn pthread_sigmask(how: i32, set: *const abi::Mask, old: *mut abi::Mask) -> i32;
    fn signal(number: i32, handler: usize) -> usize;
    #[cfg(target_os = "linux")]
    fn pipe2(fds: *mut i32, flags: i32) -> i32;
    #[cfg(target_vendor = "apple")]
    fn pipe(fds: *mut i32) -> i32;
    fn fcntl(fd: i32, command: i32, ...) -> i32;
    fn read(fd: i32, buf: *mut std::ffi::c_void, len: usize) -> isize;
    fn write(fd: i32, buf: *const std::ffi::c_void, len: usize) -> isize;
    fn shutdown(fd: i32, how: i32) -> i32;
    #[cfg_attr(target_os = "linux", link_name = "__errno_location")]
    #[cfg_attr(target_vendor = "apple", link_name = "__error")]
    fn errno() -> *mut i32;
}

const POLLIN: i16 = 1;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 16;
const O_RDWR_NOCTTY: i32 = 0o2 | O_NOCTTY;
pub const SIGHUP: i32 = 1;
pub const SIGINT: i32 = 2;
pub const SIGPIPE: i32 = 13;
pub const SIGTERM: i32 = 15;
#[cfg(target_os = "linux")]
pub const SIGCONT: i32 = 18;
#[cfg(target_os = "macos")]
pub const SIGCONT: i32 = 19;
const SIGTTOU: i32 = 22;
pub const SIGWINCH: i32 = 28;

fn check(result: i32) -> io::Result<i32> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

/// Which of `fds` can be read (or hung up) within `timeout` ms (None: no limit). A signal ends the wait early: all false.
pub fn wait(fds: &[RawFd], timeout: Option<u64>) -> Vec<bool> {
    let mut polled: Vec<PollFd> = fds.iter().map(|&fd| PollFd { fd, events: POLLIN, revents: 0 }).collect();
    let timeout = timeout.map_or(-1, |t| t.min(i32::MAX as u64) as i32);
    // SAFETY: `polled` is a valid array of `count` pollfd structures for the call's duration.
    let ready = unsafe { poll(polled.as_mut_ptr(), polled.len() as abi::Nfds, timeout) };
    polled.iter().map(|p| ready > 0 && p.revents & (POLLIN | POLLERR | POLLHUP) != 0).collect()
}

/// Ends a socket's output (SHUT_WR, 1 on both systems): its peer reads EOF. A socket with no peer (gone or never
/// there) has its EOF: done on both systems (Darwin refuses a gone peer's half-close with ENOTCONN where Linux
/// accepts it). Every half-close goes here, whatever owns the descriptor.
pub fn eof(socket: std::os::fd::BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: the borrowed descriptor stays open for the call.
    if unsafe { shutdown(socket.as_raw_fd(), 1) } == 0 { return Ok(()) }
    match io::Error::last_os_error() {
        error if error.kind() == io::ErrorKind::NotConnected => Ok(()),
        error => Err(error),
    }
}

/// A terminal's size (columns, rows).
pub fn size(fd: RawFd) -> Option<(u16, u16)> {
    let mut size = Winsize::default();
    // SAFETY: TIOCGWINSZ writes one winsize structure.
    let ok = unsafe { ioctl(fd, TIOCGWINSZ, &mut size as *mut Winsize) } == 0;
    (ok && size.cols > 0 && size.rows > 0).then_some((size.cols, size.rows))
}

/// Sets a pseudo-terminal's size: its program gets SIGWINCH.
pub fn resize(fd: RawFd, cols: u16, rows: u16) -> io::Result<()> {
    let size = Winsize { rows, cols, ..Winsize::default() };
    // SAFETY: TIOCSWINSZ reads one winsize structure.
    check(unsafe { ioctl(fd, TIOCSWINSZ, &size as *const Winsize) }).map(drop)
}

/// Bytes written to a terminal's controlling side that its program has not read yet: the program side's input queue
/// (FIONREAD on that side; in canonical mode only complete lines count, as for a read). Linux hands what the controlling
/// side wrote to the program side's queue from a work queue, so FIONREAD alone can still say 0 for it; a poll of the
/// program side first waits for that hand-off.
pub fn unread(fd: RawFd) -> io::Result<usize> {
    wait(&[fd], Some(0));
    let mut count: i32 = 0;
    // SAFETY: FIONREAD writes one int.
    check(unsafe { ioctl(fd, FIONREAD, &mut count as *mut i32) })?;
    Ok(count.max(0) as usize)
}

/// A terminal in raw mode until dropped (its settings restored).
pub struct Raw(RawFd, Option<Termios>);

impl Raw {
    pub fn enter(fd: RawFd) -> io::Result<Raw> {
        let mut raw=Raw(fd,None);
        raw.update()?;
        Ok(raw)
    }

    /// Saved modes belong to a foreground ownership interval, not to the lifetime of an fd.
    pub fn update(&mut self)->io::Result<()> {
        if !Foreground::owns(self.0){self.1=None;return Ok(())}
        if self.1.is_some(){return Ok(())}
        let mut saved = Termios::default();
        // SAFETY: tcgetattr fills a termios structure; cfmakeraw and tcsetattr take one.
        unsafe {
            check(tcgetattr(self.0, &mut saved))?;
            let mut raw = saved;
            cfmakeraw(&mut raw);
            check(tcsetattr(self.0, 0, &raw))?;
        }
        self.1=Some(saved);
        Ok(())
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let Some(saved)=&self.1 else{return};
        if !Foreground::owns(self.0) { return; }
        // SAFETY: restores the settings read in `enter`.
        unsafe { tcsetattr(self.0, 0, saved) };
    }
}

/// Whether the program on a terminal reads a password: canonical mode with echo off (`read -s`, getpass, sudo); None
/// when its settings cannot be read.
pub fn password(fd: RawFd) -> Option<bool> {
    let (lflag, icanon, echo) = (abi::LFLAG, abi::ICANON, abi::ECHO);
    let mut termios = Termios::default();
    // SAFETY: tcgetattr fills a termios structure.
    (unsafe { tcgetattr(fd, &mut termios) } == 0).then(|| termios.0[lflag] & icanon != 0 && termios.0[lflag] & echo == 0)
}

/// A terminal's program side by path (a tmux pane's `#{pane_tty}`), opened to read its settings: never as a
/// controlling terminal, never blocking.
pub fn tty(path: &str) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).custom_flags(O_NOCTTY | O_NONBLOCK | O_CLOEXEC).open(path)
}

/// A pseudo-terminal's program side by path, to hand to a program as its standard streams: blocking, and never this
/// process's controlling terminal (`controlled` makes it the program's).
pub fn terminal(path: &str) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).write(true).custom_flags(O_NOCTTY | O_CLOEXEC).open(path)
}

/// A new pseudo-terminal: its controlling side and the path of the program's side.
pub fn pty() -> io::Result<(OwnedFd, String)> {
    // SAFETY: plain calls on the descriptor posix_openpt returned; ptsname_r writes at most `len` bytes.
    unsafe {
        let master = check(posix_openpt(O_RDWR_NOCTTY))?;
        let owned = OwnedFd::from_raw_fd(master);
        let flags = check(fcntl(master, abi::F_GETFD))?;
        check(fcntl(master, abi::F_SETFD, flags | abi::FD_CLOEXEC))?;
        check(grantpt(master))?;
        check(unlockpt(master))?;
        let mut name = [0u8; 128];
        if ptsname_r(master, name.as_mut_ptr(), name.len()) != 0 {
            return Err(io::Error::last_os_error());
        }
        let len = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        Ok((owned, String::from_utf8_lossy(&name[..len]).into_owned()))
    }
}

/// `command` to run in its own session with its standard streams (already set to the pty's program side) as the
/// controlling terminal.
pub fn controlled(command: &mut Command) -> &mut Command {
    // SAFETY: setsid and ioctl are async-signal-safe; nothing else runs between fork and exec.
    unsafe {
        command.pre_exec(|| {
            check(setsid())?;
            check(ioctl(0, TIOCSCTTY, 0))?;
            // Ignored signals survive exec (e.g. a background launcher ignores INT/QUIT and nohup HUP).
            // A new terminal job owns these dispositions, not the helper's launcher. SIG_DFL is zero.
            for number in [SIGHUP, SIGINT, 3, SIGPIPE, 14, SIGTERM, abi::SIGCHLD, abi::SIGTSTP, 21, SIGTTOU] {
                if signal(number, 0) == usize::MAX { return Err(io::Error::last_os_error()); }
            }
            Ok(())
        })
    }
}

/// Hangs up the terminal a `controlled` child runs on, as a terminal's close does: SIGHUP to the terminal's foreground
/// group and to the child (its session leader), so each may do its exit work. Only a live master and an unreaped child
/// (whose pid cannot be reused) may be passed.
pub fn hangup(master: RawFd, child: u32) {
    // SAFETY: plain calls without memory; the kernel resolves the group on the still-open master.
    unsafe {
        let group = tcgetpgrp(master);
        if group > 1 { kill(-group, SIGHUP); }
        if child > 1 && child as i32 != group { kill(child as i32, SIGHUP); }
    }
}

/// `command` detached: its own session, no controlling terminal.
pub fn detached(command: &mut Command) -> &mut Command {
    // SAFETY: setsid is async-signal-safe.
    unsafe { command.pre_exec(|| check(setsid()).map(drop)) }
}

/// The terminal on a descriptor lent to a job, the way a shell runs one in the foreground: `lend` gives a command a
/// process group of its own, made the terminal's foreground group before the program runs (a program of a background
/// group that reads the terminal or sets its mode is stopped); dropped, once the job ended, the terminal is the lender's
/// group's again. None, the command as it was, when the lender's group does not hold the terminal.
pub struct Foreground(RawFd, i32);

impl Foreground {
    pub fn owns(fd: RawFd) -> bool {
        // The shell may reclaim this terminal after stopping its renderer.
        unsafe { tcgetpgrp(fd) == getpgrp() }
    }
    pub fn lend(command: &mut Command, fd: RawFd) -> Option<Foreground> {
        // SAFETY: plain calls without memory; `give` (pre_exec) only makes async-signal-safe calls on stack storage.
        unsafe {
            let group = getpgrp();
            if tcgetpgrp(fd) != group { return None; }
            command.process_group(0).pre_exec(move || give(fd, getpid()));
            Some(Foreground(fd, group))
        }
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        let _ = give(self.0, self.1);
    }
}

/// The terminal on `fd` to process group `group`, SIGTTOU blocked meanwhile: a background group's member asking is
/// stopped otherwise (POSIX tcsetpgrp).
fn give(fd: RawFd, group: i32) -> io::Result<()> {
    let (mut mask, mut old) = (abi::Mask::default(), abi::Mask::default());
    // SAFETY: both masks are sigset_t-sized (`abi::Mask`); the calling thread's mask is put back as it was.
    unsafe {
        sigemptyset(&mut mask);
        sigaddset(&mut mask, SIGTTOU);
        let blocked = pthread_sigmask(abi::SIG_BLOCK, &mask, &mut old);
        if blocked != 0 { return Err(io::Error::from_raw_os_error(blocked)); }
        let given = check(tcsetpgrp(fd, group));
        pthread_sigmask(abi::SIG_SETMASK, &old, std::ptr::null_mut());
        given.map(drop)
    }
}

/// Write end of the pipe signals are noted in.
static NOTE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn noted(number: i32) {
    // SAFETY: write is async-signal-safe; errno is put back for the code the signal interrupted. The pipe does not
    // block: when full, its reader is woken already.
    unsafe {
        let saved = *errno();
        write(NOTE.load(Ordering::Relaxed), [number as u8].as_ptr().cast(), 1);
        *errno() = saved;
    }
}

/// Signals as events: from now on each arrival of one of `numbers` is noted in order and makes the returned descriptor
/// readable (for `wait`; `caught` takes the notes). Once per process; a program started later gets the default
/// handlers back (exec resets caught signals) and not the pipe (close-on-exec).
pub fn catch(numbers: &[i32]) -> io::Result<OwnedFd> {
    let mut fds = [0i32; 2];
    // SAFETY: pipe2/pipe fill two descriptors; fcntl sets their flags; the handler only writes to the pipe.
    unsafe {
        #[cfg(target_os = "linux")]
        check(pipe2(fds.as_mut_ptr(), O_NONBLOCK | O_CLOEXEC))?;
        // Darwin has no pipe2: the flags are set right after (nothing else runs in between that could exec).
        #[cfg(target_vendor = "apple")]
        {
            check(pipe(fds.as_mut_ptr()))?;
            for fd in fds {
                check(fcntl(fd, abi::F_SETFL, O_NONBLOCK))?;
                check(fcntl(fd, abi::F_SETFD, abi::FD_CLOEXEC))?;
            }
        }
        NOTE.store(fds[1], Ordering::Relaxed);
        for &number in numbers {
            signal(number, noted as *const () as usize);
        }
        Ok(OwnedFd::from_raw_fd(fds[0]))
    }
}

/// The signals noted since the last call, in order of arrival.
pub fn caught(notes: &OwnedFd) -> Vec<i32> {
    let (mut out, mut buf) = (Vec::new(), [0u8; 64]);
    loop {
        // SAFETY: reads at most `buf.len()` bytes into `buf`.
        let n = unsafe { read(notes.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            return out;
        }
        out.extend(buf[..n as usize].iter().map(|&b| i32::from(b)));
    }
}

#[cfg(test)]
#[path = "sys.test.rs"]
mod tests;
