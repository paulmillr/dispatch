//! The server: takes `new [-s] [-v] [-i IP] [-p PORT[:PORT2]] [-c COLORS] [-l NAME=VALUE] [-- command...]` as
//! mosh-server does (mosh-server(1)), prints `MOSH CONNECT <port> <key>`, detaches and serves one client: a pty running
//! the command (the login shell without one). It exits when the program and the session end, on a stop request, or
//! when no client came within 60 s.

use dispatch_protocol_interop::{screen::Screen, sys};
use ssp::mosh::{BUDGET, Connect, Item, Key, Keys, Server};
use ssp::sync::Status;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Instant;

/// The detached server's settings travel in its environment (never to the program it runs).
const SERVE: &str = "SSP_SERVER";
/// A server no client contacted exits after this long, ms (mosh-server(1)).
const LONELY: u64 = 60_000;
/// Ports tried without -p (mosh(1): "between 60000 and 61000").
const PORTS: (u16, u16) = (60001, 60999);

/// The detached copy serves; the first one starts.
pub fn main(args: &[String]) -> std::io::Result<()> {
    match std::env::var(SERVE) {
        Ok(settings) => serve(&settings),
        Err(_) => start(args),
    }
}

/// Parses the arguments, binds, prints the connect line and leaves the session to a detached copy of itself whose
/// standard input is the socket.
fn start(args: &[String]) -> std::io::Result<()> {
    let fail = |what: &str| std::io::Error::other(format!("{what}; usage: new [-s] [-v] [-i IP] [-p PORT[:PORT2]] [-c COLORS] [-l NAME=VALUE] [-- command...]"));
    let (mut ip, mut ports, mut colors, mut locale, mut command) = ("0.0.0.0".to_string(), PORTS, 256, Vec::new(), Vec::new());
    let mut words = args.iter().skip(usize::from(args.first().is_some_and(|a| a == "new")));
    while let Some(word) = words.next() {
        let mut value = || words.next().cloned().ok_or_else(|| fail(&format!("{word} needs a value")));
        match word.as_str() {
            "-s" => ip = std::env::var("SSH_CONNECTION").ok().and_then(|c| c.split(' ').nth(2).map(String::from)).ok_or_else(|| fail("-s without SSH_CONNECTION"))?,
            "-i" => ip = value()?,
            "-p" => {
                let v = value()?;
                let (a, b) = v.split_once(':').unwrap_or((&v, &v));
                ports = (a.parse().map_err(|_| fail("bad port"))?, b.parse().map_err(|_| fail("bad port"))?);
            }
            "-c" => colors = value()?.parse().map_err(|_| fail("bad colors"))?,
            "-l" => locale.push(value()?),
            "-v" => {}
            "--" => command = words.by_ref().cloned().collect(),
            other => return Err(fail(&format!("unknown argument {other}"))),
        }
    }
    let socket = (ports.0..=ports.1).find_map(|port| UdpSocket::bind((ip.as_str(), port)).ok()).ok_or_else(|| fail("no free port"))?;
    let mut key = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut key)?;
    let key = Key(key);
    // The program starts at the size of the terminal this runs in (ssh's pty), as a stock server's does.
    let (cols, rows) = sys::size(0).unwrap_or((80, 24));
    print!("\r\n{}", Connect { port: socket.local_addr()?.port(), key });
    std::io::stdout().flush()?;
    let settings = [key.to_string(), cols.to_string(), rows.to_string(), colors.to_string(), locale.join("\u{1f}"), command.join("\u{1f}")].join("\u{1e}");
    let child = sys::detached(Command::new(std::env::current_exe()?).arg("new").env(SERVE, settings).stdin(Stdio::from(OwnedFd::from(socket))).stdout(Stdio::null()).stderr(Stdio::null())).spawn()?;
    eprintln!("[ssp detached, pid = {}]", child.id());
    Ok(())
}

fn serve(settings: &str) -> std::io::Result<()> {
    let s: Vec<&str> = settings.split('\u{1e}').collect();
    let key = Key::parse(s[0]).ok_or_else(|| std::io::Error::other("bad key"))?;
    let (cols, rows): (u16, u16) = (s[1].parse().unwrap(), s[2].parse().unwrap());
    let list = |v: &str| v.split('\u{1f}').filter(|w| !w.is_empty()).map(String::from).collect::<Vec<String>>();
    let (locale, command) = (list(s[4]), list(s[5]));
    // SAFETY: the parent handed the bound socket over as standard input.
    let socket = unsafe { UdpSocket::from(OwnedFd::from_raw_fd(0)) };
    let (master, slave) = sys::pty()?;
    let slave = sys::terminal(&slave)?;
    sys::resize(slave.as_raw_fd(), cols, rows)?;
    let shell = std::env::var("SHELL").unwrap_or("/bin/sh".into());
    let mut program = match command.split_first() {
        Some((first, rest)) => {
            let mut c = Command::new(first);
            c.args(rest);
            c
        }
        None => {
            let mut c = Command::new(&shell);
            c.arg0(format!("-{}", shell.rsplit('/').next().unwrap_or("sh")));
            c
        }
    };
    // sys::terminal opens without acquiring the controlling terminal; controlled assigns it to the child.
    program.env_remove(SERVE).env("TERM", if s[3] == "256" { "xterm-256color" } else { "xterm" })
        .stdin(slave.try_clone()?).stdout(slave.try_clone()?).stderr(slave);
    // The client's locale, only when this side has no UTF-8 one (mosh(1)).
    let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|v| std::env::var(v).is_ok_and(|l| l.to_uppercase().contains("UTF-8") || l.to_uppercase().contains("UTF8")));
    if !utf8 {
        program.envs(locale.iter().filter_map(|l| l.split_once('=')));
    }
    // The program starts with the first client state (spec 2.7); until then its side of the pty stays open here.
    let (mut program, mut child) = (Some(program), None);
    let mut master = File::from(master);
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u64;
    let seed = start.elapsed().as_nanos() as u64 ^ u64::from(std::process::id());
    // A stock server (1.4.0) releases its program with a line feed whose echo leaves the cursor on the second row (a
    // cursor report from the program's first instant says so): the same here, so screens and programs see no
    // difference.
    let mut first = Screen::server(cols, rows);
    first.term_mut().feed(b"\r\n");
    let mut server: Server<Screen, SocketAddr> = Server::new(&key, first, now(), seed).map_err(|_| std::io::Error::other("no AES instructions"))?;
    // Stop requests (spec 6.11): SIGTERM, SIGINT, SIGUSR1 (unless the client spoke within MOSH_SERVER_SIGNAL_TMOUT),
    // and no client state within MOSH_SERVER_NETWORK_TMOUT, which asks again at every wake-up (mosh-server(1)).
    let notes = sys::catch(&[sys::SIGTERM, sys::SIGINT, sys::SIGUSR1])?;
    let limit = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok()).filter(|&s| s > 0).map(|s| s * 1000);
    let (idle, patience) = (limit("MOSH_SERVER_NETWORK_TMOUT"), limit("MOSH_SERVER_SIGNAL_TMOUT"));
    // The program's cursor key mode, for the key translator (read after each piece of output, where the terminal is at
    // hand). The pty alone tells that the program's side ended (spec 6.13): a read that ends or fails; or `failed`, a
    // write of input or a size change that failed, after which the output still buffered is read first.
    let (mut keys, mut buf, mut failed, mut cursor) = (Keys::default(), vec![0u8; 65536], false, false);
    loop {
        let t = now();
        // Since the client's newest state (or the start).
        let silent = t.saturating_sub(server.contact().unwrap_or(0));
        if idle.is_some_and(|i| silent >= i) {
            server.stop(t);
        }
        let mut out = Vec::new();
        // Refused (the key's block budget used up, spec 3.3): a fatal error, the server ends at once.
        server.send(t, &mut out).map_err(|e| std::io::Error::other(format!("{e:?}")))?;
        if let Some(peer) = server.peer() {
            for datagram in &out {
                let _ = socket.send_to(datagram, peer);
            }
        }
        if matches!(server.status(t), Status::Closed { .. }) || server.peer().is_none() && t > LONELY {
            break;
        }
        // Once shutdown started the screen is frozen: no more output is read, no input taken.
        let open = server.status(t) == Status::Open;
        let fds = [socket.as_raw_fd(), if open { master.as_raw_fd() } else { -1 }, notes.as_raw_fd()];
        let lonely = server.peer().is_none().then_some(LONELY);
        let wake = [lonely, server.deadline(t), idle.map(|i| t - silent + i).filter(|&w| w > t)].into_iter().flatten().min();
        let ready = sys::wait(&fds, if open && failed { Some(0) } else { wake.map(|w| w.saturating_sub(t)) });
        if ready[0] {
            let (n, from) = socket.recv_from(&mut buf)?;
            let mut items = Vec::new();
            let known = server.peer().is_some();
            if server.receive(now(), from, false, &buf[..n], &mut items).is_ok() && !known && server.peer().is_some() {
                server.budget(if from.is_ipv4() { BUDGET.ipv4 } else { BUDGET.ipv6 });
            }
            for item in items.into_iter().filter(|_| open) {
                match item {
                    Item::Bytes(typed) => {
                        let mut translated = Vec::new();
                        keys.translate(&typed, cursor, &mut translated);
                        failed |= master.write_all(&translated).is_err();
                    }
                    Item::Resize(cols, rows) => {
                        failed |= sys::resize(master.as_raw_fd(), cols, rows).is_err();
                        let replies = server.screen(now()).term_mut().resize(cols, rows);
                        failed |= master.write_all(&replies).is_err();
                    }
                    Item::Echo(_) => {}
                }
            }
            // The first client state (and its size) starts the program; our copies of its side of the pty go with it.
            if let Some(mut held) = program.take_if(|_| server.contact().is_some()) {
                child = Some(sys::controlled(&mut held).spawn()?);
            }
        }
        if ready[1] {
            match master.read(&mut buf) {
                Ok(n) if n > 0 => {
                    let mut screen = server.screen(now());
                    let term = screen.term_mut();
                    let replies = term.feed(&buf[..n]);
                    cursor = term.frame().display.modes.cursor_keys;
                    failed |= master.write_all(&replies).is_err();
                }
                // Every process holding the program's side of the pty closed it, or the pty failed.
                _ => server.shutdown(now()),
            }
        } else if open && failed {
            // The pty failed and nothing more is buffered on it.
            server.shutdown(now());
        }
        if ready[2] {
            for signal in sys::caught(&notes) {
                match signal {
                    sys::SIGUSR1 if patience.is_some_and(|p| now().saturating_sub(server.contact().unwrap_or(0)) < p) => {}
                    _ => server.stop(now()),
                }
            }
        }
    }
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(())
}
