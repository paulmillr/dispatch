//! Streams: bytes at offsets, delivered exactly once and in order. `Outgoing` keeps what is not acknowledged and
//! knows which ranges still need sending (new, or lost); `Incoming` holds what arrived ahead of a gap and hands bytes
//! on once they are in order. Both are bounded by the window.

use std::collections::{BTreeMap, VecDeque};

/// Disjoint, non-adjacent ranges [start, end).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    pub fn insert(&mut self, mut start: u64, mut end: u64) {
        if start >= end {
            return;
        }
        let touching: Vec<(u64, u64)> = self.0.range(..=end).rev().take_while(|(_, e)| **e >= start).map(|(s, e)| (*s, *e)).collect();
        for (s, e) in touching {
            self.0.remove(&s);
            (start, end) = (start.min(s), end.max(e));
        }
        self.0.insert(start, end);
    }

    pub fn remove(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let overlapping: Vec<(u64, u64)> = self.0.range(..end).rev().take_while(|(_, e)| **e > start).map(|(s, e)| (*s, *e)).collect();
        for (s, e) in overlapping {
            self.0.remove(&s);
            if s < start {
                self.0.insert(s, start);
            }
            if e > end {
                self.0.insert(end, e);
            }
        }
    }

    pub fn first(&self) -> Option<(u64, u64)> {
        self.0.first_key_value().map(|(s, e)| (*s, *e))
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.0.iter().map(|(s, e)| (*s, *e))
    }

}

/// What a sender knows of a sequence of positions (a stream's bytes, a log's rows): below `floor` everything is
/// acknowledged; up to `end` each position is to send (`todo`: never sent, or lost), in flight, or acknowledged.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    floor: u64,
    end: u64,
    todo: Ranges,
    acked: Ranges,
}

impl Ledger {
    /// Positions up to `end` exist now: the new ones are to send.
    pub fn extend(&mut self, end: u64) {
        if end > self.end {
            self.todo.insert(self.end, end);
            self.end = end;
        }
    }

    pub fn floor(&self) -> u64 {
        self.floor
    }

    /// Ranges to send, in order.
    pub fn todo(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.todo.iter()
    }

    pub fn sent(&mut self, start: u64, end: u64) {
        self.todo.remove(start, end);
    }

    pub fn acked(&mut self, start: u64, end: u64) {
        let start = start.max(self.floor);
        self.todo.remove(start, end);
        self.acked.insert(start, end);
        if let Some((s, e)) = self.acked.first().filter(|(s, _)| *s <= self.floor) {
            self.acked.remove(s, e);
            self.floor = e;
        }
    }

    /// A range given up as lost goes back to be sent, minus what was acknowledged meanwhile.
    pub fn lost(&mut self, start: u64, end: u64) {
        let mut back = Ranges::default();
        back.insert(start.max(self.floor), end.min(self.end));
        for (s, e) in self.acked.iter() {
            back.remove(s, e);
        }
        for (s, e) in back.iter() {
            self.todo.insert(s, e);
        }
    }

}

/// The sending side of a byte stream: its bytes from the ledger's floor.
#[derive(Clone, Debug, Default)]
pub struct Outgoing {
    data: VecDeque<u8>,
    ledger: Ledger,
}

impl Outgoing {
    pub fn push(&mut self, bytes: &[u8]) {
        self.data.extend(bytes);
        self.ledger.extend(self.ledger.floor() + self.data.len() as u64);
    }

    /// Offset below which everything is acknowledged.
    pub fn floor(&self) -> u64 {
        self.ledger.floor()
    }

    pub fn pending(&self) -> usize { self.ledger.todo().map(|(s, e)| (e - s) as usize).sum() }

    /// Bytes to send below `limit` (the window's end): what `ranges` would give now.
    pub fn sendable(&self, limit: u64) -> usize { self.ledger.todo().map(|(s, e)| e.min(limit).saturating_sub(s) as usize).sum() }

    /// Every byte pushed was acknowledged (none to send, none in flight).
    pub fn idle(&self) -> bool { self.data.is_empty() }

    fn bytes(&self, start: u64, end: u64) -> Vec<u8> {
        let floor = self.ledger.floor();
        self.data.range((start - floor) as usize..(end - floor) as usize).copied().collect()
    }

    /// Ranges to send, in order, each at most `chunk` bytes, `total` bytes in all, none at or past `limit`.
    pub fn ranges(&self, chunk: usize, total: usize, limit: u64) -> Vec<(u64, Vec<u8>)> {
        let mut out = Vec::new();
        let mut left = total as u64;
        for (start, end) in self.ledger.todo() {
            let end = end.min(limit);
            let mut at = start;
            for _ in 0..(end.saturating_sub(start)).div_ceil(chunk.max(1) as u64) {
                if left == 0 || at >= end {
                    return out;
                }
                let stop = end.min(at + chunk as u64).min(at + left);
                out.push((at, self.bytes(at, stop)));
                left -= stop - at;
                at = stop;
            }
        }
        out
    }

    pub fn sent(&mut self, start: u64, end: u64) {
        self.ledger.sent(start, end);
    }

    pub fn acked(&mut self, start: u64, end: u64) {
        let before = self.ledger.floor();
        self.ledger.acked(start, end);
        self.data.drain(..(self.ledger.floor() - before) as usize);
    }

    pub fn lost(&mut self, start: u64, end: u64) {
        self.ledger.lost(start, end);
    }

}

/// Sparse pages bound memory by the window, independently of the number of gaps.
/// A datagram is acknowledged as a whole, so no byte accepted here may ever be evicted.
const PAGE: usize = 1024;

#[derive(Clone, Debug)]
struct Page {
    data: [u8; PAGE],
    present: [u64; PAGE / 64],
    count: usize,
}

impl Page {
    fn insert(&mut self, start: usize, bytes: &[u8]) {
        for (i, &byte) in (start..).zip(bytes) {
            let bit = 1 << (i % 64);
            if self.present[i / 64] & bit == 0 {
                self.present[i / 64] |= bit;
                self.data[i] = byte;
                self.count += 1;
            }
        }
    }

    fn drain(&mut self, start: usize, out: &mut Vec<u8>) {
        let mut end = start;
        while end < PAGE && self.present[end / 64] & (1 << (end % 64)) != 0 {
            self.present[end / 64] &= !(1 << (end % 64));
            end += 1;
        }
        self.count -= end - start;
        out.extend_from_slice(&self.data[start..end]);
    }
}

#[derive(Clone, Debug)]
pub struct Incoming {
    delivered: u64,
    held: BTreeMap<u64, Box<Page>>,
    window: u64,
}

impl Incoming {
    pub fn new(window: u64) -> Self {
        Self { delivered: 0, held: BTreeMap::new(), window }
    }

    pub fn delivered(&self) -> u64 { self.delivered }

    /// Charge the whole allocation, even for one byte in a sparse page.
    pub fn buffered(&self) -> usize {
        self.held.len() * std::mem::size_of::<Page>()
    }

    pub fn receive(&mut self, offset: u64, data: &[u8]) -> Vec<u8> {
        let mut at = offset.max(self.delivered);
        let end = offset.saturating_add(data.len() as u64).min(self.delivered.saturating_add(self.window));
        if at >= end { return Vec::new() }
        if at == self.delivered && self.held.is_empty() {
            self.delivered = end;
            return data[(at - offset) as usize..(end - offset) as usize].to_vec()
        }
        while at < end {
            let start = (at % PAGE as u64) as usize;
            let len = (PAGE - start).min((end - at) as usize);
            let page = self.held.entry(at / PAGE as u64).or_insert_with(|| Box::new(Page {
                data: [0; PAGE], present: [0; PAGE / 64], count: 0,
            }));
            let from = (at - offset) as usize;
            page.insert(start, &data[from..from + len]);
            at += len as u64;
        }
        let mut out = Vec::new();
        loop {
            let index = self.delivered / PAGE as u64;
            let Some(page) = self.held.get_mut(&index) else { break };
            let before = out.len();
            page.drain((self.delivered % PAGE as u64) as usize, &mut out);
            self.delivered += (out.len() - before) as u64;
            if page.count > 0 { break }
            self.held.remove(&index);
        }
        out
    }
}

#[cfg(test)]
#[path = "stream.test.rs"]
mod tests;
