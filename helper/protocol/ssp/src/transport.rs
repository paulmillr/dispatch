//! The generic outer layer (spec sections 3 and 4): opaque messages to encrypted datagrams and back. It knows nothing
//! of what the messages hold, whether or how they are compressed, or which AEAD encrypts them (`Aead`); every size,
//! timer and limit is a `Config` field (mosh mode sets stock mosh's values, other users their own).

use crate::datagram::{Aead, Exhausted, Link};
use crate::fragment::{self, Assembler, Fragment};

/// The two ends: the client sends with direction bit 0, the server with direction bit 1 and follows the client's
/// address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Client,
    Server,
}

/// Every constant of the outer layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Width of each of the two timestamps in a datagram, in bytes (1 to 8).
    pub stamp: usize,
    /// Largest datagram to send (whole UDP payload); also changeable with `Transport::budget`.
    pub budget: usize,
    /// Larger received datagrams are dropped.
    pub receive: usize,
    /// Partial messages reassembled at once.
    pub slots: usize,
    /// Largest message accepted from the peer, in bytes as sent (e.g. compressed).
    pub message: usize,
    /// Round-trip estimate before the first sample, ms (its variation starts at half of it).
    pub srtt: u64,
    /// Bounds of the retransmission timeout, ms.
    pub rto: (u64, u64),
    /// Round-trip samples at or above this are ignored, ms.
    pub sample: u64,
    /// A peer timestamp is echoed only if it arrived less than this long ago, ms.
    pub fresh: u64,
    /// Subtracted from a timestamp before echoing it when its datagram arrived congestion-marked, ms.
    pub congestion: u64,
    /// The session ends before the 16-byte plaintext blocks this side encrypts under the key reach this.
    pub blocks: u64,
}

/// Why a received datagram was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drop {
    /// Shorter than a datagram can be or longer than `Config::receive`.
    Size,
    /// Carries our own direction bit: one of our datagrams reflected back.
    Direction,
    /// Fails authentication.
    Auth,
    /// Authentic, but not a valid fragment, or inconsistent with pieces held (that partial message is dropped).
    Fragment,
}

/// Why a message could not be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The key's block budget is used up: the session must end.
    Exhausted,
    /// The message is larger than the peer accepts (mosh: 4 MiB before compression) or than the fragment format can
    /// number; nothing was sent.
    Large,
}

pub struct Transport<A, E> {
    link: Link<E>,
    role: Role,
    assembler: Assembler,
    id: u64,
    budget: usize,
    peer: Option<A>,
}

impl<A: Clone, E: Aead> Transport<A, E> {
    /// `peer`: where to send (the client knows the server's address; a server learns the client's).
    pub fn new(aead: E, role: Role, config: Config, peer: Option<A>) -> Self {
        let link = Link::new(aead, role, config);
        Self { link, role, assembler: Assembler::new(config.slots, config.message), id: 0, budget: config.budget, peer }
    }

    /// Splits `message` into datagrams (appended to `out`), all but the last filling the budget.
    pub fn send(&mut self, now: u64, message: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(), Refused> {
        let size = self.budget.saturating_sub(self.link.overhead() + fragment::HEADER).max(1);
        let pieces = fragment::split(self.id + 1, message, size).ok_or(Refused::Large)?;
        self.id += 1;
        let mut payload = Vec::with_capacity(size + fragment::HEADER);
        for piece in pieces {
            payload.clear();
            piece.encode(&mut payload);
            let mut datagram = Vec::with_capacity(payload.len() + self.link.overhead());
            self.link.seal(now, &payload, &mut datagram).map_err(|Exhausted| Refused::Exhausted)?;
            out.push(datagram);
        }
        Ok(())
    }

    /// Takes a datagram from `from`; returns a message once all its pieces are in. A fresh datagram moves a server's
    /// peer address to `from`. `congested`: the datagram arrived with an ECN congestion mark.
    pub fn receive(&mut self, now: u64, from: A, congested: bool, datagram: &[u8]) -> Result<Option<Vec<u8>>, Drop> {
        let (opened, payload) = self.link.open(now, congested, datagram)?;
        if opened.fresh && self.role == Role::Server {
            self.peer = Some(from);
        }
        let piece = Fragment::decode(payload).ok_or(Drop::Fragment)?;
        self.assembler.add(piece).map_err(|_| Drop::Fragment)
    }

    pub fn link(&self) -> &Link<E> {
        &self.link
    }

    pub fn peer(&self) -> Option<&A> {
        self.peer.as_ref()
    }

    /// Changes the largest datagram to send (for mosh: once the address family is known, or after "message too long").
    pub fn budget(&mut self, budget: usize) {
        self.budget = budget;
    }
}

#[cfg(test)]
#[path = "transport.test.rs"]
mod tests;
