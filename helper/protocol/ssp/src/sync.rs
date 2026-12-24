//! State synchronization (generic, spec section 6). Each side numbers the states it sends; the peer acknowledges the
//! newest it holds; a diff starts from a state the peer still holds, so any message may be lost, duplicated or arrive
//! late. One `Engine` holds both flows: our states (sent list, timers, shutdown) and the peer's (held states). It never
//! sees bytes on the wire: messages are `Message` values; how they are encoded is the mode's business. Every timer
//! value and cap is a `Config` field.

#[cfg(feature = "observe")]
pub mod observe;

/// A value one side synchronizes to the other.
pub trait State: Clone + PartialEq {
    /// Appends the bytes that turn `base` into `self`; nothing when they are equal.
    fn diff(&self, base: &Self, out: &mut Vec<u8>);
    /// Applies a non-empty diff the peer's `diff` produced (an empty one means no change and is not passed).
    fn apply(&mut self, diff: &[u8]) -> Result<(), Invalid>;
    /// Called on the oldest state still in use: nothing older will be diffed against or applied to again.
    fn floor(&self) {}
}

/// A diff that does not apply to its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

/// The state number announcing shutdown.
pub const SHUTDOWN: u64 = u64::MAX;

/// A sync message (spec 5, without mosh's version and padding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The state the diff applies to.
    pub base: u64,
    /// The state the diff produces.
    pub target: u64,
    /// Newest peer state the sender holds.
    pub ack: u64,
    /// Oldest sender state the receiver must keep.
    pub floor: u64,
    pub diff: Vec<u8>,
}

/// Timers (ms) and caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Bounds of the send interval, SRTT / 2 rounded up: the least time between data sends.
    pub interval: (u64, u64),
    /// Wait after the first change before sending it.
    pub collect: u64,
    /// Latest acknowledgment after a new non-empty peer state.
    pub ack: u64,
    /// Latest send after the previous one.
    pub heartbeat: u64,
    /// Data is resent only while a new peer state arrived this recently.
    pub active: u64,
    /// Added to the RTO: unacknowledged states younger than RTO + slack are assumed to arrive; retransmission waits
    /// RTO + slack after the last send.
    pub slack: u64,
    /// The diff from the acknowledged state is used instead of a shorter one when it is shorter than `near.0` bytes
    /// and at most `near.1` bytes longer.
    pub near: (usize, usize),
    /// When more than `sent.0` sent states are kept, the one `sent.1` from the newest end is dropped.
    pub sent: (usize, usize),
    /// Keep at most `held.0` states (at least one). At capacity advance at most once per `held.1` ms.
    pub held: (usize, u64),
    /// Shutdown gives up after this many sends or this many ms.
    pub shutdown: (u32, u64),
}

/// Where the session stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Open,
    /// We announced shutdown and wait for the peer to acknowledge it.
    Closing,
    /// Either side's shutdown finished: acknowledged (`clean`) or given up on.
    Closed { clean: bool },
}

struct Closing {
    start: u64,
    /// Shutdown messages sent.
    sends: u32,
    /// After the last allowed one: when the next would have been due (the latest wake-up that decides).
    until: Option<u64>,
    /// Decided at a wake-up: clean (acknowledged) or given up.
    ended: Option<bool>,
}

struct Sent<L> {
    number: u64,
    /// Last time it was sent; None for state 0.
    time: Option<u64>,
    state: L,
}

pub struct Engine<L, R> {
    config: Config,
    local: L,
    /// Time of the first change not yet sent.
    changed: Option<u64>,
    /// States sent; the first is the newest the peer acknowledged.
    sent: Vec<Sent<L>>,
    last: Option<u64>,
    /// The acknowledgment timer (heartbeat, pulled in by new peer data).
    due: u64,
    /// Our shutdown, once started.
    closing: Option<Closing>,
    /// We sent the acknowledgment of the peer's shutdown.
    closed: bool,
    /// Peer states, in number order; never empty.
    held: Vec<(u64, R)>,
    /// When a peer state last became the newest.
    heard: Option<u64>,
    /// New peer states are refused until then (held-state cap).
    quench: u64,
    #[cfg(feature = "observe")]
    observer: observe::Observer<L, R>,
}

impl<L: State, R: State> Engine<L, R> {
    /// `local` and `remote` are both sides' state 0, which neither sends.
    pub fn new(config: Config, local: L, remote: R, now: u64) -> Self {
        let sent = vec![Sent { number: 0, time: None, state: local.clone() }];
        Self { config, local, changed: None, sent, last: None, due: now, closing: None, closed: false, held: vec![(0, remote)], heard: None, quench: 0,
            #[cfg(feature = "observe")]
            observer: None,
        }
    }

    /// Like `new`, observing from the original config and both state-zero values.
    #[cfg(feature = "observe")]
    pub fn observed(config: Config, local: L, remote: R, now: u64,
        callback: impl for<'a> FnMut(observe::Event<'a, L, R>) + 'static) -> Self {
        let mut engine = Self::new(config, local, remote, now);
        engine.observer = Some(Box::new(callback));
        observe::emit(&mut engine.observer, now, observe::Action::Open { config: &engine.config, local: &engine.local, remote: &engine.held[0].1 });
        engine
    }

    pub fn local(&self) -> &L {
        &self.local
    }

    /// The local state, to change it (frozen once shutdown started). The collection delay starts when an edit ends
    /// with the state different from the newest sent one; an edit that leaves it as it was does not start it.
    pub fn local_mut(&mut self, now: u64) -> Edit<'_, L, R> {
        debug_assert!(self.closing.is_none(), "local state changed during shutdown");
        Edit { engine: self, now }
    }

    /// The newest peer state and its number.
    pub fn remote(&self) -> (u64, &R) {
        let (n, s) = self.held.last().unwrap();
        (*n, s)
    }

    /// Takes a message from the peer (spec 6.4, 6.8). Returns the new newest peer state's number when it changed. Its
    /// arrival is a wake-up for a shutdown (`wake`), after a timer wake-up whose time has passed.
    pub fn receive(&mut self, now: u64, m: &Message) -> Result<Option<u64>, Invalid> {
        let got = self.accept(now, m);
        #[cfg(feature = "observe")]
        observe::emit(&mut self.observer, now, observe::Action::Receive { message: m, result: got });
        got
    }

    fn accept(&mut self, now: u64, m: &Message) -> Result<Option<u64>, Invalid> {
        if self.give_up().is_some_and(|t| now >= t) {
            self.settle(now);
        }
        let got = self.take(now, m);
        self.settle(now);
        got
    }

    /// A wake-up during our shutdown (spec 6.11): stock checks for the acknowledgment first, then the limits, and only
    /// when it wakes (each arriving datagram, or a timer). So after the last allowed message the acknowledgment ends
    /// it cleanly only if it comes before anything else; the outcome, once decided, stays.
    pub fn wake(&mut self, now: u64) {
        self.settle(now);
        #[cfg(feature = "observe")]
        observe::emit(&mut self.observer, now, observe::Action::Wake);
    }

    fn settle(&mut self, now: u64) {
        let (acked, (sends, time)) = (self.sent[0].number == SHUTDOWN, self.config.shutdown);
        if let Some(c) = self.closing.as_mut().filter(|c| c.ended.is_none()) {
            if acked {
                c.ended = Some(true);
            } else if c.sends >= sends || now >= c.start + time {
                c.ended = Some(false);
            }
        }
    }

    fn take(&mut self, now: u64, m: &Message) -> Result<Option<u64>, Invalid> {
        if let Some(i) = self.sent.iter().position(|s| s.number == m.ack) {
            self.sent.drain(..i);
            self.sent[0].state.floor();
        }
        if self.held.iter().any(|h| h.0 == m.target) {
            return Ok(None);
        }
        let Some(mut state) = self.held.iter().find(|h| h.0 == m.base).map(|h| h.1.clone()) else { return Ok(None) };
        let newest = self.remote().0;
        self.held.retain(|h| h.0 >= m.floor.min(newest));
        self.held[0].1.floor();
        let full = self.held.len() >= self.config.held.0.max(1);
        if full && (now < self.quench || m.target <= newest) {
            return Ok(None);
        }
        if !m.diff.is_empty() {
            state.apply(&m.diff)?;
        }
        if full {
            // Keep the peer's current base when possible so it can still advance before hearing our ack.
            let evict = usize::from(self.held.len() > 1 && self.held[0].0 == m.base);
            self.held.remove(evict);
            self.quench = now.saturating_add(self.config.held.1);
        }
        let at = self.held.partition_point(|h| h.0 < m.target);
        self.held.insert(at, (m.target, state));
        if at + 1 < self.held.len() {
            return Ok(None);
        }
        self.heard = Some(now);
        if !m.diff.is_empty() {
            self.due = self.due.min(now + self.config.ack);
        }
        Ok(Some(m.target))
    }

    fn interval(&self, srtt: f64) -> u64 {
        ((srtt / 2.0).ceil() as u64).clamp(self.config.interval.0, self.config.interval.1)
    }

    /// The sent state the peer is assumed to hold (spec 6.5): the newest while the oldest unacknowledged one is
    /// younger than RTO + slack, else the acknowledged one.
    fn assumed(&self, now: u64, rto: u64) -> usize {
        match self.sent.get(1).and_then(|s| s.time) {
            Some(t) if now < t + rto + self.config.slack => self.sent.len() - 1,
            _ => 0,
        }
    }

    fn active(&self, now: u64) -> bool {
        self.heard.is_some_and(|h| now.saturating_sub(h) < self.config.active)
    }

    /// When the data timer fires (spec 6.6), if it is set. Unsent changes go after the collection delay and the send
    /// interval. Otherwise, while the peer is heard, state it lacks is resent: once it is no longer assumed to hold the
    /// newest state (that assumption ends at F, when the oldest unacknowledged state is RTO + slack old), at the send
    /// interval, and not before the collection delay after a change since the last send. (Stock's third case, RTO +
    /// slack after the last send, never comes first: F is never later.)
    fn data(&self, now: u64, srtt: f64, rto: u64) -> Option<u64> {
        let after = |t: Option<u64>, d: u64| t.map_or(0, |t| t + d);
        let (send, collect) = (after(self.last, self.interval(srtt)), after(self.changed, self.config.collect));
        if self.local != self.sent.last().unwrap().state {
            return Some(collect.max(send));
        }
        if !self.active(now) || self.local == self.sent[0].state {
            return None;
        }
        let ends = after(self.sent.get(1).and_then(|s| s.time), rto + self.config.slack);
        Some(send.max(ends).max(collect))
    }

    /// The newest state the peer acknowledged.
    pub fn acked(&self) -> &L {
        &self.sent[0].state
    }

    /// When an unfinished shutdown gives up: its time limit, or one send interval after the last allowed message.
    pub fn give_up(&self) -> Option<u64> {
        self.closing.as_ref().map(|c| c.until.unwrap_or(u64::MAX).min(c.start + self.config.shutdown.1))
    }

    /// When the acknowledgment timer fires: the heartbeat, or the send interval while either side is shutting down.
    fn ack(&self, srtt: f64) -> u64 {
        let ending = self.closing.is_some() || self.remote().0 == SHUTDOWN;
        if ending { self.last.map_or(0, |l| l + self.interval(srtt)) } else { self.due }
    }

    /// The next time `poll` has something to do (it may then find nothing to send); None once closed.
    pub fn deadline(&self, now: u64, srtt: f64, rto: u64) -> Option<u64> {
        if let Status::Closed { .. } = self.status(now) {
            return None;
        }
        [self.data(now, srtt, rto), Some(self.ack(srtt)), self.give_up()].into_iter().flatten().min()
    }

    /// The message to send now, if a timer fired and there is something to say (spec 6.6, 6.7).
    pub fn poll(&mut self, now: u64, srtt: f64, rto: u64) -> Option<Message> {
        let message = self.send(now, srtt, rto);
        #[cfg(feature = "observe")]
        observe::emit(&mut self.observer, now, observe::Action::Poll { srtt, rto, message: message.as_ref() });
        message
    }

    fn send(&mut self, now: u64, srtt: f64, rto: u64) -> Option<Message> {
        if self.give_up().is_some_and(|t| now >= t) {
            self.settle(now);
        }
        let fired = self.ack(srtt) <= now;
        let done = matches!(self.status(now), Status::Closed { .. }) || self.closing.as_ref().is_some_and(|c| c.until.is_some());
        if done || !(fired || self.data(now, srtt, rto).is_some_and(|t| t <= now)) {
            return None;
        }
        let mut base = self.assumed(now, rto);
        let mut diff = Vec::new();
        self.local.diff(&self.sent[base].state, &mut diff);
        if base != 0 {
            let mut alt = Vec::new();
            self.local.diff(&self.sent[0].state, &mut alt);
            let (near, slack) = self.config.near;
            if alt.len() <= diff.len() || (alt.len() < near && alt.len() - diff.len() <= slack) {
                (base, diff) = (0, alt);
            }
        }
        self.changed = None;
        let newest = self.sent.last().unwrap();
        // Nothing new to say; but a state back at the acknowledged one still needs a new number (empty diff).
        if diff.is_empty() && !fired && self.local == newest.state {
            return None;
        }
        let target = match self.closing {
            Some(_) => SHUTDOWN,
            None if diff.is_empty() || self.local != newest.state => newest.number + 1,
            None => newest.number,
        };
        let message = Message { base: self.sent[base].number, target, ack: self.remote().0, floor: self.sent[0].number, diff };
        if target == newest.number {
            self.sent.last_mut().unwrap().time = Some(now);
        } else {
            self.sent.push(Sent { number: target, time: Some(now), state: self.local.clone() });
            let (cap, trim) = self.config.sent;
            if self.sent.len() > cap.max(2) {
                let drop = (self.sent.len().saturating_sub(trim)).clamp(1, self.sent.len() - 2);
                self.sent.remove(drop);
            }
        }
        self.last = Some(now);
        self.due = now + self.config.heartbeat;
        let interval = self.interval(srtt);
        if let Some(c) = &mut self.closing {
            c.sends += 1;
            c.until = (c.sends >= self.config.shutdown.0).then_some(now + interval);
        }
        self.closed |= message.ack == SHUTDOWN;
        Some(message)
    }

    /// Starts shutdown: the local state is frozen and every message from now on targets `SHUTDOWN`.
    pub fn shutdown(&mut self, now: u64) {
        self.close(now);
        #[cfg(feature = "observe")]
        observe::emit(&mut self.observer, now, observe::Action::Shutdown);
    }

    fn close(&mut self, now: u64) {
        self.closing.get_or_insert(Closing { start: now, sends: 0, until: None, ended: None });
    }

    pub fn status(&self, now: u64) -> Status {
        match &self.closing {
            _ if self.closed => Status::Closed { clean: true },
            Some(Closing { ended: Some(clean), .. }) => Status::Closed { clean: *clean },
            Some(_) if self.sent[0].number == SHUTDOWN => Status::Closed { clean: true },
            Some(_) if self.give_up().is_some_and(|t| now >= t) => Status::Closed { clean: false },
            Some(_) => Status::Closing,
            None => Status::Open,
        }
    }

    /// When a new peer state last arrived.
    pub fn heard(&self) -> Option<u64> {
        self.heard
    }

    /// When the newest state the peer acknowledged was sent: the last round-trip success (None before any).
    pub fn success(&self) -> Option<u64> {
        self.sent[0].time
    }

    /// Number of the newest state sent.
    pub fn newest(&self) -> u64 {
        self.sent.last().unwrap().number
    }
}

/// The local state open for change (see `Engine::local_mut`).
pub struct Edit<'a, L: State, R: State> {
    engine: &'a mut Engine<L, R>,
    now: u64,
}

impl<L: State, R: State> std::ops::Deref for Edit<'_, L, R> {
    type Target = L;

    fn deref(&self) -> &L {
        &self.engine.local
    }
}

impl<L: State, R: State> std::ops::DerefMut for Edit<'_, L, R> {
    fn deref_mut(&mut self) -> &mut L {
        &mut self.engine.local
    }
}

impl<L: State, R: State> Drop for Edit<'_, L, R> {
    fn drop(&mut self) {
        let e = &mut *self.engine;
        if e.changed.is_none() && e.local != e.sent.last().unwrap().state {
            e.changed = Some(self.now);
        }
        #[cfg(feature = "observe")]
        observe::emit(&mut e.observer, self.now, observe::Action::Local(&e.local));
    }
}

#[cfg(test)]
#[path = "sync.test.rs"]
mod tests;
