//! Records a program run in a pty as a .stream (fixtures/corpus.py's format): the pty's size, every read of the
//! program's output (`out`), every write to it (`in`: the steps' bytes and the terminal's replies). The terminal is this
//! crate's `Term` with a Ghostty theme's colors: it answers the program's queries (cursor position, colors, modes) as
//! the app's terminal does, and `wait` steps search its screen.
//!
//! Usage: record OUT COLUMNS ROWS THEME STEPS COMMAND...
//! STEPS, one per line: `key NAME [shift|ctrl|alt]...` (a key: a character, enter, tab, backspace, escape, insert,
//! delete, home, end, page_up, page_down, up, down, left, right, f1-f12), `text TEXT` (typed), `paste TEXT`, `wait TEXT`
//! (until the screen shows TEXT), `sleep MS` (reading meanwhile), `size COLUMNS ROWS` (a resize). Keys and pastes are
//! encoded as the terminal does for the modes the program set, 60 ms apart. After the last step: until the program exits (10 s).

use dispatch_protocol_term::{Action, Colors, Config, Key, KeyEvent, Keyboard, Mods, Term, key, paste};
use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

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

struct Session {
    master: File,
    term: Term,
    data: Vec<u8>,
    ended: bool,
}

impl Session {
    fn record(&mut self, kind: &str, bytes: &[u8]) {
        self.data.extend(format!("{kind} {}\n", bytes.len()).bytes());
        self.data.extend(bytes);
        self.data.push(b'\n');
    }

    fn send(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.master.write_all(bytes).unwrap();
            self.record("in", bytes);
        }
    }

    /// The pty's size, told to the kernel (the program gets SIGWINCH), the terminal and the stream.
    fn size(&mut self, cols: u16, rows: u16) {
        let cell = Config::default().cell;
        let size = [rows, cols, cols * cell.0, rows * cell.1];
        assert_eq!(unsafe { ioctl(self.master.as_raw_fd(), TIOCSWINSZ, size.as_ptr()) }, 0);
        self.data.extend(format!("size {cols} {rows} {} {}\n", cell.0, cell.1).bytes());
        let replies = self.term.resize(cols, rows);
        self.send(&replies);
    }

    /// Reads the program's output, answering it, until `until` holds (true), `time` passed or the program ended.
    fn pump(&mut self, time: Duration, until: &dyn Fn(&Term) -> bool) -> bool {
        let (deadline, mut buffer) = (Instant::now() + time, vec![0; 1 << 16]);
        loop {
            if until(&self.term) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if self.ended || left.is_zero() {
                return false;
            }
            let mut fd = PollFd { fd: self.master.as_raw_fd(), events: POLLIN, revents: 0 };
            if unsafe { poll(&mut fd, 1, left.as_millis().max(1) as i32) } <= 0 {
                continue;
            }
            match self.master.read(&mut buffer) {
                // EIO: every process holding the pty closed it.
                Ok(0) | Err(_) => self.ended = true,
                Ok(count) => {
                    self.record("out", &buffer[..count]);
                    let replies = self.term.feed(&buffer[..count]);
                    self.send(&replies);
                }
            }
        }
    }
}

/// The shown buffer's text, a row per line (an empty cell as a space).
fn screen(term: &Term) -> String {
    let snapshot = term.snapshot();
    let rows = &snapshot.buffers[usize::from(snapshot.frame.display.alt)];
    let text = |row: &dispatch_protocol_term::Row| {
        row.line.cells.iter().map(|cell| if cell.text == 0 { " ".to_string() } else { row.line.text(*cell) }).collect::<String>()
    };
    rows.iter().map(text).collect::<Vec<_>>().join("\n")
}

/// A Ghostty theme's background, foreground, cursor and palette over Ghostty's defaults.
fn colors(theme: &str) -> Colors {
    let mut colors = Colors::default();
    let rgb = |value: &str| {
        let value = u32::from_str_radix(value.trim().trim_start_matches('#'), 16).unwrap();
        ((value >> 16) as u8, (value >> 8) as u8, value as u8)
    };
    for (key, value) in theme.lines().filter(|line| !line.starts_with('#')).filter_map(|line| line.split_once('=')) {
        match key.trim() {
            "background" => colors.background = rgb(value),
            "foreground" => colors.foreground = rgb(value),
            "cursor-color" => colors.cursor = Some(rgb(value)),
            "palette" => {
                let (index, value) = value.split_once('=').unwrap();
                colors.palette[index.trim().parse::<usize>().unwrap()] = rgb(value);
            }
            _ => {}
        }
    }
    colors
}

/// A key press from its step: a name or a character, then modifiers.
fn event(step: &str) -> KeyEvent {
    let mut words = step.split(' ');
    let name = words.next().unwrap();
    let mods = Mods(words.map(|word| ["shift", "ctrl", "alt"].iter().position(|each| *each == word).map(|at| 1 << at).unwrap()).sum());
    let named = [
        ("enter", Key::Enter), ("tab", Key::Tab), ("backspace", Key::Backspace), ("escape", Key::Escape), ("insert", Key::Insert),
        ("delete", Key::Delete), ("home", Key::Home), ("end", Key::End), ("page_up", Key::PageUp), ("page_down", Key::PageDown),
        ("up", Key::Up), ("down", Key::Down), ("left", Key::Left), ("right", Key::Right),
    ];
    let key = match named.iter().find(|(each, _)| *each == name) {
        Some((_, key)) => *key,
        None if name.len() > 1 && name.starts_with('f') => Key::F(name[1..].parse().unwrap()),
        None => Key::Char(name.chars().next().unwrap()),
    };
    press(key, mods)
}

/// A key's press: a character's text unless ctrl makes it a control (alt+x: the encoder puts ESC before the text).
fn press(key: Key, mods: Mods) -> KeyEvent {
    let text = match key {
        Key::Char(c) if !mods.has(Mods::CTRL) => c.to_string(),
        _ => String::new(),
    };
    KeyEvent { key, action: Action::Press, mods, consumed: Mods::default(), text, composing: false, base: match key { Key::Char(c) if c.is_ascii() => Some(c), _ => None } }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, out, cols, rows, theme, steps, command @ ..] = &args[..] else { panic!("usage: record OUT COLUMNS ROWS THEME STEPS COMMAND...") };
    let (cols, rows): (u16, u16) = (cols.parse().unwrap(), rows.parse().unwrap());
    let config = Config { cols, rows, colors: Some(colors(&std::fs::read_to_string(theme).unwrap())), ..Config::default() };
    let fd = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
    assert!(fd >= 0 && unsafe { grantpt(fd) } == 0 && unsafe { unlockpt(fd) } == 0, "no pty");
    let mut name = [0u8; 128];
    assert_eq!(unsafe { ptsname_r(fd, name.as_mut_ptr(), name.len()) }, 0);
    let slave = OpenOptions::new().read(true).write(true).custom_flags(O_NOCTTY).open(CStr::from_bytes_until_nul(&name).unwrap().to_str().unwrap()).unwrap();
    let mut session = Session { master: unsafe { File::from_raw_fd(fd) }, term: Term::new(config), data: Vec::new(), ended: false };
    session.size(cols, rows);
    let mut child = {
        let mut command_line = Command::new(&command[0]);
        command_line.args(&command[1..]).stdin(slave.try_clone().unwrap()).stdout(slave.try_clone().unwrap()).stderr(slave);
        // Its own session, the pty its controlling terminal.
        unsafe {
            command_line.pre_exec(|| {
                setsid();
                ioctl(0, TIOCSCTTY, 0);
                Ok(())
            })
        };
        command_line.spawn().unwrap()
    };
    for step in std::fs::read_to_string(steps).unwrap().lines() {
        let (word, rest) = step.split_once(' ').unwrap_or((step, ""));
        match word {
            "key" | "text" => {
                let events = if word == "key" { vec![event(rest)] } else { rest.chars().map(|c| press(Key::Char(c), Mods::default())).collect() };
                // At a person's pace: the program draws after each key.
                for event in events {
                    let bytes = key(&event, &session.term.frame().display.modes, &Keyboard::default());
                    session.send(&bytes);
                    session.pump(Duration::from_millis(60), &|_| false);
                }
            }
            "paste" => {
                let bytes = paste(rest.as_bytes(), &session.term.frame().display.modes);
                session.send(&bytes);
            }
            "wait" => {
                if !session.pump(Duration::from_secs(60), &|term| screen(term).contains(rest)) {
                    std::fs::write(out, &session.data).unwrap();
                    panic!("{out}: `{rest}` not shown:\n{}", screen(&session.term));
                }
            }
            "sleep" => drop(session.pump(Duration::from_millis(rest.parse().unwrap()), &|_| false)),
            "size" => {
                let (cols, rows) = rest.split_once(' ').unwrap();
                session.size(cols.parse().unwrap(), rows.parse().unwrap());
            }
            _ => panic!("unknown step: {step}"),
        }
    }
    session.pump(Duration::from_secs(10), &|_| false);
    let _ = child.kill();
    child.wait().unwrap();
    std::fs::write(out, &session.data).unwrap();
}
