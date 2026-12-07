//! Frames: the messages a packet carries, generated from `messages/<version>.json` (helper/protocol/codegen), and the field
//! primitives they are made of. A frame is its type (u8), its size (varint), its fields; a body is frames back to
//! back. Decoding never panics: anything malformed is None.

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub fn varint(out: &mut Vec<u8>, value: &u64) {
    let mut v = *value;
    for _ in 0..10 {
        if v < 0x80 {
            break;
        }
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn u8(out: &mut Vec<u8>, value: &u8) {
    out.push(*value);
}

pub fn u16(out: &mut Vec<u8>, value: &u16) {
    out.extend(value.to_be_bytes());
}

pub fn bytes(out: &mut Vec<u8>, value: &Vec<u8>) {
    varint(out, &(value.len() as u64));
    out.extend(value);
}

pub fn bool(out: &mut Vec<u8>, value: &bool) {
    out.push(u8::from(*value));
}

pub fn string(out: &mut Vec<u8>, value: &String) {
    varint(out, &(value.len() as u64));
    out.extend(value.as_bytes());
}

/// Inserts the varint size of everything after `at`, at `at`.
pub fn sized(out: &mut Vec<u8>, at: usize) {
    let mut size = Vec::with_capacity(2);
    varint(&mut size, &((out.len() - at) as u64));
    out.splice(at..at, size);
}

pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    /// How deep in nested messages (bounded: malformed input must not exhaust the stack).
    depth: u32,
}

/// Nested messages deeper than this are malformed.
const DEPTH: u32 = 32;

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0, depth: 0 }
    }

    /// Bytes not read yet.
    pub fn left(&self) -> usize {
        self.data.len() - self.at
    }

    /// A reader over the next `n` bytes (a nested message), one level deeper.
    pub fn nested(&mut self, n: usize) -> Option<Reader<'a>> {
        let depth = self.depth + 1;
        let data = self.take(n).filter(|_| depth <= DEPTH)?;
        Some(Reader { data, at: 0, depth })
    }

    pub fn more(&self) -> bool {
        self.at < self.data.len()
    }

    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|end| *end <= self.data.len())?;
        let out = &self.data[self.at..end];
        self.at = end;
        Some(out)
    }

    /// Everything not read yet.
    pub fn rest(&mut self) -> &'a [u8] {
        let out = &self.data[self.at..];
        self.at = self.data.len();
        out
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    pub fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7f).checked_shl(shift).filter(|v| v >> shift == u64::from(byte & 0x7f))?;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    pub fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = usize::try_from(self.varint()?).ok()?;
        self.take(n).map(<[u8]>::to_vec)
    }

    pub fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    pub fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?).ok()
    }
}

/// Each frame of a body: a known one, or the type of one this version does not know (its bytes skipped). None ends
/// the body early: it is malformed past that point.
pub fn frames(body: &[u8]) -> impl Iterator<Item = Option<Result<Frame, u8>>> + '_ {
    let mut r = Reader::new(body);
    let mut broken = false;
    std::iter::from_fn(move || {
        if broken || !r.more() {
            return None;
        }
        let next = (|| {
            let kind = r.u8()?;
            let size = usize::try_from(r.varint()?).ok()?;
            let fields = r.take(size)?;
            if !Frame::known(kind) {
                return Some(Err(kind));
            }
            Frame::decode(kind, fields).map(Ok)
        })();
        broken = next.is_none();
        Some(next)
    })
}
