//! What typed bytes ask of a line editor: text, a deletion or a cursor move this crate can guess the echo of, or
//! anything else (a barrier: Enter, Tab, Escape, control keys, other keys and sequences), whose effect is not guessed.

use crate::Input;

/// An input action and its stream/transport boundary, retained until its screen outcome is known.
#[derive(Clone)]
pub(crate) struct Key {
    pub action: Action,
    pub typed: u64,
    pub number: u64,
    /// When an update first said the server had written/processed it (guesses only).
    pub acked: Option<u64>,
    /// Which typed action it was (used by the no-secret tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub input: u64,
}

/// The ordered log's observed boundary, most recent foreign write/gap, and own-written checkpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct History {
    pub end: u64,
    pub other: u64,
    pub gap: u64,
    pub written: u64,
}

impl History {
    /// None: older than the observed boundary. Otherwise whether new foreign input or missing history ends a context.
    pub fn observe(&mut self, input: Input<'_>) -> Option<bool> {
        let end = input.start.checked_add(input.writes.len() as u64).expect("input log position overflow");
        if end < self.end { return None; }
        assert!(input.written >= self.written, "own-written checkpoint went backwards");
        assert!(input.writes.iter().filter(|write| write.own).all(|write| write.end <= input.written), "write beyond frame checkpoint");
        if input.start > self.end { self.gap = input.start; }
        let previous = self.end;
        for (at, write) in input.writes.iter().enumerate() {
            let position = input.start + at as u64 + 1;
            if position > previous && !write.own { self.other = position; }
        }
        (self.end, self.written) = (end, input.written);
        Some(self.other > previous || self.gap > previous)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// Printable characters typed or pasted together.
    Text(String),
    /// Backspace: the character left of the cursor.
    Back,
    /// Delete: the character under the cursor.
    Delete,
    Left,
    Right,
    Barrier,
}

/// The actions in `bytes` (keys as terminals send them, pastes with or without brackets), in order. Consecutive
/// barriers are one; text inside a bracketed paste is text, its line breaks and controls barriers.
pub fn decode(bytes: &[u8]) -> Vec<Action> {
    let mut out = Vec::new();
    let mut push = |action: Action| match (out.last_mut(), action) {
        (Some(Action::Barrier), Action::Barrier) => {}
        (Some(Action::Text(run)), Action::Text(more)) => run.push_str(&more),
        (_, action) => out.push(action),
    };
    let mut at = 0;
    while at < bytes.len() {
        let (action, used) = next(&bytes[at..]);
        // A paste's brackets mark text, not keys: they guess nothing themselves.
        if action != Some(Action::Barrier) || !matches!(&bytes[at..at + used], b"\x1b[200~" | b"\x1b[201~") {
            push(action.unwrap_or(Action::Barrier));
        }
        at += used;
    }
    out
}

/// The action at the start of `bytes` and the bytes it takes (at least one); `None` for bytes that are not a key.
fn next(bytes: &[u8]) -> (Option<Action>, usize) {
    match bytes[0] {
        0x7f | 0x08 => (Some(Action::Back), 1),
        0x1b => escape(bytes),
        byte if byte < 0x20 => (Some(Action::Barrier), 1),
        _ => {
            // One UTF-8 character: printable text unless it is a C1 control or not UTF-8.
            let len = match bytes[0] {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            match std::str::from_utf8(&bytes[..len.min(bytes.len())]).ok().and_then(|text| text.chars().next()) {
                Some(c) if !c.is_control() => (Some(Action::Text(c.to_string())), len),
                _ => (None, 1),
            }
        }
    }
}

/// An escape sequence: CSI (parameters, intermediates, a final byte), SS3 and a key, or ESC before a character (alt).
fn escape(bytes: &[u8]) -> (Option<Action>, usize) {
    match bytes.get(1) {
        Some(b'[') => {
            let end = bytes[2..].iter().position(|byte| (0x40..=0x7e).contains(byte)).map(|at| at + 3);
            let Some(end) = end.filter(|end| bytes[2..end - 1].iter().all(|byte| (0x20..=0x3f).contains(byte))) else {
                return (None, bytes.len());
            };
            let action = match &bytes[2..end] {
                b"C" => Action::Right,
                b"D" => Action::Left,
                b"3~" => Action::Delete,
                _ => Action::Barrier,
            };
            (Some(action), end)
        }
        Some(b'O') => match bytes.get(2) {
            Some(b'C') => (Some(Action::Right), 3),
            Some(b'D') => (Some(Action::Left), 3),
            Some(_) => (Some(Action::Barrier), 3),
            None => (None, 2),
        },
        Some(_) => {
            let (_, used) = next(&bytes[1..]);
            (Some(Action::Barrier), 1 + used)
        }
        None => (Some(Action::Barrier), 1),
    }
}

#[cfg(test)]
#[path = "input.test.rs"]
mod tests;
