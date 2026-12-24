//! Datagrams (generic outer layer, spec section 3). Layout: an 8-byte header (direction bit, then a 63-bit sequence
//! number, big-endian), the ciphertext, the AEAD's tag. Plaintext: timestamp, timestamp reply (each `Config::stamp`
//! bytes, big-endian; all ones means none), payload. The encryption is any `Aead` (mosh mode: AES-128-OCB). `Link`
//! holds one side's state: sequence numbers, the in-order test, the timestamp echo and the round-trip estimate. Every
//! mosh constant here is a `Config` field.

use crate::aes::{Block, Cipher};
use crate::ocb::Ocb;
use crate::transport::{Config, Drop, Role};

/// Authenticated encryption of datagrams. Each datagram is sealed under a nonce the AEAD derives from the datagram's
/// 64-bit header (direction bit and sequence number, unique per key), with no associated data. The datagram layer
/// only sees the tag size: an AEAD with another nonce (XChaCha20-Poly1305's 24 bytes) or tag fits unchanged.
pub trait Aead {
    /// Bytes of the tag after each datagram's ciphertext.
    fn tag(&self) -> usize;
    /// Encrypts `data` in place; writes the tag (`tag()` bytes) into `tag`.
    fn seal(&self, nonce: u64, data: &mut [u8], tag: &mut [u8]);
    /// Decrypts `data` in place; false (and `data` garbage) when `tag` does not authenticate.
    fn open(&self, nonce: u64, data: &mut [u8], tag: &[u8]) -> bool;
}

/// OCB with a 12-byte nonce: 4 zero bytes, then the header (mosh, spec 3.2).
impl<C: Cipher> Aead for Ocb<C> {
    fn tag(&self) -> usize {
        Ocb::tag(self)
    }

    fn seal(&self, nonce: u64, data: &mut [u8], tag: &mut [u8]) {
        let full: Block = Ocb::seal(self, &twelve(nonce), &[], data);
        tag.copy_from_slice(&full[..tag.len()]);
    }

    fn open(&self, nonce: u64, data: &mut [u8], tag: &[u8]) -> bool {
        Ocb::open(self, &twelve(nonce), &[], data, tag)
    }
}

fn twelve(header: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&header.to_be_bytes());
    n
}

/// One datagram's fields; `encode` and `decode` are each other's inverse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Datagram<'a> {
    /// The sender.
    pub from: Role,
    pub seq: u64,
    pub stamp: u64,
    pub reply: u64,
    pub payload: &'a [u8],
}

impl Datagram<'_> {
    /// Appends the encrypted datagram. `stamp` is the timestamp width in bytes.
    pub fn encode(&self, aead: &impl Aead, stamp: usize, out: &mut Vec<u8>) {
        let header = ((self.from == Role::Server) as u64) << 63 | self.seq;
        out.extend(header.to_be_bytes());
        let start = out.len();
        out.extend(&self.stamp.to_be_bytes()[8 - stamp..]);
        out.extend(&self.reply.to_be_bytes()[8 - stamp..]);
        out.extend(self.payload);
        let end = out.len();
        out.resize(end + aead.tag(), 0);
        let (data, tag) = out[start..].split_at_mut(end - start);
        aead.seal(header, data, tag);
    }
}

/// Decrypts `data` into `plain` (reused buffer) and splits it into fields.
pub fn decode<'a>(aead: &impl Aead, stamp: usize, data: &[u8], plain: &'a mut Vec<u8>) -> Result<Datagram<'a>, Drop> {
    if data.len() < 8 + 2 * stamp + aead.tag() {
        return Err(Drop::Size);
    }
    let header = u64::from_be_bytes(data[..8].try_into().unwrap());
    let (body, tag) = data[8..].split_at(data.len() - 8 - aead.tag());
    plain.clear();
    plain.extend_from_slice(body);
    if !aead.open(header, plain, tag) {
        return Err(Drop::Auth);
    }
    let number = |b: &[u8]| b.iter().fold(0u64, |v, &x| v << 8 | u64::from(x));
    Ok(Datagram {
        from: if header >> 63 == 1 { Role::Server } else { Role::Client },
        seq: header & (u64::MAX >> 1),
        stamp: number(&plain[..stamp]),
        reply: number(&plain[stamp..2 * stamp]),
        payload: &plain[2 * stamp..],
    })
}

/// What `Link::open` learned from an authenticated datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened {
    pub seq: u64,
    /// Newer than every datagram accepted before (late and duplicate ones are not).
    pub fresh: bool,
}

/// Datagram counts for the peer's direction: authenticated ones, the late or duplicate ones among them, and the
/// highest sequence number plus one (so `1 - (received - late) / next` estimates the loss).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub received: u64,
    pub late: u64,
    pub next: u64,
}

/// One side of a datagram exchange.
pub struct Link<E> {
    aead: E,
    role: Role,
    config: Config,
    seq: u64,
    blocks: u64,
    /// The peer's last fresh timestamp (already penalized for congestion) and when it arrived.
    held: Option<(u64, u64)>,
    /// Smoothed round-trip time and its variation, in ms; None before the first sample.
    rtt: Option<(f64, f64)>,
    sampled: Option<u64>,
    heard: Option<u64>,
    counts: Counts,
    plain: Vec<u8>,
}

impl<E: Aead> Link<E> {
    pub fn new(aead: E, role: Role, config: Config) -> Self {
        Self { aead, role, config, seq: 0, blocks: 0, held: None, rtt: None, sampled: None, heard: None, counts: Counts::default(), plain: Vec::new() }
    }

    fn none(&self) -> u64 {
        u64::MAX >> (64 - 8 * self.config.stamp)
    }

    fn clock(&self, now: u64) -> u64 {
        now & self.none()
    }

    /// Encrypts the next datagram carrying `payload` and appends it to `out`. Each datagram uses ceil(plaintext / 16)
    /// of the key's block budget (`Config::blocks`); `Err` from the first datagram that would reach it on: the session
    /// must end.
    pub fn seal(&mut self, now: u64, payload: &[u8], out: &mut Vec<u8>) -> Result<(), Exhausted> {
        let blocks = (2 * self.config.stamp + payload.len()).div_ceil(16) as u64;
        if self.blocks + blocks >= self.config.blocks {
            // Final: no smaller datagram may slip in afterwards.
            self.blocks = self.config.blocks;
            return Err(Exhausted);
        }
        self.blocks += blocks;
        let none = self.none();
        // A value that happens to equal the "none" marker goes out as 0.
        let value = |v: u64| if v == none { 0 } else { v };
        let reply = match self.held.take() {
            Some((stamp, at)) if now.saturating_sub(at) < self.config.fresh => value(stamp.wrapping_add(now.saturating_sub(at)) & none),
            _ => none,
        };
        let datagram = Datagram { from: self.role, seq: self.seq, stamp: value(self.clock(now)), reply, payload };
        datagram.encode(&self.aead, self.config.stamp, out);
        self.seq += 1;
        Ok(())
    }

    /// Authenticates and decrypts a received datagram. A fresh one (newer than all before) updates the timestamp to
    /// echo, the round-trip estimate and `heard`; a late or duplicate one is still returned (the layers above make it
    /// harmless) but changes nothing here. `congested`: the datagram arrived with an ECN congestion mark.
    pub fn open(&mut self, now: u64, congested: bool, data: &[u8]) -> Result<(Opened, &[u8]), Drop> {
        if data.len() > self.config.receive {
            return Err(Drop::Size);
        }
        // The direction bit is the first bit: drop our own datagrams reflected back before decrypting them.
        if data.first().is_some_and(|b| (b >> 7 == 1) == (self.role == Role::Server)) {
            return Err(Drop::Direction);
        }
        let mut plain = std::mem::take(&mut self.plain);
        let datagram = decode(&self.aead, self.config.stamp, data, &mut plain);
        let result = datagram.map(|d| self.accept(now, congested, d));
        self.plain = plain;
        let opened = result?;
        Ok((opened, &self.plain[2 * self.config.stamp..]))
    }

    fn accept(&mut self, now: u64, congested: bool, d: Datagram) -> Opened {
        let fresh = d.seq >= self.counts.next;
        self.counts.received += 1;
        if !fresh {
            self.counts.late += 1;
            return Opened { seq: d.seq, fresh };
        }
        self.counts.next = d.seq + 1;
        self.heard = Some(now);
        let none = self.none();
        if d.stamp != none {
            let penalty = if congested { self.config.congestion } else { 0 };
            self.held = Some((d.stamp.wrapping_sub(penalty) & none, now));
        }
        if d.reply != none {
            let sample = self.clock(now).wrapping_sub(d.reply) & none;
            if sample < self.config.sample {
                self.sample(sample as f64);
                self.sampled = Some(now);
            }
        }
        Opened { seq: d.seq, fresh }
    }

    /// RFC 6298's estimator with RFC 6298's gains.
    fn sample(&mut self, r: f64) {
        self.rtt = Some(match self.rtt {
            None => (r, r / 2.0),
            Some((srtt, var)) => (0.875 * srtt + 0.125 * r, 0.75 * var + 0.25 * (srtt - r).abs()),
        });
    }

    /// Smoothed round-trip time in ms (`Config::srtt` before any sample).
    pub fn srtt(&self) -> f64 {
        self.rtt.map_or(self.config.srtt as f64, |r| r.0)
    }

    /// The measured RTT and when it was sampled; absent before an authentic timestamp echo.
    pub fn measured(&self) -> Option<(f64, u64)> { self.rtt.map(|(rtt, _)| (rtt, self.sampled.expect("a measured RTT has its sample time"))) }

    /// Retransmission timeout in ms: SRTT + 4 RTTVAR rounded up, within `Config::rto`.
    pub fn rto(&self) -> u64 {
        let (srtt, var) = self.rtt.unwrap_or((self.config.srtt as f64, self.config.srtt as f64 / 2.0));
        ((srtt + 4.0 * var).ceil() as u64).clamp(self.config.rto.0, self.config.rto.1)
    }

    /// When the last fresh datagram arrived.
    pub fn heard(&self) -> Option<u64> {
        self.heard
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Bytes a datagram adds around its payload.
    pub fn overhead(&self) -> usize {
        8 + 2 * self.config.stamp + self.aead.tag()
    }
}

/// The key's block budget is used up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exhausted;

#[cfg(test)]
#[path = "datagram.test.rs"]
mod tests;
