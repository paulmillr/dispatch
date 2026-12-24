//! Our UDP protocol as the link (spec "helper interfaces": udp.open's server; "with udp protocol: connect via ssh,
//! start helper, then connect to it via udp protocol"): `Way` (AES-128-OCB datagrams, acks, loss detection, the
//! viewer followed when it roams) carrying the link's envelopes in two lanes, so that what the spec lets go is let go:
//!
//! - **Ordered**: calls, cancels and results (keys and commands), "like input works in mosh (append only list, strict
//!   order)": `Stream` frames (one per route/part/object, kind `ORDERED`) of the envelopes' bytes (surface.rs's framing), sent
//!   again until acked; small ones twice under loss (the conn's copies).
//! - **Once**: notifications (pty and mux state, files, the rest: "notifications can be stale, we don't
//!   resent/retransmit those"; a part whose state must arrive sends it again itself): each alone in one `Stream` frame
//!   (kind `ONCE`), never sent again. Larger notifications travel in independent
//!   fragments (`FRAGMENT`), with the original replacement key and deadline.
//! - **Resend**: once-notifications with a lifetime (spec "Mosh": a clipboard copy, a desktop notification
//!   "we resend those, but ... time limit"): each alone in one `Stream` frame (kind `RESEND`, its offset the lanes' own
//!   number, its data the lowest number still unacknowledged then the envelope), sent again when lost until its
//!   lifetime ends; the receiving lanes take each number once. A reader skips a lane kind it does not know (spec "Protocols").
//!
//! What waits goes by class (surface.rs `Queue`), preserving enqueue order within each object. A missing packet for
//! one object never stops another; each datagram is filled the ordered streams first, then
//! the once lane's envelopes the highest class first, chat's and git's state pieces after the screens and before
//! files. Small envelopes share a datagram (the conn packs them). An ordered envelope's first datagram goes at once,
//! the rest of a larger one at the pace (`PACED`), as chat's and git's pieces: what a person waits for does not queue
//! behind them at the path's bottleneck.
//!
//! Screens (spec "Mosh": send only the latest state, never stale ones) go within the window of what the path
//! delivers (flight.rs `when`, pace.rs), and a pane's next screen is made only once its last one went, and, once it
//! made `BURST` within half a round trip, after that (`busy`, as mosh paces its frames), but for the screens a
//! keystroke causes (`PASSES`): a flood never queues screens here or at the path's bottleneck, so a keystroke's echo
//! is the next screen, not one behind a backlog, and never waits for the flood's next turn.
use crate::surface::{Class, Link, Queue};
use messages::api::{Call as _, Envelope, EnvelopeNotify, Notify, PtyUpdate, commands, notify};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::RawFd;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use crate::udp::conn::{Candidate, Item, class};
use crate::udp::frame::Frame;
use crate::udp::stream::{Incoming, Outgoing};
use crate::udp::way::Way;

/// The lanes' established kinds among UDP `Stream` frames.
const ORDERED: u8 = 4;
const ONCE: u8 = 5;
const RESEND: u8 = 6;
const FRAGMENT: u8 = 7;
mod fragment;

/// A server no viewer reached ends after one minute, as mosh does.
const LONELY: u64 = 60_000;
/// A server whose viewer was not heard this long (ms; its heartbeat is every 3 s, 6 in Low Power Mode) is not viewed:
/// its helper samples nothing and lets go of the terminals its views held (`Timing::attended`) until it is heard again.
pub const UNATTENDED: u64 = 20_000;
/// Spec "Server over server": a disconnected session expires after 24 h without authenticated traffic.
const IDLE: u64 = 24 * 60 * 60 * 1000;
/// How long (ms) a server's cleanup may take once it took its viewer's bye: a retired pane's program's grace, then its
/// next check (native RETIREMENT + REAP).
pub(crate) const CLEANUP: u64 = 800;

/// Limit the entire close handshake, including cleanup after an acknowledgement.
fn bye_wait(timeout: u64, acknowledged: bool) -> u64 {
    timeout.saturating_mul(3).saturating_add(if acknowledged { CLEANUP } else { 0 }).min(2_000)
}

const INCOMING_CALLS: usize = 4096;

/// The conn's class of what waits: files paced, screens within the window, the rest at once (flight.rs `when`).
fn priority(class: Class) -> u8 {
    match class { Class::Files => class::FILES, Class::State => class::PANES, _ => class::INPUT }
}

/// A chat's or git's state piece (their states over UDP: parts/chat/udp.rs, git.rs): it waits for the pace after the
/// screens, before files (`Lanes::pieces`).
fn synced(envelope: &Envelope) -> bool {
    use messages::api::notify::{Chat, Git};
    let Envelope::Notify(n) = envelope else { return false };
    if n.part != commands::ChatOpen::PART && n.part != commands::GitOpen::PART { return false }
    [Notify::Chat(Chat::Root(Default::default())), Notify::Chat(Chat::Chunk(Default::default())), Notify::Chat(Chat::Hashes(Default::default())),
        Notify::Chat(Chat::Gone(Default::default())), Notify::Git(Git::Root(Default::default())), Notify::Git(Git::Chunk(Default::default())),
        Notify::Git(Git::Hashes(Default::default())), Notify::Git(Git::Gone(Default::default()))]
        .iter().any(|kind| kind.id() == (n.part, n.notify))
}

/// The conn class of ordered bytes that may wait for the pace: an envelope's past its first datagram (a large result,
/// an upload), as chat's and git's state pieces.
const PACED: u8 = class::SCROLLBACK;

/// A pane's state piece (pty.root, pty.chunk, pty.hashes): its route, its object, whether it starts a screen (a root).
fn piece(envelope: &Envelope) -> Option<(u64, u32, bool)> {
    let Envelope::Notify(n) = envelope else { return None };
    if n.part != commands::PtyOpen::PART { return None }
    match Notify::read(n.part, n.notify, &n.data)? {
        Notify::Pty(notify::Pty::Root(r)) => Some((n.route, r.object, true)),
        Notify::Pty(notify::Pty::Chunk(c)) => Some((n.route, c.object, false)),
        Notify::Pty(notify::Pty::Hashes(h)) => Some((n.route, h.object, false)),
        _ => None,
    }
}

/// The whole-state stream a pane asks about before it makes a screen (surface.rs `open`): its object's on `route`.
fn screen(route: u64, object: u32) -> crate::surface::Stream {
    let notify = Notify::Pty(notify::Pty::State(PtyUpdate { object, ..Default::default() }));
    let (part, id) = notify.id();
    crate::surface::stream(&Envelope::Notify(EnvelopeNotify { route, part, notify: id, data: notify.encoded() }))
        .expect("a pane's state is a whole state")
}

/// Screens a pane makes within `interval` before the next waits: a flood's go a few each interval, each the newest.
const BURST: usize = 4;
/// Screens that go at once, past `BURST`, after a keystroke came within `interval`: its echo, or an Enter's newline, the
/// command's output and the next prompt (each may be its own screen, as they happen). Measured on a 600 ms path:
/// without them the output of a command typed at a person's pace waited for the flood's next turn, about 80 ms.
const PASSES: usize = 3;
/// Echo-off input shares a 20 ms clock with cover packets, including a bounded idle tail.
const PASSWORD_TICK: u64 = 20;
const PASSWORD_TAIL: u64 = 400;

/// The span `BURST` screens of a pane share (mosh's frame interval: half the smoothed round trip, 20 to 250 ms; before
/// a round trip is measured, the configured one).
fn interval(srtt: Option<f64>) -> u64 {
    ((srtt.unwrap_or(crate::udp::conn::CONFIG.srtt as f64) / 2.0) as u64).clamp(20, 250)
}

type Scope = (u64, u16, Option<u32>);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Ending { #[default] Open, Ready, Pending, Done }

/// Where a once-lane envelope waits: the queue's classes above files, chat's and git's pieces, files.
#[derive(Clone, Copy)]
enum Source { Queue, Pieces, Files }

#[derive(Default)]
struct Sending {
    bytes: Outgoing,
    /// Start and end offsets and priority of each envelope still unacknowledged.
    classes: VecDeque<(u64, u64, Class)>,
}

impl Sending {
    /// The class of the bytes to send at `offset` and when they may go (a conn class): an envelope's first `head` bytes
    /// at once, the rest paced (`PACED`), so a large one does not go ahead of what is paced behind it at the path's
    /// bottleneck.
    fn urgency(&self, offset: u64, head: usize) -> (Class, u8) {
        let (start, _, class) = *self.classes.iter().find(|(_, end, _)| *end > offset).expect("pending bytes have an envelope");
        (class, if offset < start + head as u64 { class::INPUT } else { PACED })
    }
}

/// The most ordered streams a side numbers (a frame's `object` is a u16).
const NUMBERS: usize = 1 << 16;

/// The lanes over one way, without the socket: envelopes in, datagrams out, and back.
pub struct Lanes {
    way: Way,
    out: Vec<Sending>,
    scopes: BTreeMap<Scope, u16>,
    /// Stream numbers retired (`stream`), the next scopes' first; why an envelope found none (it ends the link).
    free: BTreeSet<u16>,
    failed: Option<io::Error>,
    inc: BTreeMap<u16, (Incoming, Vec<u8>)>,
    /// Running counters of incoming ordered streams with buffered bytes and their total buffered bytes.
    inc_active: usize,
    inc_bytes: usize,
    /// Calls made by us and by the peer, kept until their result, so cancels/results inherit the object's order.
    calls: [BTreeMap<(u64, u64), Scope>; 2],
    /// Equal-priority streams take turns.
    turn: usize,
    /// Notifications until a datagram takes them.
    queue: Queue,
    /// Chat's and git's state pieces until a datagram takes them: after the screens, before files, at the pace.
    pieces: Queue,
    /// When each pane's last screens started (their roots given to go), by route and object, the oldest first (`busy`).
    screens: BTreeMap<(u64, u32), VecDeque<u64>>,
    /// When a keystroke last came, and how many screens past `BURST` may still go for it (`PASSES`).
    input: Option<u64>,
    passes: usize,
    password: bool,
    cover_until: Option<u64>,
    cover_tick: u64,
    /// Once-notifications sent and not acknowledged, by number: each one, its deadline and whether it was lost (to go
    /// again); the next number; the numbers the other side's took (above its lowest unacknowledged one).
    again: BTreeMap<u64, (Envelope, u64, bool)>,
    fragments: fragment::Fragments,
    latest: BTreeMap<crate::surface::Stream, u64>,
    number: u64,
    taken: (u64, std::collections::BTreeSet<u64>),
    /// A viewer's first datagram is still to go: the server learns where the viewer is from it.
    hello: bool,
    viewer: bool,
    ending: Ending,
    /// The other side said bye or acknowledged ours.
    pub ended: bool,
    /// The other side said bye (its own close, not only the acknowledgement of ours): a server says it after its cleanup.
    heard_bye: bool,
    restart: bool,
    authorized_restart: bool,
    timing: crate::timing::Timing,
}

impl Lanes {
    pub fn new(way: Way, viewer: bool) -> Lanes {
        Lanes {
            way,
            out: Vec::new(),
            scopes: BTreeMap::new(),
            free: BTreeSet::new(),
            failed: None,
            inc: BTreeMap::new(),
            inc_active: 0,
            inc_bytes: 0,
            calls: Default::default(),
            turn: 0,
            queue: Queue::default(),
            pieces: Queue::default(),
            screens: BTreeMap::new(),
            input: None,
            passes: 0,
            password: false,
            cover_until: None,
            cover_tick: 0,
            again: BTreeMap::new(),
            fragments: Default::default(),
            latest: Default::default(),
            number: 1,
            taken: (0, Default::default()),
            hello: viewer,
            viewer,
            ending: Ending::Open,
            ended: false,
            heard_bye: false,
            restart: false,
            authorized_restart: false,
            timing: Default::default(),
        }
    }

    pub fn password(&mut self, enabled: bool) { self.password = enabled; }

    fn protected(&self, now: u64) -> bool {
        self.viewer && self.ending == Ending::Open && self.cover_until.is_some_and(|until| now <= until)
    }

    pub fn heard(&self) -> Option<u64> {
        self.way.heard()
    }

    pub fn rto(&self) -> Option<u64> { self.way.conn()?.report().rto.map(u64::from) }
    pub fn timing(&mut self, timing: &crate::timing::Timing) { self.timing = timing.clone(); self.way.background(timing.factor()); }

    fn pending(&self) -> usize { self.fragments.pending() + self.out.iter().map(|out| out.bytes.pending()).sum::<usize>() }

    /// When ordered bytes may go (the most urgent conn class of those to send within their stream's window: past it
    /// they wait for acks); none when none may.
    fn sendable(&self) -> Option<u8> {
        let budget = self.way.budget();
        self.out.iter().filter(|out| out.bytes.sendable(out.bytes.floor() + crate::udp::WINDOW) > 0)
            .flat_map(|out| out.bytes.ranges(budget / 2, budget, out.bytes.floor() + crate::udp::WINDOW).into_iter().map(move |(offset, _)| out.urgency(offset, budget).1))
            .min()
    }

    fn scope(&mut self, envelope: &Envelope, sending: bool) -> Scope {
        let direction = usize::from(!sending);
        match envelope {
            Envelope::Call(c) => {
                let scope = (c.route, c.part, messages::api::Command::object(c.part, c.command, &c.params));
                // Ignored incoming calls never get a result. At capacity replies use the route lane.
                if sending || self.calls[direction].len() < INCOMING_CALLS {
                    self.calls[direction].insert((c.route, c.call), scope);
                }
                scope
            }
            Envelope::Cancel(c) => self.calls[direction].get(&(c.route, c.call)).copied().unwrap_or((c.route, 0, None)),
            Envelope::Result(r) => self.calls[1 - direction].remove(&(r.route, r.call)).unwrap_or((r.route, 0, None)),
            _ => (crate::surface::route(envelope).unwrap_or(0), 0, None),
        }
    }

    pub fn budget(&self, now: u64, class: Class) -> usize {
        if self.way.when(priority(class)).is_none_or(|at| at > now) { return 0; }
        let budget = self.way.budget();
        // Reserve the actual lane-frame encoding overhead at the maximum payload length.
        let mut frame = Vec::new();
        let offset = if self.fragments.sent_any { self.number } else { 0 };
        Frame::Stream(frame::Stream { object: 0, kind: ONCE, offset, data: vec![0; budget] }).encode(&mut frame);
        let room = budget.saturating_sub(frame.len() - budget);
        let ordered = self.pending();
        // Pieces go after the screens: they take only the files' room.
        let room = if class == Class::Files { self.pieces.budget(class, room) } else { room };
        self.queue.budget(class, room.saturating_sub(ordered))
    }

    fn interval(&self) -> u64 { interval(self.way.conn().and_then(|c| c.srtt())) }

    /// Screens a keystroke's passes still let go at once (`PASSES`), at `now`.
    fn passes(&self, now: u64, wait: u64) -> usize {
        if self.input.is_some_and(|at| now < at + wait) { self.passes } else { 0 }
    }

    /// Whether `pane` made `BURST` screens within the last `wait`.
    fn full(&self, pane: &(u64, u32), now: u64, wait: u64) -> bool {
        self.screens.get(pane).is_some_and(|made| made.iter().filter(|at| now < **at + wait).count() >= BURST)
    }

    /// The panes whose next screen would wait (surface.rs `open`): one whose last screen has pieces still to go, or
    /// that made `BURST` within the last `interval` and no keystroke's pass is left.
    pub fn busy(&self) -> BTreeSet<crate::surface::Stream> {
        let (now, wait) = (self.queue.now, self.interval());
        let waiting = self.queue.iter(Class::State).filter_map(|(_, envelope)| piece(envelope)).map(|(route, object, _)| (route, object));
        let held = self.passes(now, wait) == 0;
        let full = self.screens.keys().filter(|pane| held && self.full(pane, now, wait)).copied();
        waiting.chain(full).map(|(route, object)| screen(route, object)).collect()
    }

    /// When a pane that made `BURST` screens within `wait` may make the next: when the oldest of them is `wait` old.
    fn opens(&self, now: u64, wait: u64) -> Option<u64> {
        self.screens.values().filter_map(|made| {
            let recent: Vec<u64> = made.iter().copied().filter(|at| now < at + wait).collect();
            (recent.len() >= BURST).then(|| recent[recent.len() - BURST] + wait)
        }).min()
    }

    /// An envelope to send.
    pub fn push(&mut self, envelope: Envelope) {
        if self.viewer && self.password && Class::of(&envelope) == Class::Keys {
            let now = self.queue.now;
            if !self.protected(now) { self.cover_tick = (now / PASSWORD_TICK + 1) * PASSWORD_TICK; }
            self.cover_until = Some(now.saturating_add(PASSWORD_TAIL));
        }
        if matches!(&envelope, Envelope::Notify(_)) && Class::of(&envelope) >= Class::Notifications {
            if let Some((route, object, true)) = piece(&envelope) {
                let (now, wait) = (self.queue.now, self.interval());
                // Past the burst only on a keystroke's pass: it takes one.
                if self.full(&(route, object), now, wait) && self.passes(now, wait) > 0 { self.passes -= 1; }
                self.screens.entry((route, object)).or_default().push_back(now);
            }
            if (!self.again.is_empty() || self.fragments.first().is_some()) && let Some(key) = fragment::key(&envelope) {
                self.fragments.replace(&key);
                self.again.retain(|_, (old, _, _)| fragment::key(old).as_ref() != Some(&key));
            }
            if synced(&envelope) { self.pieces.push(envelope) } else { self.queue.push(envelope) }
            return;
        }
        self.order(envelope);
    }

    /// An envelope on the ordered lane: its scope's stream (a new scope takes one: `stream`).
    fn order(&mut self, envelope: Envelope) {
        let scope = self.scope(&envelope, true);
        let object = match self.scopes.get(&scope) {
            Some(object) => *object,
            None => match self.stream(scope) {
                Ok(object) => object,
                Err(error) => { self.failed.get_or_insert(error); return }
            },
        };
        let out = &mut self.out[usize::from(object)];
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| envelope.write(out));
        let start = out.classes.back().map_or(out.bytes.floor(), |(_, end, _)| *end);
        out.classes.push_back((start, start + bytes.len() as u64, Class::of(&envelope)));
        out.bytes.push(&bytes);
    }

    /// A stream number for a new scope: a new one while there are, then one retired. Once all are numbered, every stream
    /// whose bytes were all acknowledged retires (its scope's next envelope takes a number again: what it sent before was
    /// delivered, so nothing overtakes it). A retired number's offsets go on from where its last scope's ended: a late
    /// or repeated datagram of an earlier scope holds offsets the receiver handed on already (`Incoming` hands each
    /// offset on once, ever), never bytes of the next one. None left (every stream has bytes in flight): an error,
    /// which ends this link, not the helper.
    fn stream(&mut self, scope: Scope) -> io::Result<u16> {
        if self.free.is_empty() && self.out.len() >= NUMBERS {
            let idle: BTreeSet<u16> = self.out.iter().enumerate().filter(|(_, out)| out.bytes.idle() && out.classes.is_empty())
                .map(|(object, _)| u16::try_from(object).expect("stream numbers are u16")).collect();
            self.scopes.retain(|_, object| !idle.contains(object));
            self.free = idle;
        }
        let object = match self.free.pop_first() {
            Some(object) => object,
            None if self.out.len() < NUMBERS => {
                self.out.push(Sending::default());
                u16::try_from(self.out.len() - 1).expect("stream numbers are u16")
            }
            None => return Err(io::Error::other("ordered stream numbers exhausted: every stream has bytes in flight")),
        };
        self.scopes.insert(scope, object);
        Ok(object)
    }

    fn settle(&mut self, items: Vec<Item>, delivered: bool) {
        for item in items {
            if item == Item::Bye {
                if delivered {
                    self.ending = Ending::Done;
                    self.ended = true;
                } else if self.ending == Ending::Pending { self.ending = Ending::Ready; }
            } else if let Item::Fragment { number, start, end } = item {
                self.fragments.settle(number, start, end, delivered);
            } else if let Item::Again(number) = item {
                if delivered { self.again.remove(&number); } else if let Some(again) = self.again.get_mut(&number) { again.2 = true; }
            } else if let Item::Stream { object, start, end, .. } = item {
                let out = &mut self.out[usize::from(object)];
                if delivered {
                    out.bytes.acked(start, end);
                    for _ in 0..out.classes.len() {
                        if out.classes.front().is_none_or(|(_, end, _)| *end > out.bytes.floor()) { break; }
                        out.classes.pop_front();
                    }
                } else { out.bytes.lost(start, end) }
            }
        }
    }

    // Every notification can advance the floor, including a small state
    // replacing a partially received large one. Older ONCE frames carry zero.
    fn retire_notifications(&mut self, floor: u64) {
        if floor <= self.taken.0 { return }
        self.taken.0 = floor;
        self.taken.1.retain(|n| *n >= floor);
        self.fragments.retire(floor);
        self.latest.retain(|_, n| *n >= floor);
    }

    fn expire_fragments(&mut self, now: u64) -> io::Result<()> {
        self.fragments.expire_incoming(now, &mut self.taken.1);
        if self.taken.1.len() > TAKEN_LIMIT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "resend tracking limit exceeded"));
        }
        Ok(())
    }

    /// A datagram that came: the envelopes it completes (none from what does not authenticate).
    pub fn open(&mut self, now: u64, datagram: &[u8]) -> io::Result<(Vec<Envelope>, bool)> {
        let Ok(arrived) = self.way.open(now, datagram) else { return Ok((Vec::new(), false)) };
        if arrived.restart {
            self.out.clear();
            self.scopes.clear();
            self.free.clear();
            self.inc.clear();
            (self.inc_active, self.inc_bytes) = (0, 0);
            self.calls.iter_mut().for_each(BTreeMap::clear);
            (self.queue, self.pieces) = Default::default();
            self.screens.clear();
            (self.input, self.passes) = (None, 0);
            (self.again, self.taken) = (BTreeMap::new(), (0, Default::default()));
            self.fragments = Default::default();
            self.latest.clear();
            self.turn = 0;
            self.ended = false;
            self.ending = Ending::Open;
            self.restart = true;
            self.authorized_restart |= arrived.authorized_restart;
        }
        let mut envelopes = Vec::new();
        self.expire_fragments(now)?;
        for frame in arrived.opened.frames {
            match frame {
                Frame::Stream(s) if s.kind == ORDERED => {
                    let (inc, buffer) = self.inc.entry(s.object).or_insert_with(|| (Incoming::new(crate::udp::WINDOW), Vec::new()));
                    let before = inc.buffered().saturating_add(buffer.len());
                    buffer.extend(inc.receive(s.offset, &s.data));
                    let parsed = crate::surface::envelopes(buffer);
                    let after = inc.buffered().saturating_add(buffer.len());
                    let idle_empty = after == 0 && inc.delivered() == 0;
                    if before == 0 && after > 0 { self.inc_active += 1; }
                    else if before > 0 && after == 0 { self.inc_active -= 1; }
                    self.inc_bytes = self.inc_bytes.saturating_sub(before).saturating_add(after);
                    if idle_empty { self.inc.remove(&s.object); }
                    envelopes.extend(parsed?);
                    if self.inc_active > INCOMING_STREAMS {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "too many buffered incoming ordered streams"));
                    }
                    if self.inc_bytes > INCOMING_BYTES {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "incoming ordered stream buffer limit exceeded"));
                    }
                }
                // A broken one is a datagram's loss, not the link's.
                Frame::Stream(s) if s.object == 0 && s.kind == ONCE => {
                    self.retire_notifications(s.offset);
                    envelopes.extend(Envelope::decode(&s.data));
                }
                // Each number once: one at or above the sender's lowest unacknowledged number not taken yet.
                Frame::Stream(s) if s.object == 0 && matches!(s.kind, RESEND | FRAGMENT) => {
                    let mut c = messages::wire::Cursor::new(&s.data);
                    let Some(floor) = c.varint() else { continue };
                    self.retire_notifications(floor);
                    let (lowest, taken) = &mut self.taken;
                    if s.offset >= *lowest && !taken.contains(&s.offset) {
                        if taken.len() >= TAKEN_LIMIT {
                            return Err(io::Error::new(io::ErrorKind::InvalidData, "resend tracking limit exceeded"));
                        }
                        let value = if s.kind == FRAGMENT {
                            self.fragments.receive(now, s.offset, c)?
                        } else {
                            Envelope::decode(c.rest())
                        };
                        if let Some(value @ Envelope::Notify(_)) = value {
                            taken.insert(s.offset);
                            if let Some(key) = fragment::key(&value) {
                                let last = self.latest.entry(key).or_default();
                                if *last >= s.offset { continue }
                                *last = s.offset;
                            }
                            envelopes.push(value);
                        }
                    }
                }
                Frame::Bye(_) => { self.ended = true; self.heard_bye = true; }
                _ => {}
            }
        }
        self.settle(arrived.opened.delivered, true);
        self.settle(arrived.opened.lost, false);
        for envelope in &envelopes { self.scope(envelope, false); }
        // A keystroke: the screens it causes go at once (`PASSES`).
        if envelopes.iter().any(|envelope| Class::of(envelope) == Class::Keys) { (self.input, self.passes) = (Some(now), PASSES); }
        Ok((envelopes, arrived.opened.fresh))
    }

    /// When `datagrams` next has something to do.
    pub fn deadline(&self, now: u64) -> Option<u64> {
        if self.ending == Ending::Done { return None; }
        let class = match self.ending {
            Ending::Ready => Some(class::CONTROL),
            Ending::Open if self.hello || self.again.values().any(|again| again.2) => Some(class::INPUT),
            Ending::Open => [self.sendable(), self.queue.iter(Class::Notifications).next().map(|(class, _)| priority(class)),
                (self.pieces.len() > 0 || self.fragments.ready()).then_some(PACED)].into_iter().flatten().min(),
            _ => None,
        };
        let send = class.and_then(|class| self.way.when(class)).map(|at| at.max(now));
        // A producer may be waiting for bulk budget with nothing queued in the link yet.
        let bulk = self.way.when(class::FILES).filter(|at| *at > now);
        // A pane may make its next screen then.
        let wait = self.interval();
        let screen = self.opens(now, wait);
        let due = [self.way.deadline(), send, bulk, screen, self.fragments.deadline()].into_iter().flatten().min();
        if self.protected(now) { Some(self.cover_tick.max(now)) } else { due }
    }

    /// The datagrams due now; an error once an envelope found no ordered stream (`stream`).
    pub fn datagrams(&mut self, now: u64) -> io::Result<Vec<Vec<u8>>> {
        if let Some(error) = self.failed.take() { return Err(error) }
        if self.ending == Ending::Done { return Ok(Vec::new()); }
        let mut cover = self.protected(now);
        if cover {
            if now < self.cover_tick { return Ok(Vec::new()); }
            self.cover_tick = (now / PASSWORD_TICK + 1) * PASSWORD_TICK;
        }
        if self.way.conn().is_some_and(|c| c.discovery()) { self.way.background(self.timing.factor()) }
        let lost = self.way.expire(now);
        self.settle(lost, false);
        // Past their lifetime: dropped, waiting or sent and lost (spec "Mosh": better skip than late).
        self.queue.now = now;
        self.queue.expire();
        self.pieces.now = now;
        let wait = self.interval();
        self.screens.retain(|_, made| {
            made.retain(|at| *at + wait > now);
            !made.is_empty()
        });
        let before = self.again.len();
        self.again.retain(|_, (_, deadline, _)| *deadline >= now);
        self.queue.expired += (before - self.again.len()) as u64;
        self.queue.expired += self.fragments.expire(now);
        self.expire_fragments(now)?;
        let mut datagrams = self.way.copies(now);
        let budget = self.way.budget();
        for _ in 0..256 {
            let mut candidates = Vec::new();
            if self.ending == Ending::Ready {
                candidates.push(Candidate::new(Frame::Bye(frame::Bye { reason:u8::from(self.viewer) }),Some(Item::Bye),class::CONTROL));
            }
            if self.ending == Ending::Open && (self.hello || cover) {
                candidates.push(Candidate::new(Frame::Ping(frame::Ping {}), None, class::CONTROL));
            }
            let open = self.ending == Ending::Open && self.way.when(class::INPUT).is_some_and(|at| at <= now);
            if open {
                let mut streams = Vec::new();
                let paced = self.way.when(PACED).is_some_and(|at| at <= now);
                for (object, out) in self.out.iter().enumerate() {
                    for (offset, data) in out.bytes.ranges(budget / 2, budget, out.bytes.floor() + crate::udp::WINDOW) {
                        let (class, urgency) = out.urgency(offset, budget);
                        if urgency == PACED && !paced { continue }
                        streams.push((urgency, class, (object + self.out.len() - self.turn) % self.out.len(), object as u16, offset, data));
                    }
                }
                streams.sort_by_key(|(urgency, class, turn, _, offset, _)| (*urgency, *class, *turn, *offset));
                for (urgency, _, _, object, offset, data) in streams {
                    let item = Item::Stream { object, kind: ORDERED, start: offset, end: offset + data.len() as u64 };
                    candidates.push(Candidate::new(Frame::Stream(frame::Stream { object, kind: ORDERED, offset, data }), Some(item), urgency));
                }
            }
            let ordered = candidates.len();
            let covered = cover;
            // A resent one: its number, the lowest unacknowledged (the receiver forgets below it), the envelope.
            let floor = self.again.keys().next().copied().into_iter().chain(self.fragments.first()).min().unwrap_or(self.number);
            let resend = |number: u64, envelope: &Envelope, urgency: u8| {
                let (mut data, mut frame) = (Vec::new(), Vec::new());
                messages::wire::varint(&mut data, floor.min(number));
                envelope.write(&mut data);
                Frame::Stream(frame::Stream { object: 0, kind: RESEND, offset: number, data }).encode(&mut frame);
                Candidate { frame, item: Some(Item::Again(number)), eliciting: true, class: urgency }
            };
            let lost: Vec<u64> = self.again.iter().filter(|(_, (_, _, lost))| open && *lost).map(|(number, _)| *number).collect();
            candidates.extend(lost.iter().map(|number| resend(*number, &self.again[number].0, priority(Class::Notifications))));
            let retried = candidates.len();
            if open && self.way.when(PACED).is_some_and(|at| at <= now) {
                self.fragments.offer(now, floor, budget, &mut candidates);
            }
            let resent = candidates.len();
            // The once lane's, the highest class first (chat's and git's pieces after the screens, before files), as many
            // as could fill the datagram; one with a lifetime resends. Each one's queue (`Source`), to take it from.
            let waiting = self.queue.waiting(Class::Notifications).take_while(|(class, ..)| *class < Class::Files).map(|(class, e, d)| (Source::Queue, priority(class), e, d))
                .chain(self.pieces.waiting(Class::Notifications).map(|(_, e, d)| (Source::Pieces, PACED, e, d)))
                .chain(self.queue.waiting(Class::Files).map(|(class, e, d)| (Source::Files, priority(class), e, d)));
            let (mut room, mut number, mut sources) = (budget, self.number, Vec::new());
            for (source, urgency, envelope, deadline) in waiting {
                if !open || room == 0 || self.way.when(urgency).is_none_or(|at| at > now) {
                    break;
                }
                let candidate = if deadline.is_some() {
                    number += 1;
                    resend(number - 1, envelope, urgency)
                } else {
                    let (mut data, mut frame) = (Vec::new(), Vec::new());
                    envelope.write(&mut data);
                    let offset = if self.fragments.sent_any { floor } else { 0 };
                    Frame::Stream(frame::Stream { object: 0, kind: ONCE, offset, data }).encode(&mut frame);
                    Candidate { frame, item: Some(Item::Once), eliciting: true, class: urgency }
                };
                room = room.saturating_sub(candidate.frame.len());
                candidates.push(candidate);
                sources.push(source);
            }
            let sent = self.way.send(now, &candidates);
            let n = sent.as_ref().map_or(0, |(_, n)| *n);
            if n > 0 && self.ending == Ending::Ready { self.ending = Ending::Pending; }
            self.hello &= n == 0;
            if covered && n > 0 { cover = false; }
            for candidate in &candidates[..n.min(ordered)] {
                if let Some(Item::Stream { object, start, end, .. }) = candidate.item {
                    self.out[usize::from(object)].bytes.sent(start, end);
                    self.turn = (usize::from(object) + 1) % self.out.len();
                }
            }
            for number in &lost[..n.clamp(ordered, retried) - ordered] { if let Some(again) = self.again.get_mut(number) { again.2 = false; } }
            if n > retried && let Some(Item::Fragment { number, start, end }) = candidates[retried].item {
                self.fragments.sent(number, start, end);
            }
            for source in &sources[..n.saturating_sub(resent)] {
                let Some((envelope, _, deadline)) = self.take(*source) else { break };
                if let Some(deadline) = deadline { self.again.insert(self.number, (envelope, deadline, false)); self.number += 1; }
            }
            let went = sent.is_some();
            datagrams.extend(sent.map(|(datagram, _)| datagram));
            if self.ending != Ending::Open { break; }
            match (n, went) {
                (0, true) => {} // only acks went: the next datagram has the room they took
                // Only classify it as oversized after trying the notification by itself.
                (0, false) if resent == 0 && let Some(source) = sources.first()
                    && let Some((envelope @ Envelope::Notify(_), _, deadline)) = self.take(*source) => {
                    self.fragments.push(self.number, envelope, deadline);
                    self.number += 1;
                }
                (0, false) => break,
                _ => {}
            }
        }
        Ok(datagrams)
    }

    /// The next once-lane envelope of `source`, as `datagrams` offered it.
    fn take(&mut self, source: Source) -> Option<(Envelope, Option<crate::surface::Stream>, Option<u64>)> {
        match source {
            Source::Queue => self.queue.next(Class::Notifications, Class::State),
            Source::Pieces => self.pieces.next(Class::Notifications, Class::Files),
            Source::Files => self.queue.next(Class::Files, Class::Files),
        }
    }

    /// Start closing. Further datagrams/deadlines retry a lost close until its ACK or the owner's drain ends.
    pub fn bye(&mut self, now: u64) -> Option<Vec<u8>> {
        if self.ending != Ending::Open { return None; }
        self.ending = Ending::Ready;
        self.way.end();
        // An envelope that found no stream (`stream`) ends the link anyway: its bye goes as any datagram would.
        self.datagrams(now).ok()?.pop()
    }
}

/// A stream's recorded streams: the datagrams, the envelopes in them, and the calls it took over unanswered.
#[cfg(feature = "capture")]
pub const STREAMS: [(&str, captures::Kind); 3] = [("datagrams", captures::Kind::DATAGRAMS), ("link", captures::Kind::FRAMES), (CARRIED, captures::Kind::RECORDS)];

/// The calls a stream answers that went out before it carried its link (`Stream::carried`), so its link stream
/// reads alone: each one's number and what it asked.
#[cfg(feature = "capture")]
pub const CARRIED: &str = "link.carried";

/// The lanes on a UDP socket.
pub struct Stream {
    link: crate::udp::socket::Link,
    lanes: Lanes,
    buf: Vec<u8>,
    server: bool,
    /// How long (ms) a server lives on unheard once heard: udp.open's network_timeout, else `IDLE`.
    idle: u64,
    #[cfg(feature = "capture")]
    capture: crate::surface::Recording,
}

impl Stream {
    /// A viewer's, to the server at `peer` speaking `way`.
    pub fn viewer(socket: UdpSocket, peer: SocketAddr, way: Way) -> io::Result<Stream> {
        Stream::new(crate::udp::socket::Link::udp(socket, Some(peer))?, way, false)
    }

    /// A server's: it answers whoever first speaks its key, and follows them.
    pub fn server(socket: UdpSocket, way: Way) -> io::Result<Stream> {
        Stream::new(crate::udp::socket::Link::udp(socket, None)?, way, true)
    }

    /// The stream a recording kept as `section` of `tape`, speaking `way` (a server's when `server`, else to `peer`).
    #[cfg(feature = "capture")]
    pub fn replayed(tape: &crate::tape::Tape, section: &str, way: Way, server: bool, peer: Option<SocketAddr>,inputs:&crate::io::Inputs) -> io::Result<Stream> {
        Stream::new(crate::udp::socket::Link::replayed(tape, section, true, peer,inputs)?, way, server)
    }

    pub(crate) fn new(link: crate::udp::socket::Link, mut way: Way, server: bool) -> io::Result<Stream> {
        way.discover(65_507); // Maximum IPv4 UDP payload, also safe as a ceiling for IPv6; DF constrains the path.
        Ok(Stream { link, lanes: Lanes::new(way, !server), buf: vec![0; 1 << 16], server, idle: IDLE,
            #[cfg(feature = "capture")]
            capture: Default::default(),
        })
    }

    /// Recorded on `capture` (surface.rs `Recording`, opened with `STREAMS`): its datagrams as they went and came, with
    /// their peers, and the envelopes in them (as they came, and as they were given to go).
    #[cfg(feature = "capture")]
    pub fn recorded(mut self, capture: crate::surface::Recording) -> Stream {
        self.capture = capture;
        self
    }

    /// It carries a link whose `calls` (on route 0: their number, part and command) went out on another carrier and
    /// are still unanswered: their answers come here, the recording keeps what each asked.
    pub fn carried(&mut self, _calls: &[(u64, u16, u16)]) {
        #[cfg(feature = "capture")]
        for &(call, part, command) in _calls {
            let args = crate::value::list(vec![crate::value::unsigned(0), crate::value::unsigned(call), crate::value::unsigned(part.into()), crate::value::unsigned(command.into())]).encoded();
            self.capture.record(CARRIED, "call", args, Vec::new());
        }
    }

    /// Its reads and writes kept on a recording reactor's `tape` as `section` (a host's UDP link: relay.rs `Trying`).
    pub fn record(&mut self, tape: &crate::tape::Tape, section: &str,inputs:&crate::io::Inputs)->io::Result<()> {
        self.link.taped(tape, section,inputs)
    }

    pub fn heard(&self) -> Option<u64> {
        self.lanes.heard()
    }

    /// Spec "Server over server": a disconnected session ends after `seconds` (udp.open's network_timeout, the app's
    /// MOSH_SERVER_NETWORK_TMOUT) without authenticated traffic; none or 0 keeps 24 h.
    pub fn network_timeout(&mut self, seconds: Option<u32>) {
        self.idle = seconds.filter(|&s| s > 0).map_or(IDLE, |s| u64::from(s) * 1000);
    }

    /// Authorize an epoch issued by local SSH discovery (`host::Server` `udp.open`).
    pub fn authorize(&mut self, epoch: u64) {
        self.lanes.way.authorize(epoch);
    }

    /// The client epoch the link runs on now (a restart's new one once it took over).
    pub fn epoch(&self) -> Option<u64> { self.lanes.way.conn().map(|conn| conn.epoch()) }

    fn expires(&self) -> Option<u64> {
        self.server.then(|| self.heard().map_or(LONELY, |at| at.saturating_add(self.idle)))
    }

    fn flush(&mut self, now: u64) -> io::Result<()> {
        if self.server { self.lanes.timing.set_attended(self.heard().is_none_or(|at| now.saturating_sub(at) < UNATTENDED)); }
        let datagrams = self.lanes.datagrams(now)?;
        self.sent(&datagrams);
        self.link.send(datagrams)
    }

    /// Datagrams going to the peer, recorded (none go before there is one).
    fn sent(&mut self, _datagrams: &[Vec<u8>]) {
        #[cfg(feature = "capture")]
        if let Some(peer) = self.link.peer() {
            _datagrams.iter().for_each(|datagram| self.capture.datagram("datagrams", false, datagram, peer));
        }
    }
}

/// Envelopes as the link's frames: each sized.
#[cfg(feature = "capture")]
fn frames(envelopes: &[Envelope]) -> Vec<u8> {
    let mut bytes = Vec::new();
    envelopes.iter().for_each(|envelope| messages::wire::sized(&mut bytes, |out| envelope.write(out)));
    bytes
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _=self.link.close();
        #[cfg(feature = "capture")]
        self.capture.close();
    }
}

impl Link for Stream {
    fn taped(&mut self,tape:&crate::tape::Tape,inputs:&crate::io::Inputs)->io::Result<()>{self.link.taped(tape,"link",inputs)}
    fn restarted(&mut self) -> bool { std::mem::take(&mut self.lanes.restart) }
    fn authorized_restart(&mut self) -> bool { std::mem::take(&mut self.lanes.authorized_restart) }
    fn rto(&self) -> Option<u64> { self.lanes.rto() }
    fn report(&self) -> Option<messages::api::LocalLink> {
        let mut report = self.lanes.way.conn()?.report();
        let bytes = self.lanes.pending();
        report.queue = (self.lanes.queue.len() + self.lanes.pieces.len() + bytes.div_ceil(self.lanes.way.budget())) as u32;
        report.queue_bytes = (bytes + self.lanes.queue.bytes() + self.lanes.pieces.bytes()) as u64;
        report.expired = self.lanes.queue.expired;
        let traffic = self.link.traffic().expect("a UDP stream has a UDP socket");
        report.sent = traffic.sent;
        report.sent_bytes = traffic.sent_bytes;
        report.received = traffic.received;
        report.received_bytes = traffic.received_bytes;
        Some(report)
    }

    fn password(&mut self, enabled: bool) { self.lanes.password(enabled) }
    fn timing(&mut self, timing: &crate::timing::Timing) { self.lanes.timing(timing) }

    fn budget(&self, now: u64, class: Class) -> usize {
        self.lanes.budget(now, class)
    }

    fn busy(&self) -> BTreeSet<crate::surface::Stream> { self.lanes.busy() }

    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{self.link.descriptors()}

    fn deadline(&self, now: u64) -> Option<u64> {
        [self.lanes.deadline(now), self.expires()].into_iter().flatten().min()
    }

    /// The envelopes that came; None once the other side said bye (or, a server, no viewer came in time).
    fn receive(&mut self, now: u64, ready: &[(bool, bool)]) -> io::Result<Option<Vec<Envelope>>> {
        let mut got = Vec::new();
        if ready.first().is_some_and(|r| r.0) {
            let before = self.link.peer();
            let (lanes, mut failed) = (&mut self.lanes, None);
            #[cfg(feature = "capture")]
            let capture = &mut self.capture;
            self.link.receive(&mut self.buf, &mut |datagram, _from| {
                let epoch = lanes.way.conn().map(|c|c.epoch());
                #[cfg(feature = "capture")]
                if let Some(from) = _from { capture.datagram("datagrams", true, datagram, from); }
                match lanes.open(now, datagram) {
                    Ok((envelopes, fresh)) => {
                        if epoch.is_some() && epoch != lanes.way.conn().map(|c|c.epoch()) { got.clear(); }
                        got.extend(envelopes);
                        fresh
                    }
                    Err(error) => (failed = Some(error), false).1,
                }
            })?;
            if before.is_some() && before != self.link.peer() { self.lanes.way.reset(now) }
            if let Some(error) = failed {
                return Err(error);
            }
            #[cfg(feature = "capture")]
            if !got.is_empty() { self.capture.frames("link", true, &frames(&got)); }
        }
        if self.lanes.ended {
            // A server answers its viewer's bye only once its session is cleaned up (`end`, user 19264): the viewer's close
            // returns then.
            if self.server {
                // Its viewer learns its bye was taken (the acknowledgement) and waits for that cleanup.
                if self.lanes.heard_bye { self.flush(now)?; }
            } else if let Some(bye) = self.lanes.bye(now) {
                self.sent(std::slice::from_ref(&bye));
                self.link.send(vec![bye])?;
            }
            return Ok(None);
        }
        if self.expires().is_some_and(|at| now >= at) {
            return Ok(None);
        }
        self.flush(now)?;
        Ok(Some(got))
    }

    fn send(&mut self, now: u64, envelopes: Vec<Envelope>) -> io::Result<()> {
        #[cfg(feature = "capture")]
        if !envelopes.is_empty() { self.capture.frames("link", false, &frames(&envelopes)); }
        self.lanes.queue.now = now;
        envelopes.into_iter().for_each(|envelope| self.lanes.push(envelope));
        self.flush(now)
    }

    fn end(&mut self, now: u64) {
        // A server whose viewer said bye answers now, after its owner's cleanup.
        if self.server && self.lanes.heard_bye && let Some(bye) = self.lanes.bye(now) {
            self.sent(std::slice::from_ref(&bye));
            let _ = self.link.send(vec![bye]);
        }
        if !self.lanes.ended && self.link.peer().is_some() {
            let start = std::time::Instant::now();
            // RFC9000 section10.2: three PTO intervals, or earlier once the peer closed/acknowledged our close.
            let timeout = self.lanes.way.conn().map_or(0, |c| c.timeout());
            if let Some(bye) = self.lanes.bye(now) {
                self.sent(std::slice::from_ref(&bye));
                let _ = self.link.send(vec![bye]);
            }
            // Its waits and clock are the link's: a replay's are the recording's.
            for _ in 0.. {
                let Ok(elapsed) = self.link.elapsed(start) else { break };
                let current = now.saturating_add(elapsed);
                // A viewer waits for its server's own bye (its cleanup done), not only the acknowledgement of its close.
                let done = if self.server { self.lanes.ended } else { self.lanes.heard_bye };
                // Its close taken (acknowledged), a viewer waits out its server's cleanup too; a lost one keeps 3 PTO.
                let until = now.saturating_add(bye_wait(timeout, self.lanes.ended && !self.server));
                if done || current >= until { break; }
                let due = self.deadline(current).unwrap_or(until).min(until);
                let Ok(ready) = self.link.wait(Some(due.saturating_sub(current))) else { break };
                let Ok(elapsed) = self.link.elapsed(start) else { break };
                let received = self.receive(now.saturating_add(elapsed),&ready);
                if received.is_err() || self.server && !matches!(received, Ok(Some(_))) { break; }
            }
        }
        #[cfg(feature = "capture")]
        self.capture.close();
    }
}

#[cfg(test)]
#[path = "udp.test.rs"]
mod tests;

pub use udp_core::{conn, frame, key, pace, way};
pub(crate) use udp_core::stream::Ranges;
use udp_core::stream;
pub mod socket;
pub mod bind;

const WINDOW: u64 = 1 << 20;
const INCOMING_STREAMS: usize = 4096;
const INCOMING_BYTES: usize = 32 << 20;
const TAKEN_LIMIT: usize = 4096;

#[cfg(test)]
mod fixture;
