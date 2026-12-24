//! Fragments (generic outer layer, spec section 4): a message split into pieces of one datagram each. Header: message
//! id (u64), then a u16 holding the last-piece flag (bit 15) and the piece index (bits 0..14), big-endian. The
//! `Assembler` keeps several partial messages at once (`slots`), so pieces of successive messages arriving interleaved
//! do not wipe each other out.

/// Fragment header size.
pub const HEADER: usize = 10;
/// Pieces per message the index can number.
pub const PIECES: usize = 1 << 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fragment<'a> {
    pub id: u64,
    pub index: u16,
    pub last: bool,
    pub data: &'a [u8],
}

impl<'a> Fragment<'a> {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.id.to_be_bytes());
        out.extend((u16::from(self.last) << 15 | self.index).to_be_bytes());
        out.extend(self.data);
    }

    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (head, data) = bytes.split_at_checked(HEADER)?;
        let flags = u16::from_be_bytes([head[8], head[9]]);
        Some(Self { id: u64::from_be_bytes(head[..8].try_into().unwrap()), index: flags & 0x7fff, last: flags >> 15 == 1, data })
    }
}

/// The pieces of message `id`: all but the last exactly `size` bytes (at least 1); an empty message is one empty
/// piece. None if it would need more than `PIECES` pieces.
pub fn split(id: u64, message: &[u8], size: usize) -> Option<impl Iterator<Item = Fragment<'_>>> {
    let count = message.len().div_ceil(size).max(1);
    (count <= PIECES).then(|| {
        (0..count).map(move |i| Fragment {
            id,
            index: i as u16,
            last: i + 1 == count,
            data: &message[(i * size).min(message.len())..((i + 1) * size).min(message.len())],
        })
    })
}

/// Partial messages of several ids at once.
pub struct Assembler {
    slots: usize,
    limit: usize,
    partial: Vec<Partial>,
}

struct Partial {
    id: u64,
    /// Received pieces, sorted by index.
    pieces: std::collections::BTreeMap<u16, Vec<u8>>,
    last: Option<u16>,
    size: usize,
}

/// A fragment contradicts the pieces already held for its message (or makes it larger than the limit); the partial
/// message is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inconsistent;

impl Assembler {
    /// `slots`: partial messages kept at once (at least 1); `limit`: largest message accepted, in bytes.
    pub fn new(slots: usize, limit: usize) -> Self {
        Self { slots: slots.max(1), limit, partial: Vec::new() }
    }

    /// Adds a piece; returns the whole message once its last piece and all before it are in. A piece of a message not
    /// held starts it, older or newer (as in stock, spec 4.3); with every slot taken, the partial message touched
    /// longest ago makes room, so one slot behaves exactly like a stock receiver and more slots complete a superset.
    /// A message can complete more than once (a duplicated datagram of a one-piece message): the layers above treat
    /// messages as values.
    pub fn add(&mut self, f: Fragment) -> Result<Option<Vec<u8>>, Inconsistent> {
        if !f.last && f.data.is_empty() { return Err(Inconsistent); }
        // `partial` is ordered by last touch: the one in hand goes back to the end, the front makes room.
        let mut p = match self.partial.iter().position(|p| p.id == f.id) {
            Some(at) => self.partial.remove(at),
            None => {
                if self.partial.len() == self.slots {
                    self.partial.remove(0);
                }
                Partial { id: f.id, pieces: Default::default(), last: None, size: 0 }
            }
        };
        // Held indexes never pass the last piece: a later last piece with a higher index moves the end.
        let held = p.pieces.get(&f.index);
        let conflict = held.is_some_and(|data| data != f.data)
            || (f.last && p.pieces.last_key_value().is_some_and(|(i, _)| *i > f.index))
            || (!f.last && p.last.is_some_and(|last| f.index > last))
            || (held.is_none() && f.data.len() > self.limit - p.size);
        if conflict {
            return Err(Inconsistent);
        }
        if held.is_none() {
            p.pieces.insert(f.index, f.data.to_vec());
            p.size += f.data.len();
        }
        if f.last {
            p.last = Some(f.index);
        }
        if p.last.is_none_or(|last| p.pieces.len() != usize::from(last) + 1) {
            self.partial.push(p);
            return Ok(None);
        }
        Ok(Some(p.pieces.into_values().flatten().collect()))
    }
}

#[cfg(test)]
#[path = "fragment.test.rs"]
mod tests;
