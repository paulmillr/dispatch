//! Records a program run in a pty as a .session fixture (the crate's `src/session.rs` reads it): the pty's size, every read
//! of the program's output (`out`), every write to it, each with its time in microseconds since the start: what the user
//! typed (`key`), what was typed into a prompt that does not echo (`secret`), the terminal's replies to the program's
//! queries (`reply`), what a second client attached to the same program typed (`other`), and when the screen showed
//! what a `wait` step waited for (`wait`, the text: the keys after it were typed once a person saw it). The terminal is the term
//! crate's `Term` with its default colors: it answers queries as Dispatch's terminal does, and `wait` steps search its
//! screen. A second client (`attach`) runs in a pty of its own with a terminal of its own; only its keys are recorded.
//!
//! Usage: record OUT COLUMNS ROWS STEPS COMMAND...
//! STEPS, one per line: `pace MS` (time between keys, 120 at first), `text TEXT` (typed, a key at a time), `secret TEXT`
//! (the same, into a prompt that does not echo), `key NAME [shift|ctrl|alt]...` (enter, tab, backspace, escape, delete,
//! home, end, up, down, left, right, page_up, page_down, or a character), `paste TEXT`, `wait TEXT` (until the screen
//! shows it), `sleep MS`, `attach COMMAND...` (the second client), `other text TEXT` / `other key NAME...` (typed by it).
//! Keys are encoded as the terminal does for the modes the program set. After the last step: until the program ends (5 s).

use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use term::{Action, Config, Key, KeyEvent, Keyboard, Mods, Term, key, paste};

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn posix_openpt(flags: i32) -> i32;
    fn grantpt(fd: i32) -> i32;
    fn unlockpt(fd: i32) -> i32;
    fn ptsname_r(fd: i32, buffer: *mut u8, length: usize) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn setsid() -> i32;
    fn poll(fds: *mut PollFd, count: u64, timeout: i32) -> i32;
}

// Linux's numbers (asm-generic): open flags, tty ioctls, a poll event.
const O_RDWR: i32 = 2;
const O_NOCTTY: i32 = 0o400;
const TIOCSWINSZ: u64 = 0x5414;
const TIOCSCTTY: u64 = 0x540E;
const POLLIN: i16 = 1;

/// A terminal: the pty's master side, the terminal model reading it, the program, whether it ended.
struct Pty {
    master: File,
    term: Term,
    child: Child,
    ended: bool,
}

impl Pty {
    fn spawn(command: &[String], cols: u16, rows: u16) -> Pty {
        let fd = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
        assert!(fd >= 0 && unsafe { grantpt(fd) } == 0 && unsafe { unlockpt(fd) } == 0, "no pty");
        let mut name = [0u8; 128];
        assert_eq!(unsafe { ptsname_r(fd, name.as_mut_ptr(), name.len()) }, 0);
        let path = CStr::from_bytes_until_nul(&name).unwrap().to_str().unwrap().to_string();
        let slave = OpenOptions::new().read(true).write(true).custom_flags(O_NOCTTY).open(path).unwrap();
        let master = unsafe { File::from_raw_fd(fd) };
        let cell = Config::default().cell;
        let size = [rows, cols, cols * cell.0, rows * cell.1];
        assert_eq!(unsafe { ioctl(master.as_raw_fd(), TIOCSWINSZ, size.as_ptr()) }, 0);
        let mut line = Command::new(&command[0]);
        line.args(&command[1..]).stdin(slave.try_clone().unwrap()).stdout(slave.try_clone().unwrap()).stderr(slave);
        // Its own session, the pty its controlling terminal.
        unsafe {
            line.pre_exec(|| {
                setsid();
                ioctl(0, TIOCSCTTY, 0);
                Ok(())
            })
        };
        Pty { master, term: Term::new(Config { cols, rows, ..Config::default() }), child: line.spawn().unwrap(), ended: false }
    }
}

struct Session {
    ptys: Vec<Pty>,
    start: Instant,
    pace: Duration,
    data: Vec<u8>,
}

impl Session {
    fn record(&mut self, kind: &str, bytes: &[u8]) {
        let at = self.start.elapsed().as_micros();
        self.data.extend(format!("{kind} {} {at}\n", bytes.len()).bytes());
        self.data.extend(bytes);
        self.data.push(b'\n');
    }

    /// Writes to terminal `to`; only the first terminal's writes are recorded, as `kind`.
    fn send(&mut self, to: usize, kind: &str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.ptys[to].master.write_all(bytes).unwrap();
        if to == 0 || kind == "other" {
            self.record(kind, bytes);
        }
    }

    /// Reads every program's output, answering it, until `until` holds on the first screen, `time` passed or the first
    /// program ended.
    fn pump(&mut self, time: Duration, until: &dyn Fn(&Term) -> bool) -> bool {
        let (deadline, mut buffer) = (Instant::now() + time, vec![0; 1 << 16]);
        loop {
            if until(&self.ptys[0].term) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if self.ptys[0].ended || left.is_zero() {
                return false;
            }
            let mut fds: Vec<PollFd> = self.ptys.iter().map(|p| PollFd { fd: p.master.as_raw_fd(), events: if p.ended { 0 } else { POLLIN }, revents: 0 }).collect();
            if unsafe { poll(fds.as_mut_ptr(), fds.len() as u64, left.as_millis().max(1) as i32) } <= 0 {
                continue;
            }
            for (at, fd) in fds.iter().enumerate().filter(|(_, fd)| fd.revents != 0) {
                let _ = fd;
                match self.ptys[at].master.read(&mut buffer) {
                    // EIO: every process holding the pty closed it.
                    Ok(0) | Err(_) => self.ptys[at].ended = true,
                    Ok(count) => {
                        if at == 0 {
                            self.record("out", &buffer[..count]);
                        }
                        let replies = self.ptys[at].term.feed(&buffer[..count]);
                        self.send(at, "reply", &replies);
                    }
                }
            }
        }
    }

    /// Keys typed into terminal `to` one at a time at the session's pace, encoded for the modes its program set.
    fn type_keys(&mut self, to: usize, kind: &str, events: Vec<KeyEvent>) {
        for event in events {
            let bytes = key(&event, &self.ptys[to].term.frame().display.modes, &Keyboard::default());
            self.send(to, kind, &bytes);
            self.pump(self.pace, &|_| false);
        }
    }
}

/// The shown buffer's text, a row per line (an empty cell as a space, a wide character once).
fn screen(term: &Term) -> String {
    let snapshot = term.snapshot();
    let rows = &snapshot.buffers[usize::from(snapshot.frame.display.alt)];
    let text = |row: &term::Row| {
        let cells = row.line.cells.iter().filter(|cell| !matches!(cell.wide, term::Wide::Tail | term::Wide::Spacer));
        cells.map(|cell| if cell.text == 0 { " ".to_string() } else { row.line.text(*cell) }).collect::<String>()
    };
    rows.iter().map(text).collect::<Vec<_>>().join("\n")
}

/// A key press from its step: a name or a character, then modifiers.
fn event(step: &str) -> KeyEvent {
    let mut words = step.split(' ');
    let name = words.next().unwrap();
    let mods = Mods(words.map(|word| ["shift", "ctrl", "alt"].iter().position(|each| *each == word).map(|at| 1 << at).unwrap()).sum());
    let named = [
        ("enter", Key::Enter), ("tab", Key::Tab), ("backspace", Key::Backspace), ("escape", Key::Escape), ("delete", Key::Delete),
        ("home", Key::Home), ("end", Key::End), ("up", Key::Up), ("down", Key::Down), ("left", Key::Left), ("right", Key::Right),
        ("page_up", Key::PageUp), ("page_down", Key::PageDown),
    ];
    let key = named.iter().find(|(each, _)| *each == name).map_or_else(|| Key::Char(name.chars().next().unwrap()), |(_, key)| *key);
    press(key, mods)
}

/// A key's press: a character's text unless ctrl makes it a control.
fn press(key: Key, mods: Mods) -> KeyEvent {
    let text = match key {
        Key::Char(c) if !mods.has(Mods::CTRL) => c.to_string(),
        _ => String::new(),
    };
    KeyEvent { key, action: Action::Press, mods, consumed: Mods::default(), text, composing: false, base: match key { Key::Char(c) if c.is_ascii() => Some(c), _ => None } }
}

fn chars(text: &str) -> Vec<KeyEvent> {
    text.chars().map(|c| press(Key::Char(c), Mods::default())).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, out, cols, rows, steps, command @ ..] = &args[..] else { panic!("usage: record OUT COLUMNS ROWS STEPS COMMAND...") };
    let (cols, rows): (u16, u16) = (cols.parse().unwrap(), rows.parse().unwrap());
    let mut session = Session { ptys: vec![Pty::spawn(command, cols, rows)], start: Instant::now(), pace: Duration::from_millis(120), data: Vec::new() };
    session.data.extend(format!("size {cols} {rows} 0\n").bytes());
    for step in std::fs::read_to_string(steps).unwrap().lines() {
        let (word, rest) = step.split_once(' ').unwrap_or((step, ""));
        match word {
            "pace" => session.pace = Duration::from_millis(rest.parse().unwrap()),
            "text" => session.type_keys(0, "key", chars(rest)),
            "secret" => session.type_keys(0, "secret", chars(rest)),
            "key" => session.type_keys(0, "key", vec![event(rest)]),
            "paste" => {
                let bytes = paste(rest.as_bytes(), &session.ptys[0].term.frame().display.modes);
                session.send(0, "key", &bytes);
                session.pump(session.pace, &|_| false);
            }
            "wait" => {
                if !session.pump(Duration::from_secs(30), &|term| screen(term).contains(rest)) {
                    std::fs::write(out, &session.data).unwrap();
                    panic!("{out}: `{rest}` not shown:\n{}", screen(&session.ptys[0].term));
                }
                session.record("wait", rest.as_bytes());
            }
            "sleep" => drop(session.pump(Duration::from_millis(rest.parse().unwrap()), &|_| false)),
            "attach" => session.ptys.push(Pty::spawn(&rest.split(' ').map(String::from).collect::<Vec<_>>(), cols, rows)),
            "other" => {
                let (what, rest) = rest.split_once(' ').unwrap();
                let events = if what == "text" { chars(rest) } else { vec![event(rest)] };
                session.type_keys(1, "other", events);
            }
            _ => panic!("unknown step: {step}"),
        }
    }
    session.pump(Duration::from_secs(5), &|_| false);
    for pty in &mut session.ptys {
        let _ = pty.child.kill();
        pty.child.wait().unwrap();
    }
    std::fs::write(out, &session.data).unwrap();
}
