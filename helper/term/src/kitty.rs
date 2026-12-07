//! Kitty graphics commands (an APC string starting with `G`; Ghostty's graphics_command.zig as the app's port,
//! KittyCommand.swift, reads them): `key=value` controls (one-letter keys; a value is one character or a number), then
//! `;` and a base64 payload, decoded as it comes in (Ghostty decodes the whole text at the end: the same bytes, a
//! quarter less memory). A value that is not a number, a payload that is not base64 or past 65 MiB of text drops the
//! command (no reply), as there. And the other way: the commands that make a receiving terminal show placements.

use crate::base64::VALUES;
use crate::graphics::{At, Format, Placement};
use crate::hash::Hash;
use crate::render::Out;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Upstream APC kitty payload text limit (apc.zig `defaultMaxBytes`).
const TEXT: usize = 65 << 20;


#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum State {
    /// The string's first byte names the protocol.
    #[default]
    First,
    Ignore,
    Key,
    KeyIgnore,
    Value,
    ValueIgnore,
    Data,
}

/// The controls: one value per letter key (a character's code or a number; signed ones as their bits).
#[derive(Clone, Debug)]
pub(crate) struct Controls {
    values: [u32; 52],
    present: u64,
}

impl Default for Controls {
    fn default() -> Controls {
        Controls { values: [0; 52], present: 0 }
    }
}

impl Controls {
    fn index(key: u8) -> Option<usize> {
        match key {
            b'a'..=b'z' => Some(usize::from(key - b'a')),
            b'A'..=b'Z' => Some(usize::from(key - b'A') + 26),
            _ => None,
        }
    }

    pub fn get(&self, key: u8) -> Option<u32> {
        Controls::index(key).filter(|index| self.present >> index & 1 != 0).map(|index| self.values[index])
    }

    pub fn or(&self, key: u8) -> u32 {
        self.get(key).unwrap_or(0)
    }

    pub fn signed(&self, key: u8) -> i32 {
        self.or(key) as i32
    }

    pub fn set(&mut self, key: u8, value: u32) {
        if let Some(index) = Controls::index(key) {
            self.values[index] = value;
            self.present |= 1 << index;
        }
    }
}

/// An APC string being read as a kitty graphics command.
#[derive(Clone, Default)]
pub(crate) struct Reader {
    state: State,
    controls: Controls,
    temp: Vec<u8>,
    key: u8,
    data: Vec<u8>,
    /// Payload text taken, base64 characters (not whitespace), `=` at its end, and the sextets of the group being read.
    text: usize,
    chars: usize,
    pad: usize,
    group: u32,
}

/// Zig's parseInt as Ghostty reads a value: digits with `_` between them, a `+` or `-` sign when `sign` (`-` only before 0).
fn number(text: &[u8], max: u64, sign: bool) -> Option<u64> {
    if let (true, Some(first @ (b'+' | b'-'))) = (sign, text.first()) {
        return number(&text[1..], max, false).filter(|value| *first == b'+' || *value == 0);
    }
    if text.first().is_none_or(|first| *first == b'_') || text.last() == Some(&b'_') {
        return None;
    }
    text.iter().filter(|byte| **byte != b'_').try_fold(0u64, |value, byte| {
        let digit = (*byte as char).to_digit(10)?;
        Some(value * 10 + u64::from(digit)).filter(|value| *value <= max)
    })
}

impl Reader {
    /// The string's bytes; false when the command is dropped.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        for (at, byte) in bytes.iter().enumerate() {
            match (self.state, *byte) {
                (State::Ignore, _) => return true,
                (State::Data, _) => return self.payload(&bytes[at..]),
                (State::First, b'G') => self.state = State::Key,
                (State::First, _) => self.state = State::Ignore,
                (State::Key, b'=') => {
                    (self.key, self.state) = if self.temp.len() == 1 { (self.temp[0], State::Value) } else { (0, State::ValueIgnore) };
                    self.temp.clear();
                }
                (State::Key, b';') => self.state = State::Data,
                (State::Key, _) => self.accumulate(*byte, State::KeyIgnore),
                (State::KeyIgnore, b'=') => self.state = State::ValueIgnore,
                (State::Value, b',' | b';') => {
                    if !self.finish(if *byte == b',' { State::Key } else { State::Data }) {
                        self.state = State::Ignore;
                        return false;
                    }
                }
                (State::Value, _) => self.accumulate(*byte, State::ValueIgnore),
                (State::ValueIgnore, b',') => self.state = State::KeyIgnore,
                (State::ValueIgnore, b';') => self.state = State::Data,
                _ => {}
            }
        }
        true
    }

    /// A key's or value's byte: past 11 of them the rest of it is ignored.
    fn accumulate(&mut self, byte: u8, overflow: State) {
        if self.temp.len() >= 11 {
            (self.state, self.temp) = (overflow, Vec::new());
        } else {
            self.temp.push(byte);
        }
    }

    /// A value ends: one character that is not a digit is itself, anything else a number (z, H, V signed).
    fn finish(&mut self, next: State) -> bool {
        self.state = next;
        let temp = std::mem::take(&mut self.temp);
        let value = match temp[..] {
            [char] if !char.is_ascii_digit() => Some(u32::from(char)),
            [b'-', ..] if matches!(self.key, b'z' | b'H' | b'V') => number(&temp[1..], 1 << 31, false).map(|value| (value as i64).wrapping_neg() as u32),
            _ if matches!(self.key, b'z' | b'H' | b'V') => number(&temp, (1 << 31) - 1, true).map(|value| value as u32),
            _ => number(&temp, u64::from(u32::MAX), true).map(|value| value as u32),
        };
        let Some(value) = value else { return false };
        self.controls.set(self.key, value);
        true
    }

    /// Payload text: base64 (simdutf's loose rules, Ghostty's decoder: ASCII whitespace skipped, `=` only at the end and
    /// at most two, then whole groups) decoded into `data` as it comes. fast-path: eight plain characters at a time
    /// (six bytes) while groups are whole; anything else a character at a time.
    fn payload(&mut self, text: &[u8]) -> bool {
        self.text += text.len();
        if self.text > TEXT {
            self.state = State::Ignore;
            return false;
        }
        self.data.reserve(text.len() / 4 * 3 + 3);
        let mut at = 0;
        while at < text.len() {
            if self.pad == 0 && self.chars % 4 == 0 {
                while let Some(eight) = text.get(at..at + 8) {
                    let (value, bad) = eight.iter().fold((0u64, 0u8), |(value, bad), byte| {
                        let sextet = VALUES[usize::from(*byte)];
                        (value << 6 | u64::from(sextet & 63), bad | sextet)
                    });
                    if bad & 0x80 != 0 {
                        break;
                    }
                    self.data.extend_from_slice(&value.to_be_bytes()[2..]);
                    (at, self.chars) = (at + 8, self.chars + 8);
                }
            }
            if at < text.len() && !self.character(text[at]) {
                self.state = State::Ignore;
                return false;
            }
            at += 1;
        }
        true
    }

    /// One payload character; false when the payload is not base64.
    fn character(&mut self, byte: u8) -> bool {
        match (VALUES[usize::from(byte)], byte) {
            (_, b' ' | b'\t' | b'\n' | 0x0C | b'\r') => true,
            (_, b'=') => {
                (self.pad, self.chars) = (self.pad + 1, self.chars + 1);
                true
            }
            (0x80.., _) => false,
            _ if self.pad > 0 => false,
            (value, _) => {
                self.group = self.group << 6 | u32::from(value);
                self.chars += 1;
                if self.chars % 4 == 0 {
                    self.data.extend_from_slice(&self.group.to_be_bytes()[1..]);
                    self.group = 0;
                }
                true
            }
        }
    }

    /// The command read, or None (not a kitty command, malformed, dropped).
    pub fn complete(mut self) -> Option<Command> {
        match self.state {
            State::Value => {
                if !self.finish(State::Data) {
                    return None;
                }
            }
            State::Data | State::ValueIgnore => {}
            _ => return None,
        }
        // The last group's whole bytes (trailing bits ignored); padding only on a whole number of groups.
        let body = self.chars - self.pad;
        if self.pad > 2 || self.pad > 0 && self.chars % 4 != 0 || body % 4 == 1 {
            return None;
        }
        let rest = body % 4;
        if rest > 1 {
            let group = self.group << (6 * (4 - rest));
            self.data.extend_from_slice(&group.to_be_bytes()[1..rest]);
        }
        Command::new(self.controls, self.data)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    Query,
    Transmit,
    Show,
    Place,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Quiet {
    No,
    Ok,
    Failures,
}

/// A command: its action, controls, quiet mode and decoded payload.
#[derive(Clone, Debug)]
pub(crate) struct Command {
    pub action: Action,
    pub controls: Controls,
    pub quiet: Quiet,
    pub data: Vec<u8>,
}

impl Command {
    /// None for what Ghostty's parser refuses: an action it does not know (animation frames, composing and control
    /// are not modeled here: as a Ghostty without them), a transmission medium or compression it does not know, a
    /// delete of no known kind.
    fn new(controls: Controls, data: Vec<u8>) -> Option<Command> {
        let char = |key: u8| controls.get(key).map(|value| u8::try_from(value).ok());
        let action = match char(b'a').unwrap_or(Some(b't'))? {
            b'q' => Action::Query,
            b't' => Action::Transmit,
            b'T' => Action::Show,
            b'p' => Action::Place,
            b'd' => Action::Delete,
            _ => return None,
        };
        if matches!(action, Action::Query | Action::Transmit | Action::Show) {
            char(b't').is_none_or(|medium| medium.is_some_and(|medium| b"dfts".contains(&medium))).then_some(())?;
            char(b'o').is_none_or(|zlib| zlib == Some(b'z')).then_some(())?;
        }
        if action == Action::Delete {
            let what = char(b'd').unwrap_or(Some(b'a'))?;
            (what.is_ascii_alphabetic() && b"aicnfpqrxyz".contains(&(what | 0x20))).then_some(())?;
        }
        let quiet = match controls.get(b'q') {
            None | Some(0) => Quiet::No,
            Some(1) => Quiet::Ok,
            _ => Quiet::Failures,
        };
        Some(Command { action, controls, quiet, data })
    }
}

/// A reply (graphics_command.zig Response): nothing without an image id or number.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Response {
    pub id: u32,
    pub number: u32,
    pub placement: u32,
    pub message: &'static str,
}

impl Response {
    pub fn new(id: u32, number: u32, placement: u32) -> Response {
        Response { id, number, placement, message: "OK" }
    }

    pub fn ok(&self) -> bool {
        self.message == "OK"
    }

    pub fn encode(&self) -> String {
        if self.id == 0 && self.number == 0 {
            return String::new();
        }
        let keys: Vec<String> = [("i", self.id), ("I", self.number), ("p", self.placement)].iter().filter(|(_, value)| *value > 0).map(|(key, value)| format!("{key}={value}")).collect();
        format!("\x1b_G{};{}\x1b\\", keys.join(","), self.message)
    }
}


/// The receiver's (`out`'s model's) shown buffer's placements made `want` (as they show, `Snapshot::shown`): images
/// it no longer shows deleted with their bytes (it keeps what a new terminal keeps), images it lacks sent (base64, 4096
/// characters a chunk), each image whose placements differ has them made again (at their cells; the cursor does not
/// move past them).
pub(crate) fn send(out: &mut Out, want: &[Placement], bytes: &BTreeMap<Hash, Arc<[u8]>>) {
    let alt = usize::from(out.model.alt);
    let have = if out.model.buffers[alt].graphics.placements.is_empty() { Vec::new() } else { out.model.snapshot().shown(alt) };
    if have == want {
        return;
    }
    let ids = |list: &[Placement]| list.iter().map(|placement| placement.image.id).collect::<BTreeSet<u32>>();
    for id in ids(&have).difference(&ids(want)) {
        out.emit(format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").as_bytes());
    }
    for id in ids(want) {
        let (wanted, had): (Vec<&Placement>, Vec<&Placement>) = (want.iter().filter(|each| each.image.id == id).collect(), have.iter().filter(|each| each.image.id == id).collect());
        if wanted == had {
            continue;
        }
        if !had.is_empty() {
            out.emit(format!("\x1b_Ga=d,d=i,i={id},q=2\x1b\\").as_bytes());
        }
        let image = &wanted[0].image;
        if out.model.buffers[alt].graphics.images.get(&id).map(|held| held.image.hash) != Some(image.hash) {
            let format = match image.format {
                Format::Rgb => format!("f=24,s={},v={}", image.width, image.height),
                Format::Rgba => format!("f=32,s={},v={}", image.width, image.height),
                Format::Png => "f=100".into(),
            };
            let text = crate::base64::encode(&bytes[&image.hash]);
            let chunks: Vec<&str> = text.as_bytes().chunks(4096).map(|chunk| std::str::from_utf8(chunk).unwrap()).collect();
            for (index, chunk) in chunks.iter().enumerate() {
                let more = if chunks.len() == 1 { String::new() } else { format!(",m={}", u8::from(index + 1 < chunks.len())) };
                let head = if index == 0 { format!("a=t,i={id},{format}{},q=2{more}", if image.zlib { ",o=z" } else { "" }) } else { more[1..].to_string() };
                out.emit(format!("\x1b_G{head};{chunk}\x1b\\").as_bytes());
            }
        }
        for placement in wanted {
            let mut controls = format!("a=p,i={id}");
            if let At::Cell { row, x } = placement.at {
                out.goto(usize::from(x), row as usize);
            }
            let [cx, cy, cw, ch] = placement.crop;
            for (key, value) in [("p", placement.placement), ("x", cx), ("y", cy), ("w", cw), ("h", ch), ("X", placement.offset.0), ("Y", placement.offset.1),
                ("c", placement.size.0), ("r", placement.size.1)] {
                if value != 0 {
                    controls += &format!(",{key}={value}");
                }
            }
            if placement.z != 0 {
                controls += &format!(",z={}", placement.z);
            }
            controls += if placement.at == At::Virtual { ",U=1,q=2" } else { ",C=1,q=2" };
            out.emit(format!("\x1b_G{controls}\x1b\\").as_bytes());
        }
    }
}

#[cfg(test)]
#[path = "kitty.test.rs"]
mod tests;
