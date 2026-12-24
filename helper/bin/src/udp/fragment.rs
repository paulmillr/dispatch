//! An oversized notification keeps its own number, byte offsets and deadline.
//! Abandoning it never makes a hole in a command stream. The resend floor
//! retires unfinished messages when their sender expires or replaces them.
use super::*;
use crate::surface::{self, Stream as Key};

struct Sending {
    key: Option<Key>,
    deadline: Option<u64>,
    size: u64,
    bytes: Outgoing,
}

struct Receiving {
    deadline: u64,
    size: u64,
    incoming: Incoming,
    data: Vec<u8>,
}

impl Receiving {
    fn storage(&self) -> usize { self.incoming.buffered() + self.data.len() }
}

#[derive(Default)]
pub(super) struct Fragments {
    /// Keep the original ONCE encoding until there is a partial message to retire.
    pub sent_any: bool,
    sending: BTreeMap<u64, Sending>,
    receiving: BTreeMap<u64, Receiving>,
}

pub(super) fn key(envelope: &Envelope) -> Option<Key> {
    surface::once(envelope).map(|(key, _)| key).or_else(|| {
        surface::stream(envelope).filter(|s| surface::whole((s.1, s.2)))
    })
}

impl Fragments {
    pub fn first(&self) -> Option<u64> { self.sending.keys().next().copied() }
    pub fn pending(&self) -> usize { self.sending.values().map(|s| s.bytes.pending()).sum() }
    pub fn ready(&self) -> bool {
        self.sending.values().any(|s| s.bytes.sendable(s.bytes.floor() + WINDOW) > 0)
    }

    pub fn replace(&mut self, key: &Key) {
        self.sending.retain(|_, s| s.key.as_ref() != Some(key));
    }

    pub fn push(&mut self, number: u64, envelope: Envelope, deadline: Option<u64>) {
        let mut data = Vec::new();
        envelope.write(&mut data);
        let mut bytes = Outgoing::default();
        bytes.push(&data);
        self.sending.insert(number, Sending { key: key(&envelope), deadline, size: data.len() as u64, bytes });
    }

    pub fn expire(&mut self, now: u64) -> u64 {
        let before = self.sending.len();
        self.sending.retain(|_, s| s.deadline.is_none_or(|d| d >= now));
        (before - self.sending.len()) as u64
    }

    pub fn offer(&self, now: u64, floor: u64, budget: usize, candidates: &mut Vec<Candidate>) {
        for (&number, s) in &self.sending {
            let Some((start, bytes)) = s.bytes.ranges(budget / 2, budget / 2, s.bytes.floor() + WINDOW).pop() else { continue };
            let end = start + bytes.len() as u64;
            let mut data = Vec::new();
            // Zero means no expiry. A receiver uses its own clock and never
            // extends the first fragment's remaining lifetime on a retry.
            let life = s.deadline.map_or(0, |d| d.saturating_sub(now).saturating_add(1));
            for value in [floor, start, s.size, life] { messages::wire::varint(&mut data, value); }
            data.extend(bytes);
            let frame = Frame::Stream(frame::Stream { object: 0, kind: FRAGMENT, offset: number, data });
            candidates.push(Candidate::new(frame, Some(Item::Fragment { number, start, end }), PACED));
            break;
        }
    }

    pub fn sent(&mut self, number: u64, start: u64, end: u64) {
        self.sent_any = true;
        if let Some(s) = self.sending.get_mut(&number) { s.bytes.sent(start, end) }
    }

    pub fn settle(&mut self, number: u64, start: u64, end: u64, delivered: bool) {
        let Some(s) = self.sending.get_mut(&number) else { return };
        if delivered {
            s.bytes.acked(start, end);
            if s.bytes.idle() { self.sending.remove(&number); }
        } else {
            s.bytes.lost(start, end);
        }
    }

    pub fn retire(&mut self, floor: u64) { self.receiving.retain(|&id, _| id >= floor); }

    pub fn deadline(&self) -> Option<u64> {
        self.receiving.values().map(|r| r.deadline).chain(self.sending.values().filter_map(|s| s.deadline))
            .min().and_then(|d| d.checked_add(1))
    }

    pub fn expire_incoming(&mut self, now: u64, taken: &mut BTreeSet<u64>) {
        self.receiving.retain(|&id, r| {
            if r.deadline >= now { return true }
            taken.insert(id);
            false
        });
    }

    pub fn receive(&mut self, now: u64, number: u64, mut c: messages::wire::Cursor<'_>) -> io::Result<Option<Envelope>> {
        let (Some(start), Some(size), Some(life)) = (c.varint(), c.varint(), c.varint()) else { return Ok(None) };
        let bytes = c.rest();
        if bytes.is_empty() || size > surface::LIMIT || start.saturating_add(bytes.len() as u64) > size {
            return Ok(None)
        }
        let deadline = if life == 0 { u64::MAX } else { now.saturating_add(life - 1) };
        let r = self.receiving.entry(number).or_insert_with(|| Receiving {
            deadline, size, incoming: Incoming::new(WINDOW), data: Vec::new(),
        });
        if r.size != size { return Ok(None) }
        r.deadline = r.deadline.min(deadline);
        r.data.extend(r.incoming.receive(start, bytes));
        if r.data.len() as u64 == size {
            let done = self.receiving.remove(&number).unwrap();
            return Ok(Envelope::decode(&done.data).filter(|e| matches!(e, Envelope::Notify(_))))
        }
        if self.receiving.len() > TAKEN_LIMIT || self.receiving.values().map(Receiving::storage).sum::<usize>() > INCOMING_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "notification reassembly limit exceeded"))
        }
        Ok(None)
    }
}
