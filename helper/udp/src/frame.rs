//! Frames: the messages a packet carries (`Ack`, `Stream`, `Ping`, `Bye`), and the field primitives they are made of.
//! A frame is its type (u8), its size (varint), its fields; a body is frames back to back. Decoding never panics:
//! anything malformed is None.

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

fn bytes(out: &mut Vec<u8>, value: &[u8]) {
    varint(out, &(value.len() as u64));
    out.extend(value);
}

/// Inserts the varint size of everything after `at`, at `at`.
fn sized(out: &mut Vec<u8>, at: usize) {
    let mut size = Vec::with_capacity(2);
    varint(&mut size, &((out.len() - at) as u64));
    out.splice(at..at, size);
}

pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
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
}

/// Datagram sequence numbers received: the largest, and the set below it (set.rs); how long (ms) the largest waited
/// for this ack (the sender takes it off its round trip, as QUIC does).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ack {
    pub largest: u64,
    pub set: Vec<u8>,
    pub delay: u64,
}

impl Ack {
    pub const TYPE: u8 = 1;
    pub fn put(&self, out: &mut Vec<u8>) {
        varint(out, &self.largest);
        bytes(out, &self.set);
        varint(out, &self.delay);
    }
    pub fn take(r: &mut Reader) -> Option<Self> {
        let mut v = Self::default();
        if r.more() { v.largest = r.varint()?; }
        if r.more() { v.set = r.bytes()?; }
        if r.more() { v.delay = r.varint()?; }
        Some(v)
    }
}

/// Stream bytes at an offset (kind 0 typed input, 3 a transfer).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stream {
    pub object: u16,
    pub kind: u8,
    pub offset: u64,
    pub data: Vec<u8>,
}

impl Stream {
    pub const TYPE: u8 = 5;
    pub fn put(&self, out: &mut Vec<u8>) {
        out.extend(self.object.to_be_bytes());
        out.push(self.kind);
        varint(out, &self.offset);
        bytes(out, &self.data);
    }
    pub fn take(r: &mut Reader) -> Option<Self> {
        let mut v = Self::default();
        if r.more() { v.object = r.u16()?; }
        if r.more() { v.kind = r.u8()?; }
        if r.more() { v.offset = r.varint()?; }
        if r.more() { v.data = r.bytes()?; }
        Some(v)
    }
}

/// Asks for an ack (probes, heartbeats).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ping {}

impl Ping {
    pub const TYPE: u8 = 8;
    pub fn put(&self, _out: &mut Vec<u8>) {}
    pub fn take(_r: &mut Reader) -> Option<Self> { Some(Self {}) }
}

/// The session ends: 0 the program exited, 1 the viewer quit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bye {
    pub reason: u8,
}

impl Bye {
    pub const TYPE: u8 = 9;
    pub fn put(&self, out: &mut Vec<u8>) { out.push(self.reason); }
    pub fn take(r: &mut Reader) -> Option<Self> {
        let mut v = Self::default();
        if r.more() { v.reason = r.u8()?; }
        Some(v)
    }
}

/// Every frame this version knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Ack(Ack),
    Stream(Stream),
    Ping(Ping),
    Bye(Bye),
}

impl Frame {
    /// Appends type, size and fields.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let (kind, at) = (self.kind(), out.len());
        out.push(kind);
        match self {
            Frame::Ack(f) => f.put(out),
            Frame::Stream(f) => f.put(out),
            Frame::Ping(f) => f.put(out),
            Frame::Bye(f) => f.put(out),
        }
        sized(out, at + 1);
    }

    pub fn kind(&self) -> u8 {
        match self {
            Frame::Ack(_) => Ack::TYPE,
            Frame::Stream(_) => Stream::TYPE,
            Frame::Ping(_) => Ping::TYPE,
            Frame::Bye(_) => Bye::TYPE,
        }
    }

    /// Whether receiving it asks for an ack (everything but acknowledgments).
    pub fn eliciting(&self) -> bool {
        !matches!(self, Frame::Ack(_))
    }

    /// Whether this version defines frame type `kind`.
    pub fn known(kind: u8) -> bool {
        matches!(kind, Ack::TYPE | Stream::TYPE | Ping::TYPE | Bye::TYPE)
    }

    /// A known frame from its type and its fields' bytes; None for an unknown type or malformed fields.
    pub fn decode(kind: u8, fields: &[u8]) -> Option<Frame> {
        let r = &mut Reader::new(fields);
        match kind {
            Ack::TYPE => Ack::take(r).map(Frame::Ack),
            Stream::TYPE => Stream::take(r).map(Frame::Stream),
            Ping::TYPE => Ping::take(r).map(Frame::Ping),
            Bye::TYPE => Bye::take(r).map(Frame::Bye),
            _ => None,
        }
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
