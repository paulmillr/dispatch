//! The client's state (spec 7.1): every input event since the session started, one per key byte or resize. A state
//! extends every earlier one, so all states of a session are prefixes of one log: a state is a length into a log
//! shared by its clones (cloning is free, a diff is the events past the base's length), and the log forgets events
//! older than the oldest state still in use (`State::floor`). Also the server's two input rules (spec 7.2, 9.2).

use super::item::{self, Item};
use crate::sync::{Invalid, State};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Key(u8),
    Resize(u16, u16),
}

#[derive(Debug, Default)]
struct Log {
    /// Number of the first event kept.
    start: u64,
    events: VecDeque<Event>,
}

impl Log {
    fn get(&self, at: u64) -> Option<Event> {
        self.events.get(usize::try_from(at.checked_sub(self.start)?).ok()?).copied()
    }

    fn end(&self) -> u64 {
        self.start + self.events.len() as u64
    }
}

/// The first `len` events of a log. Equal means the same log and length: only states of one session compare.
#[derive(Debug, Clone, Default)]
pub struct Input {
    log: Rc<RefCell<Log>>,
    len: u64,
}

impl PartialEq for Input {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && Rc::ptr_eq(&self.log, &other.log)
    }
}

impl Input {
    /// Appends key bytes (this must be the newest state of its log: the session's local state).
    pub fn keys(&mut self, bytes: &[u8]) {
        self.push(bytes.iter().map(|&b| Event::Key(b)));
    }

    /// Appends a resize (at least 1x1).
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.push([Event::Resize(cols.max(1), rows.max(1))]);
    }

    fn push(&mut self, events: impl IntoIterator<Item = Event>) {
        let mut log = self.log.borrow_mut();
        debug_assert_eq!(log.end(), self.len, "only the newest input state can grow");
        log.events.extend(events);
        self.len = log.end();
    }

    /// Number of events.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The events after the first `from`, as items: runs of key bytes as one item each; of consecutive resizes only
    /// the last (what a server applies, spec 7.2).
    pub fn since(&self, from: u64) -> Vec<Item> {
        let mut items = self.items(from);
        items.dedup_by(|next, prev| {
            let run = matches!((&*prev, &*next), (Item::Resize(..), Item::Resize(..)));
            if run {
                *prev = next.clone();
            }
            run
        });
        items
    }

    /// Bytes of the diff from the state of `from` events to this one (what `diff` writes), without writing it.
    pub fn size(&self, from: u64) -> usize {
        let log = self.log.borrow();
        let run = |n: usize| if n > 0 { item::bytes_len(n) } else { 0 };
        let (mut total, mut keys) = (0, 0);
        for event in (from.max(log.start)..self.len).filter_map(|at| log.get(at)) {
            match event {
                Event::Key(_) => keys += 1,
                Event::Resize(c, r) => {
                    total += run(keys) + item::resize_len(c, r);
                    keys = 0;
                }
            }
        }
        total + run(keys)
    }

    /// Events `from..self.len` as items, key runs merged (how stock clients write a diff).
    fn items(&self, from: u64) -> Vec<Item> {
        let log = self.log.borrow();
        let mut items: Vec<Item> = Vec::new();
        for event in (from.max(log.start)..self.len).filter_map(|at| log.get(at)) {
            match (event, items.last_mut()) {
                (Event::Key(b), Some(Item::Bytes(run))) => run.push(b),
                (Event::Key(b), _) => items.push(Item::Bytes(vec![b])),
                (Event::Resize(c, r), _) => items.push(Item::Resize(c, r)),
            }
        }
        items
    }
}

impl State for Input {
    fn diff(&self, base: &Self, out: &mut Vec<u8>) {
        item::encode(&self.items(base.len), out);
    }

    /// The diff's events must match the log where it already has them (a diff overlapping a newer state already held
    /// repeats its events), and extend it from its end.
    fn apply(&mut self, diff: &[u8]) -> Result<(), Invalid> {
        let mut events = Vec::new();
        for i in item::decode(diff).map_err(|_| Invalid)? {
            match i {
                Item::Bytes(b) => events.extend(b.into_iter().map(Event::Key)),
                Item::Resize(c, r) => events.push(Event::Resize(c, r)),
                Item::Echo(_) => {}
            }
        }
        let mut log = self.log.borrow_mut();
        if self.len < log.start || self.len > log.end() {
            return Err(Invalid);
        }
        let mut at = self.len;
        let mut fresh = Vec::new();
        for event in events {
            match log.get(at) {
                Some(held) if held != event => return Err(Invalid),
                Some(_) => {}
                None => fresh.push(event),
            }
            at += 1;
        }
        log.events.extend(fresh);
        self.len = at;
        Ok(())
    }

    fn floor(&self) {
        let mut log = self.log.borrow_mut();
        let drop = self.len.saturating_sub(log.start).min(log.events.len() as u64) as usize;
        log.events.drain(..drop);
        log.start += drop as u64;
    }
}

/// The server's key translator (spec 9.2): `ESC O A`..`ESC O D` (the arrows a stock client sends) become `ESC [ A`..
/// `ESC [ D` unless the application turned on cursor key mode; everything else passes. Only an ESC that arrives as an
/// ordinary byte starts such a sequence: one right after an ESC, or after `ESC O`, does not (as a stock server). The
/// `O` after an ESC is held until the next byte decides.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    /// 1 after an ESC that starts a sequence, 2 after its O (held back).
    state: u8,
}

impl Keys {
    /// Translates `input` (appended to `out`); `cursor`: the application's cursor key mode is on.
    pub fn translate(&mut self, input: &[u8], cursor: bool, out: &mut Vec<u8>) {
        for &b in input {
            match (std::mem::take(&mut self.state), b) {
                (2, b'A'..=b'D') => out.extend([if cursor { b'O' } else { b'[' }, b]),
                (2, _) => out.extend([b'O', b]),
                (1, b'O') => self.state = 2,
                (0, 0x1b) => {
                    out.push(b);
                    self.state = 1;
                }
                _ => out.push(b),
            }
        }
    }
}

#[cfg(test)]
#[path = "input.test.rs"]
mod tests;
