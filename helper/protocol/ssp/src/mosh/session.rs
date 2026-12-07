//! mosh sessions without I/O. Input: received datagrams (with their source and ECN mark), local changes, the time;
//! output: datagrams to send, the next deadline, the peer's newest state, and connection facts. `Session` joins the
//! generic transport and synchronization with mosh's choices: AES-128-OCB as the `Aead`, zlib as the `Codec`, the
//! protobuf sync message with padding, and the constants; `Client` and `Server` add each role's rules.

use super::connect::Key;
use super::input::Input;
use super::item::Item;
use super::terminal::{Screen, Terminal};
use super::{DETACH, ECHO, HOP, MESSAGE, PADDING, TRANSPORT, message, sync as config};
use crate::aes::{Aes128, Unsupported};
use crate::ocb::Ocb;
use crate::datagram::Counts;
use crate::sync::{self, Engine, State, Status};
use crate::transport::{self, Refused, Role, Transport};
use crate::codec::Codec;
use crate::zlib::Zlib;
use std::collections::VecDeque;

/// Why a received datagram changed nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drop {
    Transport(transport::Drop),
    /// The message does not inflate, or inflates past 4 MiB.
    Inflate,
    /// Not a sync message, or a protocol version other than 2.
    Message,
    Version(u64),
    /// The diff does not apply to its base.
    Diff,
}

pub struct Session<L, R, A> {
    transport: Transport<A, Ocb<Aes128>>,
    engine: Engine<L, R>,
    role: Role,
    /// Padding randomness (SplitMix64). Padding is inside the ciphertext, so only its length shows.
    rng: u64,
    /// A server whose client was silent for 40 s right after a send: it sends nothing until the client is heard.
    detached: bool,
    /// Stopped with nobody to tell, or twice: over, without the shutdown exchange.
    stopped: bool,
}

impl<L: State, R: State, A: Clone> Session<L, R, A> {
    fn new(key: &Key, role: Role, local: L, remote: R, peer: Option<A>, now: u64, seed: u64) -> Result<Self, Unsupported> {
        Self::start(key, role, peer, seed, || Engine::new(config(role), local, remote, now))
    }

    #[cfg(feature = "observe")]
    fn observed(key: &Key, role: Role, local: L, remote: R, peer: Option<A>, now: u64, seed: u64,
        callback: impl for<'a> FnMut(sync::observe::Event<'a, L, R>) + 'static) -> Result<Self, Unsupported> {
        Self::start(key, role, peer, seed, || Engine::observed(config(role), local, remote, now, callback))
    }

    fn start(key: &Key, role: Role, peer: Option<A>, seed: u64, engine: impl FnOnce() -> Engine<L, R>) -> Result<Self, Unsupported> {
        let transport = Transport::new(Ocb::new(Aes128::new(&key.0)?, 16), role, TRANSPORT, peer);
        Ok(Self { transport, engine: engine(), role, rng: seed, detached: false, stopped: false })
    }

    /// Takes a datagram; returns the peer's new newest state number when it changed.
    fn receive(&mut self, now: u64, from: A, congested: bool, datagram: &[u8]) -> Result<Option<u64>, Drop> {
        let got = self.take(now, from, congested, datagram);
        // Every datagram is a wake-up for a shutdown, whatever it held.
        self.engine.wake(now);
        got
    }

    fn take(&mut self, now: u64, from: A, congested: bool, datagram: &[u8]) -> Result<Option<u64>, Drop> {
        let next = self.transport.link().counts().next;
        let got = self.transport.receive(now, from, congested, datagram);
        // Any fresh authenticated datagram re-attaches a detached server (spec 3.7).
        self.detached &= self.transport.link().counts().next == next;
        let Some(compressed) = got.map_err(Drop::Transport)? else { return Ok(None) };
        let mut data = Vec::new();
        Zlib.decompress(&compressed, MESSAGE, &mut data).map_err(|_| Drop::Inflate)?;
        let (m, _) = message::decode(&data).map_err(|e| match e {
            message::Bad::Malformed => Drop::Message,
            message::Bad::Version(v) => Drop::Version(v),
        })?;
        self.engine.receive(now, &m).map_err(|_| Drop::Diff)
    }

    /// Appends the datagrams due now. A server sends nothing before a client was heard, and nothing at all while
    /// detached (spec 3.7): no datagram, no sequence number, no new state. A message over 4 MiB before compression is
    /// refused rather than sent (spec 4.3).
    fn send(&mut self, now: u64, out: &mut Vec<Vec<u8>>) -> Result<(), Refused> {
        if self.absent() || self.stopped {
            // A timer wake-up all the same (a pending shutdown can run out).
            self.engine.wake(now);
            return Ok(());
        }
        let link = self.transport.link();
        let heard = link.heard();
        let Some(m) = self.engine.poll(now, link.srtt(), link.rto()) else { return Ok(()) };
        let len = (self.random() % (PADDING as u64 + 1)) as usize;
        let padding: Vec<u8> = (0..len).map(|_| self.random() as u8).collect();
        let (mut data, mut compressed) = (Vec::new(), Vec::new());
        message::encode(&m, &padding, &mut data);
        if data.len() > MESSAGE {
            return Err(Refused::Large);
        }
        Zlib.compress(&data, &mut compressed);
        self.transport.send(now, &compressed, out)?;
        // Right after a send: a client silent for 40 s detaches the server.
        self.detached = self.role == Role::Server && heard.is_none_or(|h| now.saturating_sub(h) > DETACH);
        Ok(())
    }

    fn random(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.rng ^ (self.rng >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A server with nobody to tell: no client heard yet, or detached (spec 3.7, 6.13).
    fn absent(&self) -> bool {
        self.transport.peer().is_none() || self.detached
    }

    /// When to call `send` next (None: nothing scheduled, e.g. a server that has not heard a client, or closed).
    /// With nobody to tell that is only when a pending shutdown gives up.
    pub fn deadline(&self, now: u64) -> Option<u64> {
        if self.absent() || self.stopped {
            return self.engine.give_up().filter(|_| self.status(now) == Status::Closing);
        }
        let link = self.transport.link();
        self.engine.deadline(now, link.srtt(), link.rto())
    }

    /// The application ended (or the user quit): the shutdown exchange starts and the local state is frozen (spec
    /// 6.11). A server with nobody to tell keeps it pending, sending nothing, until a client is heard or the shutdown
    /// time runs out (spec 6.13).
    pub fn shutdown(&mut self, now: u64) {
        self.engine.shutdown(now);
    }

    /// A stop request (a signal, a quit key, the end of input): like `shutdown`. A server ends at once, without the
    /// exchange, when there is nobody to tell or an exchange already runs (a second request); a client ignores further
    /// requests while its shutdown runs (spec 6.11, 6.13).
    pub fn stop(&mut self, now: u64) {
        self.stopped |= self.role == Role::Server && (self.absent() || self.engine.status(now) == Status::Closing);
        self.shutdown(now);
    }

    pub fn status(&self, now: u64) -> Status {
        if self.stopped { Status::Closed { clean: false } } else { self.engine.status(now) }
    }

    /// The largest datagram to send: `super::BUDGET` by address family (spec 3.8).
    pub fn budget(&mut self, budget: usize) {
        self.transport.budget(budget);
    }

    /// Smoothed round-trip time and retransmission timeout, ms.
    pub fn rtt(&self) -> (f64, u64) {
        (self.transport.link().srtt(), self.transport.link().rto())
    }

    /// When the peer was last heard: any fresh datagram.
    pub fn heard(&self) -> Option<u64> {
        self.transport.link().heard()
    }

    /// When the peer's newest state arrived (what the stock client's "last contact" counts).
    pub fn contact(&self) -> Option<u64> {
        self.engine.heard()
    }

    /// When the newest state the peer acknowledged was sent (what the stock client's "last reply" counts).
    pub fn reply(&self) -> Option<u64> {
        self.engine.success()
    }

    /// Datagrams received from the peer: total, late, highest sequence number + 1.
    pub fn counts(&self) -> Counts {
        self.transport.link().counts()
    }

    /// The peer's newest state number.
    pub fn number(&self) -> u64 {
        self.engine.remote().0
    }
}

/// The client role: talks to a stock `mosh-server` (spec 15.1).
pub struct Client<S> {
    session: Session<Input, Terminal<S>, ()>,
    /// When the current source port was chosen.
    socket: u64,
    /// Input not yet in the state: what would make a diff from the acknowledged state too large for one message.
    queue: VecDeque<Item>,
}

/// Bytes a sync message adds around its diff, at most: version, four numbers, the diff's header, padding.
const ENVELOPE: usize = 2 + 4 * 11 + 6 + 2 + PADDING;

impl<S: Screen> Client<S> {
    /// `screen`: the client's copy of the server's state 0, blank at the size the server starts with (its standard
    /// input's pty size, or 80x24 without one); `size`: the client's real size, its first event (spec 7.4). `seed`:
    /// randomness for padding.
    pub fn new(key: &Key, screen: S, size: (u16, u16), now: u64, seed: u64) -> Result<Self, Unsupported> {
        let session = Session::new(key, Role::Client, Input::default(), Terminal::new(screen), Some(()), now, seed)?;
        Ok(Self::start(session, size, now))
    }

    /// Like `new`, observing from state zero, including the initial resize and later queued input admission.
    #[cfg(feature = "observe")]
    pub fn observed(key: &Key, screen: S, size: (u16, u16), now: u64, seed: u64,
        callback: impl for<'a> FnMut(sync::observe::Event<'a, Input, Terminal<S>>) + 'static) -> Result<Self, Unsupported> {
        let session = Session::observed(key, Role::Client, Input::default(), Terminal::new(screen), Some(()), now, seed, callback)?;
        Ok(Self::start(session, size, now))
    }

    fn start(mut session: Session<Input, Terminal<S>, ()>, size: (u16, u16), now: u64) -> Self {
        session.engine.local_mut(now).resize(size.0, size.1);
        Self { session, socket: now, queue: VecDeque::new() }
    }

    pub fn keys(&mut self, now: u64, bytes: &[u8]) {
        self.queue.push_back(Item::Bytes(bytes.to_vec()));
        self.admit(now);
    }

    pub fn resize(&mut self, now: u64, cols: u16, rows: u16) {
        self.queue.push_back(Item::Resize(cols, rows));
        self.admit(now);
    }

    /// Moves queued input into the state while the state's diff from the acknowledged one fits in a message (never
    /// over 4 MiB before compression, spec 4.3); the rest waits for acknowledgments. Each piece is counted at its
    /// largest (a key run's three headers, a resize item and the run it may split).
    fn admit(&mut self, now: u64) {
        const HEADERS: usize = 16;
        let engine = &mut self.session.engine;
        let used = engine.local().size(engine.acked().len());
        let mut room = (MESSAGE - ENVELOPE).saturating_sub(used);
        while let Some(item) = self.queue.front_mut() {
            match item {
                Item::Bytes(b) => {
                    let n = b.len().min(room.saturating_sub(HEADERS));
                    if n > 0 {
                        engine.local_mut(now).keys(&b[..n]);
                        b.drain(..n);
                        room -= n + HEADERS;
                    }
                    if !b.is_empty() {
                        return;
                    }
                }
                &mut Item::Resize(cols, rows) if room >= HEADERS => {
                    engine.local_mut(now).resize(cols, rows);
                    room -= HEADERS;
                }
                Item::Resize(..) => return,
                Item::Echo(_) => {}
            }
            self.queue.pop_front();
        }
    }

    /// Takes a datagram from the server; true when the server's newest state changed.
    pub fn receive(&mut self, now: u64, congested: bool, datagram: &[u8]) -> Result<bool, Drop> {
        let got = self.session.receive(now, (), congested, datagram).map(|n| n.is_some());
        self.admit(now);
        got
    }

    /// Appends the datagrams due now. Returns true when the client should move to a new source port for later sends
    /// (spec 3.7: 10 s on the current port and 10 s without a round-trip success); keep receiving on older ones.
    pub fn send(&mut self, now: u64, out: &mut Vec<Vec<u8>>) -> Result<bool, Refused> {
        let before = out.len();
        self.session.send(now, out)?;
        let stale = |t: Option<u64>| t.is_none_or(|t| now.saturating_sub(t) > HOP);
        let hop = out.len() > before && now.saturating_sub(self.socket) > HOP && stale(self.session.reply());
        if hop {
            self.socket = now;
        }
        Ok(hop)
    }

    /// The newest server screen.
    pub fn screen(&self) -> &S {
        &self.session.engine.remote().1.screen
    }

    /// The newest echo acknowledgment: client states up to it have been processed by the server.
    pub fn echo(&self) -> u64 {
        self.session.engine.remote().1.echo
    }

    /// Number of the newest client state sent: input typed before a send is processed once `echo` reaches the number
    /// this returns after it (for local echo, spec 7.5), unless it waited for room (`waiting`).
    pub fn latest(&self) -> u64 {
        self.session.engine.newest()
    }

    /// Input is held back until earlier input is acknowledged (it would not fit in one message).
    pub fn waiting(&self) -> bool {
        !self.queue.is_empty()
    }
}

/// The server role: serves a stock `mosh-client` (spec 15.2).
pub struct Server<S, A> {
    session: Session<Terminal<S>, Input, A>,
    /// Client states that carried events and when they arrived, for the echo acknowledgment.
    pending: VecDeque<(u64, u64)>,
    /// Input events already handed out.
    seen: u64,
}

impl<S: Screen, A: Clone> Server<S, A> {
    /// `screen`: blank at the size the server starts with. `seed`: randomness for padding.
    pub fn new(key: &Key, screen: S, now: u64, seed: u64) -> Result<Self, Unsupported> {
        let session = Session::new(key, Role::Server, Terminal::unknown(screen), Input::default(), None, now, seed)?;
        Ok(Self::start(session))
    }

    /// Like `new`, observing pure engine operations from state zero.
    #[cfg(feature = "observe")]
    pub fn observed(key: &Key, screen: S, now: u64, seed: u64,
        callback: impl for<'a> FnMut(sync::observe::Event<'a, Terminal<S>, Input>) + 'static) -> Result<Self, Unsupported> {
        let session = Session::observed(key, Role::Server, Terminal::unknown(screen), Input::default(), None, now, seed, callback)?;
        Ok(Self::start(session))
    }

    fn start(session: Session<Terminal<S>, Input, A>) -> Self {
        Self { session, pending: VecDeque::new(), seen: 0 }
    }

    /// Takes a datagram from `from`; appends the input that arrived to `input`: key bytes (for the pty, through
    /// `Keys`) and resizes (spec 7.2). Apply them before the next `send`.
    pub fn receive(&mut self, now: u64, from: A, congested: bool, datagram: &[u8], input: &mut Vec<Item>) -> Result<(), Drop> {
        let Some(number) = self.session.receive(now, from, congested, datagram)? else { return Ok(()) };
        let state = self.session.engine.remote().1;
        let items = state.since(self.seen);
        self.seen = state.len();
        if !items.is_empty() {
            self.pending.push_back((number, now));
        }
        input.extend(items);
        Ok(())
    }

    /// The screen, to change it (an edit that leaves it as it was is not a change).
    pub fn screen(&mut self, now: u64) -> Edit<'_, S> {
        let mut edit = self.session.engine.local_mut(now);
        edit.touch();
        Edit(edit)
    }

    /// Appends the datagrams due now (for the client's address, `peer`).
    pub fn send(&mut self, now: u64, out: &mut Vec<Vec<u8>>) -> Result<(), Refused> {
        let mut echo = None;
        while let Some(&(number, _)) = self.pending.front().filter(|p| p.1 + ECHO <= now) {
            echo = Some(number);
            self.pending.pop_front();
        }
        // The state is frozen once shutdown started (spec 6.11).
        if let Some(n) = echo.filter(|_| self.session.status(now) == Status::Open) {
            self.session.engine.local_mut(now).touch().echo = n;
        }
        self.session.send(now, out)
    }

    /// When to call `send` next.
    pub fn deadline(&self, now: u64) -> Option<u64> {
        let due = self.session.deadline(now)?;
        Some(self.pending.front().map_or(due, |p| due.min(p.1 + ECHO)))
    }

    /// Where the client is: the source of its newest datagram.
    pub fn peer(&self) -> Option<&A> {
        self.session.transport.peer()
    }
}

/// A server's screen open for change (`Server::screen`).
pub struct Edit<'a, S: Screen>(sync::Edit<'a, Terminal<S>, Input>);

impl<S: Screen> std::ops::Deref for Edit<'_, S> {
    type Target = S;

    fn deref(&self) -> &S {
        &self.0.screen
    }
}

impl<S: Screen> std::ops::DerefMut for Edit<'_, S> {
    fn deref_mut(&mut self) -> &mut S {
        &mut self.0.screen
    }
}

impl<S, A> std::ops::Deref for Server<S, A> {
    type Target = Session<Terminal<S>, Input, A>;

    fn deref(&self) -> &Self::Target {
        &self.session
    }
}

impl<S, A> std::ops::DerefMut for Server<S, A> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.session
    }
}

impl<S> std::ops::Deref for Client<S> {
    type Target = Session<Input, Terminal<S>, ()>;

    fn deref(&self) -> &Self::Target {
        &self.session
    }
}

impl<S> std::ops::DerefMut for Client<S> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.session
    }
}

#[cfg(test)]
#[path = "session.test.rs"]
mod tests;
