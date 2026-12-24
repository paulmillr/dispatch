//! What a program announces apart from its screen: events (bell, notifications, clipboards written and asked for, a
//! shell's steps, a size asked for) and its status (progress, status records). The terminal reads them with the same
//! code (`Term` hands each control, escape, CSI and OSC sequence to its notes first); a `Scanner` reads them alone, with
//! a parser of its own, for a pane whose screen takes other bytes (or fewer: a hidden one's).

use crate::hash::Hash;
use crate::osc::{ConEmu, conemu};
use crate::parse::{Handler, Parser};
use crate::sync::{Event, Status};
use crate::term::Config;
use std::sync::Arc;

/// One thing announced: an event, with the bytes of the blobs it names (`Event::Copy`'s); the status as it is now.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Note {
    Event(Event, Vec<(Hash, Arc<[u8]>)>),
    Status(Status),
}

/// The notes' state: what was announced and not taken yet, the status, a kitty clipboard write being received, the
/// replies (to OSC 7501's query and kitty clipboard writes), whether extended answers go out (`Answers::extended`).
#[derive(Clone, Default)]
pub(crate) struct Notes {
    pub extended: bool,
    pub out: Vec<Note>,
    pub status: Status,
    /// Accepted reports so far, kept across clears and RIS.
    pub serial: u64,
    /// The status changed since it was last taken.
    pub changed: bool,
    pub write: Option<Box<crate::clipboard::Write>>,
    pub reply: Vec<u8>,
}

impl Notes {
    pub fn event(&mut self, event: Event) {
        self.out.push(Note::Event(event, Vec::new()));
    }

    pub fn respond(&mut self, text: &str) {
        self.reply.extend_from_slice(text.as_bytes());
    }

    /// What was announced since the last time, in order (the status last, when it changed).
    pub fn take(&mut self) -> Vec<Note> {
        let mut out = std::mem::take(&mut self.out);
        if std::mem::take(&mut self.changed) {
            out.push(Note::Status(self.status.clone()));
        }
        out
    }

    /// An OSC string's notes (the screen's parts are `Term::command`'s).
    fn command(&mut self, data: &[u8], bell: bool) {
        let Some(split) = data.iter().position(|byte| *byte == b';') else { return };
        let (number, payload) = (&data[..split], &data[split + 1..]);
        match number {
            b"9" => match conemu(payload) {
                ConEmu::Notify => self.event(Event::Notify { title: String::new(), body: String::from_utf8_lossy(payload).into_owned() }),
                ConEmu::Progress(data) => self.progress(data),
                ConEmu::Prompt => self.semantic(b"A"),
                _ => {}
            },
            b"777" => {
                let mut parts = payload.splitn(3, |byte| *byte == b';');
                if let (Some(b"notify"), Some(title), Some(body)) = (parts.next(), parts.next(), parts.next()) {
                    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                    self.event(Event::Notify { title: text(title), body: text(body) });
                }
            }
            b"52" => match payload {
                [b';', data @ ..] => self.clipboard(b'c', data, bell),
                [kind, b';', data @ ..] => self.clipboard(*kind, data, bell),
                _ => {}
            },
            b"1337" => {
                if let Some(data) = payload.strip_prefix(b"Copy=:").filter(|data| !data.is_empty() && *data != b"?") {
                    self.clipboard(b'c', data, bell);
                }
            }
            b"5522" => self.kitty_clipboard(payload, bell),
            b"133" => self.semantic(payload),
            b"7501" => self.status(payload, bell),
            _ => {}
        }
    }
}

/// The sequences with notes: BEL, RIS (the status cleared), `CSI 8 ; rows ; cols t`, OSC strings. Kitty's OSC 99
/// notifications and the rest of ConEmu's OSC 9 commands are read and dropped, as Ghostty does.
impl Handler for Notes {
    fn ascii(&mut self, _run: &[u8]) {}

    fn print(&mut self, _point: u32) {}

    fn execute(&mut self, byte: u8) {
        if byte == 0x07 {
            self.event(Event::Bell);
        }
    }

    fn esc(&mut self, inter: u32, last: u8) {
        if (inter, last) == (0, b'c') {
            self.changed |= self.status != Status::default();
            self.status = Status::default();
        }
    }

    fn csi(&mut self, params: &[u16], _colons: u32, inter: u32, last: u8) {
        if let (0, b't', [8, ..]) = (inter, last, params)
            && params.len() <= 3
        {
            let value = |at: usize| params.get(at).copied().unwrap_or(0);
            self.event(Event::Resize { rows: value(1), cols: value(2) });
        }
    }

    fn osc(&mut self, data: &[u8], bell: bool) {
        self.command(data, bell);
    }

    fn dcs(&mut self, _params: &[u16], _inter: u32, _last: u8, _data: &[u8]) {}

    fn apc_start(&mut self) {}

    fn apc(&mut self, _data: &[u8]) {}

    fn apc_end(&mut self) {}
}

/// A program's notes alone: its output in, what it announces out (the same a terminal fed the same bytes announces),
/// nothing drawn, nothing answered. Cheap: a parser and the notes' state.
#[derive(Clone)]
pub struct Scanner {
    parser: Parser,
    notes: Notes,
}

impl Scanner {
    /// A scanner for a terminal with `config` (its answers: kitty clipboard requests are read only with extended ones).
    pub fn new(config: &Config) -> Scanner {
        Scanner { parser: Parser::new(), notes: Notes { extended: config.answers.extended, ..Notes::default() } }
    }

    /// The program's output (any cut between two calls means the same): what it announced, in order; the status last,
    /// when it changed (`Term::note` takes each).
    pub fn scan(&mut self, bytes: &[u8]) -> Vec<Note> {
        self.parser.feed(bytes, &mut self.notes);
        self.notes.reply.clear();
        self.notes.take()
    }

    /// The program exited: working and blocked status records end (`Term::exit`).
    pub fn exit(&mut self) -> Vec<Note> {
        self.notes.transient();
        self.notes.take()
    }
}
