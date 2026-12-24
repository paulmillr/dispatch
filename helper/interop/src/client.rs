//! The client: the session key in MOSH_KEY, the server's address and port as the last two arguments (as mosh-client
//! takes them); `-c` prints how many colors $TERM has, as mosh-client(1) does (the mosh wrapper asks first). It shows
//! the server's screen on its terminal, with local echo (helper/predict) and mosh-client's status bar, and sends what
//! is typed and every resize; Ctrl-^ then `.` quits. It ends as mosh-client does (helper/protocol/ssp/spec.md 6.13): exit 0
//! once the end of the session was acknowledged either way; else mosh-client's warning, or its connection failure
//! message when no server state came within 15 s, and exit 1; fatal errors end it at once.

macro_rules! record {
    ($capture:expr, $method:ident($($arg:expr),* $(,)?)) => {{
        #[cfg(feature = "capture")]
        if let Some(capture) = &$capture { capture.$method($($arg),*)?; }
    }};
}

use crate::{record, resolve::{self, Worker}, screen::Screen, sys};
use predict::Predict;
use ssp::mosh::{BUDGET, Client, Key};
use ssp::sync::Status;
use std::io::{Read, Write};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::os::fd::AsRawFd;
use std::process::ExitCode;
use std::time::Instant;
use term::{Config, Profile, Snapshot, Target, render};

/// mosh-client's status bar (spec 10.1) shows after this long without a server state, once the newest server state
/// is older than this, once the newest client state the server acknowledged was sent longer ago than this (ms).
const BAR: (u64, u64, u64) = (250, 6500, 10_000);
/// Without a server state by then (ms) the client gives up.
const GIVE_UP: u64 = 15_000;

/// The escape character, Ctrl-^ (mosh(1)).
const ESCAPE: u8 = 0x1e;
/// Older source ports keep receiving this long after a port hop, at most this many (helper/protocol/ssp README, Limits).
const KEEP: (u64, usize) = (60_000, 10);
/// Outage recovery: wait as long as the source-port hop, then retry DNS from one second up to one minute. At most
/// four additional addresses receive copies of the ordinary datagrams; a healthy link does no lookup.
const ROAM: ssp::roam::Config = ssp::roam::Config { silence: ssp::mosh::HOP, retry: (1000, 60_000), probes: 4 };

pub fn main(args: &[String]) -> std::io::Result<ExitCode> {
    if args == ["-c"] {
        return colors().map(|()| ExitCode::SUCCESS);
    }
    let (Some(key), [.., host, port]) = (std::env::var("MOSH_KEY").ok().and_then(|k| Key::parse(&k)), args) else {
        return Err(std::io::Error::other("usage: MOSH_KEY=KEY ssp [...] HOST PORT"));
    };
    let peer = (host.as_str(), port.parse().unwrap_or(0)).to_socket_addrs()?.next().ok_or_else(|| std::io::Error::other("no address"))?;
    let original = std::env::var("DISPATCH_PROTOCOL_HOST").ok();
    run(&key, resolve::name(host, original.as_deref()), peer)
}

fn bind(peer: SocketAddr) -> std::io::Result<UdpSocket> {
    UdpSocket::bind(if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })
}

fn run(key: &Key, name: Option<String>, peer: SocketAddr) -> std::io::Result<ExitCode> {
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u64;
    // Its own window size unreadable is a fatal error (spec 6.13).
    let size = || sys::size(0).ok_or_else(|| std::io::Error::other("cannot read the window size"));
    let (cols, rows) = size()?;
    let seed = start.elapsed().as_nanos() as u64 ^ u64::from(std::process::id());
    let mut record = std::env::var_os("DISPATCH_PROTOCOL_CAPTURE").map(|path| {
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path)?;
        std::fs::OpenOptions::new().write(true).create_new(true).open(path.join(format!("{}.ssp.jsonl", std::process::id())))
    }).transpose()?;
    let mut resolver = name.as_ref().map(|name| {
        let (name, port) = (name.clone(), peer.port());
        Worker::new(move || (name.as_str(), port).to_socket_addrs().map(|a| a.collect::<Vec<_>>()).unwrap_or_default())
    }).transpose()?;
    #[cfg(feature = "capture")]
    let capture = captures::mosh::Recorder::from_env(key)?;
    let screen = Screen::client(cols, rows);
    let time = now();
    #[cfg(feature = "capture")]
    let client = match &capture {
        Some(c) => { let c = c.clone(); Client::observed(key, screen, (cols, rows), time, seed, move |e| c.observe(e)) }
        None => Client::new(key, screen, (cols, rows), time, seed),
    };
    #[cfg(not(feature = "capture"))]
    let client = Client::new(key, screen, (cols, rows), time, seed);
    let mut client = client.map_err(|_| std::io::Error::other("no AES instructions"))?.roaming(name, peer, ROAM, now());
    record!(capture, check());
    client.budget(if peer.is_ipv4() { BUDGET.ipv4 } else { BUDGET.ipv6 });
    let raw = sys::Raw::enter(0)?;
    let mut stdout = std::io::stdout().lock();
    // The alternate screen, and cursor keys in application mode: the server turns them back for programs that did not
    // ask for it (as with a stock client). Then the terminal the first full redraw assumes, a new one: no reverse
    // video, the whole screen as scroll region, the default pen, the cursor at home on a blank screen (entering the
    // alternate screen keeps the cursor where earlier output left it; mosh-client starts the same way).
    stdout.write_all(b"\x1b[?1049h\x1b[?1h\x1b[?5l\x1b[r\x1b[0m\x1b[H\x1b[2J")?;
    let config = Config { scrollback: 0, ..Config::default() };
    let (mut sockets, mut shown, mut escape, mut buf) = (vec![(bind(peer)?, now(), peer.is_ipv4())], None::<Snapshot>, false, vec![0u8; 65536]);
    // Typed keys drawn at once, guessed as the server's terminal lays out what its program echoes (a stock server's).
    let mut predict = Predict::new(predict::Config { profile: Profile::MOSH_SERVER, ..predict::Config::default() });
    // Stop requests: SIGTERM, SIGINT, SIGHUP, SIGPIPE (as mosh-client takes them), the quit keys, the end of input.
    // Once the client's own shutdown runs, further ones, typing and resizes are read and dropped (spec 6.11).
    let notes = sys::catch(&[sys::SIGWINCH, sys::SIGTERM, sys::SIGINT, sys::SIGHUP, sys::SIGPIPE])?;
    // `lost`: no server state came in time.
    let (mut eof, mut lost) = (false, false);
    // Input first, then sending: what was typed while the session started goes out in the first datagram.
    let end = 'session: loop {
        let t = now();
        let fds: Vec<i32> = [notes.as_raw_fd(), if eof { -1 } else { 0 }, resolver.as_ref().map_or(-1, AsRawFd::as_raw_fd)]
            .into_iter().chain(sockets.iter().map(|s| s.0.as_raw_fd())).collect();
        let give_up = (client.contact().is_none() && !lost).then_some(GIVE_UP);
        let engine: &Client<Screen> = &client;
        let lookup = client.route.deadline().filter(|_| resolver.as_ref().is_some_and(|r| !r.pending()));
        let wake = [engine.deadline(t), lookup, bar(&client, t, peer.port(), lost).1, give_up, predict.deadline()].into_iter().flatten().min();
        let ready = sys::wait(&fds, wake.map(|w| w.saturating_sub(t)));
        let open = |client: &Client<Screen>| client.status(now()) == Status::Open;
        if ready[0] {
            for signal in sys::caught(&notes) {
                match signal {
                    sys::SIGWINCH if open(&client) => match size() {
                        Ok((cols, rows)) => {
                            let t = now();
                            record!(capture, resize(t, cols, rows));
                            client.resize(t, cols, rows);
                        }
                        Err(e) => break 'session Err(e),
                    },
                    sys::SIGWINCH => {}
                    _ => client.stop(now()),
                }
            }
        }
        let ready = &ready[1..];
        if ready[0] {
            // A terminal that hung up reads as its end.
            let n = std::io::stdin().read(&mut buf).unwrap_or(0);
            eof = n == 0;
            // mosh(1): the escape then `.` quits, then `^` sends the escape itself; any other pair passes as typed.
            let (mut typed, mut quit) = (Vec::new(), eof);
            for &b in &buf[..n] {
                escape = match (escape, b) {
                    (false, ESCAPE) => true,
                    (false, b) => (typed.push(b), false).1,
                    (true, b'.') => {
                        quit = true;
                        break;
                    }
                    (true, b'^') => (typed.push(ESCAPE), false).1,
                    (true, b) => (typed.extend([ESCAPE, b]), false).1,
                };
            }
            if open(&client) && !typed.is_empty() {
                let t = now();
                record!(capture, keys(t, &typed));
                client.keys(t, &typed);
                predict.input(now(), &typed);
            }
            if quit {
                client.stop(now());
            }
        }
        for (socket, _, _) in sockets.iter().zip(&ready[2..]).filter(|s| *s.1).map(|s| s.0) {
            if let Ok((n, from)) = socket.recv_from(&mut buf) {
                let (t, before, peer) = (now(), client.counts(), *client.route.peer());
                record!(capture, packet(t, true, &buf[..n]));
                let _got = client.receive(t, from, false, &buf[..n]);
                record!(capture, received(t, _got));
                #[cfg(feature = "capture")]
                if _got == Ok(true) { record!(capture, screen(t, client.screen(), client.echo())); }
                if let Some(record) = record.as_mut() {
                    let after = client.counts();
                    let authenticated = after.received != before.received;
                    let seq = authenticated.then(|| u64::from_be_bytes(buf[..n].get(..8)
                        .expect("authenticated datagram has its nonce header").try_into().unwrap()) & (u64::MAX >> 1));
                    record::receive(record, record::Received { at: t, from, seq, authenticated, fresh: after.next != before.next,
                        peer: *client.route.peer(), moved: peer != *client.route.peer(), number: client.number() })?;
                }
            }
        }
        let t = now();
        if let Some(resolver) = resolver.as_mut() {
            if let Some((id, addresses)) = resolver.take()? {
                client.route.resolved(t, id, addresses);
            }
            if !resolver.pending() && !matches!(client.status(t), Status::Closed { .. }) {
                if let Some((id, _)) = client.route.resolve(t) { resolver.request(id)?; }
            }
        }
        if client.contact().is_none() && t >= GIVE_UP && open(&client) {
            lost = true;
            client.shutdown(t);
        }
        let mut out = Vec::new();
        let destinations: Vec<_> = client.route.destinations().copied().collect();
        client.budget(if destinations.iter().any(SocketAddr::is_ipv6) { BUDGET.ipv6 } else { BUDGET.ipv4 });
        // Refused (the key's block budget used up, spec 3.3): a fatal error, the client ends at once.
        let sent = client.send(t, &mut out);
        record!(capture, check());
        #[cfg(feature = "capture")]
        for datagram in &out { record!(capture, packet(t, false, datagram)); }
        let hop = match sent {
            Ok(hop) => hop,
            Err(e) => break Err(std::io::Error::other(format!("{e:?}"))),
        };
        for ipv4 in [true, false] {
            if let Some(&address) = destinations.iter().find(|a| a.is_ipv4() == ipv4) {
                if hop || !sockets.iter().any(|s| s.2 == ipv4) {
                    match bind(address) {
                        Ok(socket) => sockets.push((socket, t, ipv4)),
                        Err(e) if ipv4 == client.route.peer().is_ipv4() => break 'session Err(e),
                        // An unavailable probe family cannot end a working session.
                        Err(_) => {}
                    }
                }
            }
        }
        if hop {
            sockets.retain(|s| t.saturating_sub(s.1) < KEEP.0);
            let excess = sockets.len().saturating_sub(KEEP.1);
            sockets.drain(..excess);
        }
        for datagram in &out {
            for address in &destinations {
                if let Some(socket) = sockets.iter().rev().find(|s| s.2 == address.is_ipv4()) {
                    let _ = socket.0.send_to(datagram, address);
                }
            }
        }
        // Keys typed so far went out in this state, unless some wait for room.
        if !client.waiting() {
            predict.sent(client.latest());
        }
        if let Status::Closed { clean } = client.status(t) {
            break Ok(clean);
        }
        predict.update(t, client.screen().snapshot(), client.echo());
        let mut snapshot = match bar(&client, t, peer.port(), lost).0 {
            Some(text) => barred(client.screen(), &text),
            None => client.screen().snapshot().clone(),
        };
        predict.draw(&mut snapshot);
        if shown.as_ref() != Some(&snapshot) {
            // A terminal that hung up takes nothing; the session still ends as it should.
            let _ = stdout.write_all(&render(shown.as_ref(), &snapshot, &Target::MOSH, &config)).and_then(|()| stdout.flush());
            shown = Some(snapshot);
        }
    };
    let exiting: &[u8] = if end.is_ok() { b"[mosh is exiting.]\r\n" } else { b"" };
    let _ = stdout.write_all(&[b"\x1b[?1l\x1b[?1049l", exiting].concat()).and_then(|()| stdout.flush());
    drop(raw);
    record!(capture, finish(now()));
    let (ip, port) = (peer.ip(), peer.port());
    match end? {
        _ if lost => eprint!("\nmosh did not make a successful connection to {ip}:{port}.\nPlease verify that UDP port {port} is not firewalled and can reach the server.\n\n(By default, mosh uses a UDP port between 60000 and 61000. The -p option\nselects a specific UDP port number.)\n"),
        true => return Ok(ExitCode::SUCCESS),
        false => eprint!("\n\nmosh did not shut down cleanly. Please note that the\nmosh-server process may still be running on the server.\n"),
    }
    Ok(ExitCode::FAILURE)
}

/// mosh-client's status bar for this moment (spec 10.1; its texts), and when the bar next changes.
fn bar(client: &Client<Screen>, now: u64, port: u16, lost: bool) -> (Option<String>, Option<u64>) {
    // Whole seconds since `from`, counting.
    let count = |from: u64, text: &dyn Fn(u64) -> String| (Some(text((now - from) / 1000)), Some(now + 1000 - (now - from) % 1000));
    match (client.contact(), client.reply()) {
        (None, _) if lost => count(0, &|s| format!("Timed out waiting for server... ({s} s without contact.)")),
        (None, _) if now > BAR.1 => count(0, &|s| format!("Nothing received from server on UDP port {port}. ({s} s without contact.)")),
        (None, _) if now >= BAR.0 => (Some(format!("Nothing received from server on UDP port {port}.")), Some(BAR.1 + 1)),
        (None, _) => (None, Some(BAR.0)),
        (Some(c), _) if now - c > BAR.1 => count(c, &|s| format!("Last contact {s} seconds ago.")),
        (Some(_), Some(r)) if now - r > BAR.2 => count(r, &|s| format!("Last reply {s} seconds ago.")),
        (Some(c), r) => (None, Some((c + BAR.1 + 1).min(r.map_or(u64::MAX, |r| r + BAR.2 + 1)))),
    }
}

/// The client's screen with a status bar over its top row, as mosh-client draws it: white bold on blue, the rest of
/// the row blue, the cursor hidden when it sits on that row.
fn barred(screen: &Screen, text: &str) -> Snapshot {
    let mut term = screen.term().clone();
    let display = term.frame().display;
    let text: String = format!("mosh: {text} [To quit: Ctrl-^ .]").chars().take(usize::from(display.cols)).collect();
    // A full row leaves the cursor on its last cell, which an erase would clear.
    let rest = if text.len() < usize::from(display.cols) { "\x1b[K" } else { "" };
    let hide = if display.y == 0 { "\x1b[?25l" } else { "" };
    term.feed(format!("\x1b7\x1b[1;1H\x1b[0;1;37;44m{text}\x1b[0;37;44m{rest}\x1b8{hide}").as_bytes());
    term.snapshot()
}

/// The colors $TERM's terminfo entry gives (-1: none), read from the compiled entry (term(5)): a header of six numbers
/// (magic: 0o432 for 16-bit numbers, 0o1036 for 32-bit; then the sizes of names, booleans, numbers, strings), the names,
/// the booleans, padding to an even offset, the numbers: `colors` is the 14th.
fn colors() -> std::io::Result<()> {
    let term = std::env::var("TERM").map_err(|_| std::io::Error::other("TERM environment variable not set."))?;
    let (home, listed) = (std::env::var("HOME").map(|h| format!("{h}/.terminfo")).ok(), std::env::var("TERMINFO_DIRS").unwrap_or_default());
    let dirs = std::env::var("TERMINFO").ok().into_iter().chain(home)
        .chain(listed.split(':').filter(|d| !d.is_empty()).map(String::from))
        .chain(["/etc/terminfo", "/lib/terminfo", "/usr/share/terminfo"].map(String::from));
    // An entry is under its first character's folder, or (ncurses' hashed layout: a Mac's) that character's hex code's.
    let entry = dirs.filter_map(|d| term.chars().next().and_then(|c| std::fs::read(format!("{d}/{c}/{term}")).ok()
            .or_else(|| std::fs::read(format!("{d}/{:02x}/{term}", u32::from(c))).ok()))).next()
        .ok_or_else(|| std::io::Error::other(format!("'{term}': unknown terminal type.")))?;
    let short = |at: usize| entry.get(at..at + 2).map_or(0, |b| i16::from_le_bytes([b[0], b[1]]) as i64);
    let wide = short(0) == 0o1036;
    let numbers = 12 + short(2) as usize + short(4) as usize;
    let at = numbers + numbers % 2 + 13 * if wide { 4 } else { 2 };
    let colors = if short(6) < 14 { -1 } else if wide { entry.get(at..at + 4).map_or(-1, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64) } else { short(at) };
    println!("{colors}");
    Ok(())
}
