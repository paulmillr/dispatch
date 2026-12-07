use super::*;
use std::os::fd::AsRawFd;

/// A pty's program reads a password when its terminal is in canonical mode with echo off (as `read -s`, getpass,
/// sudo set it): seen from the pty's controlling side and from its program's side opened by path (a tmux pane's
/// `#{pane_tty}`); a terminal in raw mode (a full-screen program) reads none.
#[test]
fn password_input_is_canonical_mode_without_echo() {
    let (master, path) = pty().unwrap();
    let side = tty(&path).unwrap();
    // stty works on its standard input on both systems (GNU spells the device option -F, BSD -f).
    let stty = |arg: &str| assert!(Command::new("stty").arg(arg).stdin(std::fs::File::open(&path).unwrap()).status().unwrap().success());
    let look = || (password(master.as_raw_fd()), password(side.as_raw_fd()));
    let mut seen = vec![look()];
    stty("-echo");
    seen.push(look());
    stty("echo");
    seen.push(look());
    let raw = Raw::enter(side.as_raw_fd()).unwrap();
    seen.push(look());
    drop(raw);
    seen.push(look());
    let (no, yes) = ((Some(false), Some(false)), (Some(true), Some(true)));
    assert_eq!(seen, vec![no, yes, no, no, no]);
}

/// Input EOF reaches a peer that still reads, and is done for a peer already gone or never there (the socket is not
/// connected: ENOTCONN, which Linux gives a listening socket and Darwin also a gone peer): one result on both systems.
#[test]
fn eof_ends_a_peers_input_and_is_done_when_the_peer_is_gone() {
    use std::{io::Read, os::fd::AsFd, os::unix::net::UnixStream};
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    let mut read = Vec::new();
    let open = (eof(ours.as_fd()).map_err(|e| e.kind()), theirs.read_to_end(&mut read).map_err(|e| e.kind()));
    let (ours, theirs) = UnixStream::pair().unwrap();
    drop(theirs);
    let gone = eof(ours.as_fd()).map_err(|e| e.kind());
    let never = eof(std::net::TcpListener::bind("127.0.0.1:0").unwrap().as_fd()).map_err(|e| e.kind());
    assert_eq!((open, gone, never), ((Ok(()), Ok(0)), Ok(()), Ok(())));
}

/// `unread` counts what the controlling side wrote and the program's side has not read (a complete line in canonical
/// mode), and nothing once it read it; asked through the program's side opened by path, as the helper asks
/// (upstream 2dc162c9 helper/core/src/system/pty.test.rs::unread_counts_bytes_the_slave_has_not_read).
#[test]
fn unread_counts_bytes_the_slave_has_not_read() {
    use std::io::{Read, Write};
    let (master, path) = pty().unwrap();
    let slave = terminal(&path).unwrap();
    let unread = || self::unread(tty(&path).unwrap().as_raw_fd()).unwrap();
    assert_eq!(unread(), 0);
    std::fs::File::from(master.try_clone().unwrap()).write_all(b"hello\n").unwrap();
    assert_eq!(unread(), 6);
    let mut bytes = [0; 16];
    assert_eq!((&slave).read(&mut bytes).unwrap(), 6);
    assert_eq!(unread(), 0);
}

/// A terminal program must receive Ctrl-C and Ctrl-backslash even when the helper was launched as a background
/// job whose parent ignored them. Only the forked child is changed: parallel tests retain their dispositions.
#[test]
fn controlled_children_receive_interrupts_ignored_by_the_parent() {
    use std::os::unix::process::ExitStatusExt;
    for number in [SIGHUP, SIGINT, 3, SIGPIPE, 14, SIGTERM] {
        let (_master, path) = pty().unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", &format!("ulimit -c 0; kill -{number} $$; exit 99")]);
        command.stdin(terminal(&path).unwrap()).stdout(terminal(&path).unwrap()).stderr(terminal(&path).unwrap());
        // SAFETY: only async-signal-safe calls in the forked child, before controlled's session/tty setup.
        unsafe {
            command.pre_exec(|| {
                for number in [SIGHUP, SIGINT, 3, SIGPIPE, 14, SIGTERM] { signal(number, 1); }
                Ok(())
            });
        }
        controlled(&mut command);
        assert_eq!(command.status().unwrap().signal(), Some(number), "terminal child ignored signal {number}");
    }
}
