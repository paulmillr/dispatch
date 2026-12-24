//! One side of one epoch of a UDP connection: datagrams in and out (ssp's `Link`: AEAD, sequence numbers, the
//! timestamp echo that measures the RTT), acknowledgments, loss detection, probes, copies of small urgent datagrams
//! and the in-flight cap. It knows what each datagram carried only as `Item`s, which the caller made; it reports them
//! back delivered or lost.

use crate::flight::{Flight, Rtt};
use crate::frame::{Ack, Frame, Ping};
use crate::{set, wire};
use ssp::datagram::{Aead, Link};
use ssp::transport::{self, Role};
use std::collections::{BTreeMap, BTreeSet};

/// Raw report bytes offered before data in one packet.
pub fn allowance(budget: usize) -> usize {
    budget / 4
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Largest datagram (whole UDP payload).
    pub budget: usize,
    /// Datagrams an ack describes below its largest.
    pub window: u64,
    /// Latest ack after a datagram that asks for one, ms.
    pub ack_delay: u64,
    /// The shortest probe timeout, and the longest its backoff grows to (the path's own timeout when that is longer:
    /// flight.rs `pto`), ms.
    pub probe: (u64, u64),
    /// Urgent data keeps being probed at half the RTT (at least `probe.0`) while the peer acked something within
    /// this long, ms; past it, probes back off to `probe.1` like the rest.
    pub urgent: u64,
    /// When at least this many of the last 64 datagrams resolved were lost, small datagrams the person waits for are
    /// sent again a quarter RTT later.
    pub copy: u32,
    /// A ping after this long without sending, ms (0: never).
    pub heartbeat: u64,
    /// Most bytes in flight (below the acknowledgment window and the records kept, in datagrams; bulk data has half,
    /// and a scavenger's window within it, pace.rs).
    pub inflight: usize,
    /// RTT estimate before the first sample, ms.
    pub srtt: u64,
    /// Most datagrams kept in flight records (the oldest is given up as lost past it).
    pub records: usize,
    /// Pad datagrams to size buckets (README "Datagram": sizes tell an observer little).
    pub pad: bool,
    /// The codec bodies are compressed with (its flag, wire.rs); every one is read.
    pub codec: u8,
}

pub const CONFIG: Config = Config {
    budget: 1200,
    window: 4096,
    ack_delay: 25,
    probe: (20, 1000),
    urgent: 10_000,
    copy: 2,
    heartbeat: 0,
    inflight: 3072 * 1200,
    srtt: 200,
    records: 4096,
    pad: true,
    codec: wire::ZSTD,
};
/// A viewer's: a heartbeat every 3 s keeps NAT mappings and tells it the host is there.
pub const VIEWER: Config = Config { heartbeat: 3000, ..CONFIG };

/// Acks that list a number before it is left out (`Conn::send`): the peer has it unless every one of them was lost.
const TOLD: u32 = 8;

/// Datagrams at most this large are always copied when the link loses; larger ones (a menu, a screen) take a token
/// from a bucket of `COPIES` refilled at `COPIES` per second, so a flood never doubles the traffic.
const SMALL: usize = 300;
const COPIES: u64 = 20;

/// Priority classes, most urgent first (README "Priorities and timers"). Data of `FOCUSED` and above is probed every
/// half RTT while it waits; `INPUT` and above is copied under loss.
pub mod class {
    pub const CONTROL: u8 = 0;
    pub const INPUT: u8 = 1;
    pub const EVENT: u8 = 2;
    pub const FOCUSED: u8 = 3;
    pub const STRUCTURE: u8 = 4;
    pub const PANES: u8 = 5;
    pub const SCROLLBACK: u8 = 6;
    pub const FILES: u8 = 7;
    pub const BACKGROUND: u8 = 8;
}

/// What a datagram carried, as its sender tracks it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Stream { object: u16, kind: u8, start: u64, end: u64 },
    /// A notification: accounted for, never retransmitted or copied by the link.
    Once,
    /// A once-notification (spec "Mosh") by its lanes' number: sent again when lost, until its lifetime ends.
    Again(u64),
    Fragment { number: u64, start: u64, end: u64 },
    /// The owner's close, retried until acknowledged.
    Bye,
}

/// A frame offered for the next datagram, and what it carries.
pub struct Candidate {
    pub frame: Vec<u8>,
    pub item: Option<Item>,
    /// It asks for an ack (everything but acknowledgments, which ride along).
    pub eliciting: bool,
    /// Its priority class (`class`).
    pub class: u8,
}

impl Candidate {
    pub fn new(frame: Frame, item: Option<Item>, class: u8) -> Self {
        let mut bytes = Vec::new();
        frame.encode(&mut bytes);
        Self { frame: bytes, item, eliciting: frame.eliciting(), class }
    }
}

/// Maps the packer's selected prefix back to the original candidates, including omitted untracked reports.
fn prefix(offered: &[usize], n: usize) -> usize {
    assert!(n <= offered.len(), "packed prefix exceeds offered candidates");
    offered[..n].last().map_or(0, |i| i + 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    Datagram(transport::Drop),
    /// Authentic, but its body does not decode.
    Body,
}

/// What a received datagram brought.
#[derive(Debug, Default)]
pub struct Opened {
    pub frames: Vec<Frame>,
    /// Types of frames this version does not know.
    pub unknown: Vec<u8>,
    pub delivered: Vec<Item>,
    pub lost: Vec<Item>,
    /// Newer than every datagram before it (a server follows its source).
    pub fresh: bool,
}

/// A small input datagram's plaintext, to send again at `due`.
struct Copy {
    due: u64,
    plain: Vec<u8>,
    items: Vec<Item>,
}

/// Counters for reports and invariants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub sent: u64,
    pub bytes: u64,
    pub acked: u64,
    pub lost: u64,
    pub probes: u64,
    pub copies: u64,
    pub mtu_probes: u64,
    pub received: u64,
    pub received_bytes: u64,
    pub lost_unreliable: u64,
}

pub struct Conn<E> {
    config: Config,
    epoch: u64,
    link: Link<E>,
    overhead: usize,
    largest: Option<u64>,
    /// When the largest arrived (an ack says how long it waited).
    arrived: u64,
    got: BTreeSet<u64>,
    /// The numbers of `got` the peer may not know we have, each with its arrival's turn (`arrivals` then) and how many
    /// acks listed it: what an ack lists. One that went in an ack the peer acknowledged is known, and no longer listed
    /// (`ack`); one that went in `TOLD` acks is left out (a one-way flow's acks ask for nothing, so the peer never says
    /// it has them).
    unlisted: BTreeMap<u64, (u64, u32)>,
    arrivals: u64,
    /// Our datagrams that carried an ack, by number, each with `arrivals` when it went: once the peer has one, the
    /// numbers that arrived before it are known to it.
    told: BTreeMap<u64, u64>,
    /// An ack must go out by then (something that asked for one arrived).
    due: Option<u64>,
    /// Datagrams that asked for an ack since the last one sent.
    owed: u32,
    flight: Flight,
    last: Option<u64>,
    copies: Vec<Copy>,
    /// Tokens for copies of larger datagrams (thousandths), and when they were last refilled.
    tokens: (u64, u64),
    exhausted: bool,
    stats: Stats,
    codecs: wire::Codecs,
    mtu: Option<ssp::mtu::Mtu>,
    measurement: u64,
    factor: u64,
    padding: Option<crate::key::Padding>,
}

impl<E: Aead> Conn<E> {
    pub fn new(aead: E, role: Role, epoch: u64, config: Config) -> Self {
        let link_config = transport::Config {
            stamp: 2,
            budget: config.budget,
            receive: 65_507,
            slots: 1,
            message: config.budget,
            srtt: config.srtt,
            rto: (1, 60_000),
            sample: 30_000,
            fresh: 1000,
            congestion: 0,
            blocks: 1 << 47,
        };
        let link = Link::new(aead, role, link_config);
        let overhead = wire::epoch_len(epoch) + link.overhead();
        Self {
            config,
            epoch,
            link,
            overhead,
            largest: None,
            arrived: 0,
            got: BTreeSet::new(),
            unlisted: BTreeMap::new(),
            arrivals: 0,
            told: BTreeMap::new(),
            due: None,
            owed: 0,
            flight: Flight::new(config),
            last: None,
            copies: Vec::new(),
            tokens: (COPIES * 1000, 0),
            exhausted: false,
            codecs: wire::Codecs::new(config.codec),
            stats: Stats::default(),
            mtu: None,
            measurement: 0,
            factor: 1,
            padding: None,
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Takes a datagram (without its epoch, which chose this connection).
    pub fn open(&mut self, now: u64, data: &[u8]) -> Result<Opened, Drop> {
        let (opened, payload) = self.link.open(now, false, data).map_err(Drop::Datagram)?;
        let body = wire::open(payload, &mut self.codecs).ok_or(Drop::Body)?;
        self.stats.received += 1;
        self.stats.received_bytes += (data.len() + wire::epoch_len(self.epoch)) as u64;
        let seq = opened.seq;
        let mut out = Opened { fresh: opened.fresh, ..Opened::default() };
        let mut eliciting = false;
        let mut acknowledged = false;
        for frame in crate::frame::frames(&body) {
            match frame {
                // The sender emits one ACK per packet. Ignore extras while keeping later data frames.
                Some(Ok(Frame::Ack(ack))) => {
                    if !acknowledged { self.ack(now, &ack, &mut out); }
                    acknowledged = true;
                }
                Some(Ok(frame)) => {
                    eliciting |= frame.eliciting();
                    out.frames.push(frame);
                }
                Some(Err(kind)) => {
                    eliciting = true;
                    out.unknown.push(kind);
                }
                None => break,
            }
        }
        let gap = self.largest.is_some_and(|l| seq != l + 1);
        if self.largest.is_none_or(|l| seq > l) {
            (self.largest, self.arrived) = (Some(seq), now);
        }
        if self.got.insert(seq) {
            self.unlisted.insert(seq, (self.arrivals, 0));
            self.arrivals += 1;
        }
        let floor = self.largest.unwrap().saturating_sub(self.config.window);
        while self.got.first().is_some_and(|s| *s < floor) { self.got.pop_first(); }
        while self.unlisted.first_key_value().is_some_and(|(s, _)| *s < floor) { self.unlisted.pop_first(); }
        if eliciting {
            self.owed += 1;
            let at = if gap || self.owed >= 2 { now } else { now + self.config.ack_delay };
            self.due = Some(self.due.map_or(at, |d| d.min(at)));
        }
        Ok(out)
    }

    fn prune_told(&mut self, largest: u64) {
        let floor = largest.saturating_sub(self.config.window);
        while self.told.len() > self.config.records || self.told.first_key_value().is_some_and(|(&seq, _)| seq < floor) {
            self.told.pop_first();
        }
    }

    fn ack(&mut self, now: u64, ack: &Ack, out: &mut Opened) {
        self.prune_told(ack.largest);
        let Some(runs) = set::runs(&ack.set, self.config.window) else { return };
        // Numbers, newest first: the largest, then each run of members (distances back from it).
        let ranges: Vec<(u64, u64)> = std::iter::once((ack.largest, ack.largest))
            .chain(runs.iter().filter(|(near, _)| *near <= ack.largest).map(|(near, far)| (ack.largest.saturating_sub(*far), ack.largest - near))).collect();
        if let Some(mtu) = &mut self.mtu && let Some(probe) = mtu.pending() && ranges.iter().any(|(first, last)| (*first..=*last).contains(&probe)) { mtu.acked(now, probe) }
        // The peer has our acks of these datagrams: what arrived before the latest of them is known to it.
        let known = ranges.iter().flat_map(|(first, last)| self.told.range(first..=last).map(|(_, turn)| *turn)).max();
        if let Some(known) = known {
            self.unlisted.retain(|_, (turn, _)| *turn >= known);
            while self.told.first_key_value().is_some_and(|(_, turn)| *turn <= known) { self.told.pop_first(); }
        }
        let (delivered, lost) = self.flight.ack(now, (ack.largest, ack.delay), ranges, self.rtt());
        self.feedback(now);
        out.delivered.extend(delivered);
        out.lost.extend(lost);
    }

    fn rtt(&self) -> Rtt {
        Rtt { srtt: self.link.srtt(), rto: self.link.rto() }
    }

    /// Losses found by time, and the probe timeout: returns what to send again (flight.rs).
    pub fn expire(&mut self, now: u64) -> Vec<Item> {
        let rtt = self.rtt();
        let lost = self.flight.expire(now, rtt);
        self.feedback(now);
        if let Some(mtu) = &mut self.mtu {
            mtu.probe(now);
            self.flight.retain_probe(mtu.pending());
        }
        lost
    }

    fn feedback(&mut self, now: u64) {
        for (size, delivered) in self.flight.feedback() {
            if let Some(mtu) = &mut self.mtu {
                if delivered { mtu.delivered(size) } else { mtu.lost(now, size) }
            }
        }
        self.flight.budget(self.budget());
    }

    fn heartbeat_at(&self) -> Option<u64> {
        let heartbeat = (self.config.heartbeat > 0).then(|| self.last.unwrap_or(0) + self.config.heartbeat.saturating_mul(self.factor));
        let sampled = self.link.measured().map_or(0, |(_, at)| at).max(self.flight.last().unwrap_or(0));
        let measurement = (self.measurement > 0).then(|| sampled + self.measurement.saturating_mul(self.factor));
        heartbeat.into_iter().chain(measurement).min()
    }

    /// When `expire`, `copies` or `send` next has something to do on their own.
    pub fn deadline(&self) -> Option<u64> {
        let copy = self.copies.iter().map(|c| c.due).min();
        let mtu = self.mtu.as_ref().and_then(|m| m.deadline()).filter(|_| self.flight.when(class::CONTROL).is_some());
        [self.due, self.flight.deadline(self.rtt()), self.heartbeat_at(), copy, mtu].into_iter().flatten().min()
    }

    /// When data of `class` may go out (flight.rs).
    pub fn when(&self, class: u8) -> Option<u64> {
        self.flight.when(class)
    }

    /// Whether data of `class` may go out now.
    pub fn room(&self, class: u8, now: u64) -> bool {
        self.when(class).is_some_and(|at| at <= now)
    }

    /// Seals a plaintext as the next datagram and keeps its record: the datagram and its number.
    fn seal(&mut self, now: u64, plain: &mut [u8], eliciting: bool, class: u8, items: Vec<Item>, probe: bool) -> Option<(Vec<u8>, u64)> {
        if let Some(padding) = &mut self.padding {
            let reader = &mut crate::frame::Reader::new(plain);
            reader.u8().expect("a packet has codec flags");
            let size = reader.varint().expect("a packet has its body length") as usize;
            reader.take(size).expect("a packet holds its body");
            let start = plain.len() - reader.rest().len();
            padding.fill(&mut plain[start..]);
        }
        let mut datagram = Vec::with_capacity(self.config.budget);
        crate::frame::varint(&mut datagram, &self.epoch);
        let start = datagram.len();
        if self.link.seal(now, plain, &mut datagram).is_err() {
            self.exhausted = true;
            return None;
        }
        let seq = u64::from_be_bytes(datagram[start..start + 8].try_into().unwrap()) & (u64::MAX >> 1);
        self.last = Some(now);
        self.stats.sent += 1;
        self.stats.bytes += datagram.len() as u64;
        if probe {
            self.flight.record_probe(now, seq, datagram.len());
            self.mtu.as_mut().expect("MTU probe has discovery enabled").sent(now, seq, self.link.rto() + self.config.ack_delay);
            self.stats.mtu_probes += 1;
        } else { self.flight.record(now, seq, datagram.len(), eliciting, class, items); }
        Some((datagram, seq))
    }

    /// The copies due now: small urgent datagrams sent again (new sequence numbers, same content).
    pub fn copies(&mut self, now: u64) -> Vec<Vec<u8>> {
        let (due, later): (Vec<Copy>, Vec<Copy>) = std::mem::take(&mut self.copies).into_iter().partition(|c| c.due <= now);
        self.copies = later;
        let budget = self.budget().saturating_sub(self.overhead);
        due.into_iter()
            .filter(|c| c.plain.len() <= budget)
            .filter_map(|mut c| {
                self.stats.copies += 1;
                self.seal(now, &mut c.plain, true, class::INPUT, c.items, false).map(|(datagram, _)| datagram)
            })
            .collect()
    }

    /// The next datagram: an ack when one is owed, then the longest prefix of `candidates` that fits (when there is
    /// room), a ping when a probe or heartbeat is due and nothing else asks for an ack. None when nothing in it would
    /// ask for an ack and no ack is due yet, unless a tracked passive prefix must go before ready data. Returns the
    /// prefix consumed; untracked reports past their share, or excluding a full data frame, are omitted.
    pub fn send(&mut self, now: u64, candidates: &[Candidate]) -> Option<(Vec<u8>, usize)> {
        if self.exhausted {
            return None;
        }
        if self.room(class::CONTROL, now) && let Some(size) = self.mtu.as_mut().and_then(|mtu| mtu.probe(now)) {
            let ping = Candidate::new(Frame::Ping(Ping {}), None, class::CONTROL);
            let mut plain = wire::seal(&ping.frame, &mut self.codecs, self.overhead, size, false);
            plain.resize(size - self.overhead, 0);
            return self.seal(now, &mut plain, true, class::CONTROL, Vec::new(), true).map(|(d, _)| (d, 0));
        }
        let mut frames = Vec::new();
        let budget = self.budget();
        // An ack rides on anything sent while one is owed; alone, it waits for its delay.
        let (owed, due) = (self.owed > 0, self.due.is_some_and(|d| d <= now));
        if let Some(largest) = self.largest.filter(|_| owed) {
            let members: Vec<u64> = self.unlisted.keys().rev().filter(|s| **s != largest).map(|s| largest - s).collect();
            let mut bytes = Vec::new();
            set::encode(&members, &mut bytes);
            let delay = now.saturating_sub(self.arrived);
            frames.push(Candidate::new(Frame::Ack(Ack { largest, set: bytes, delay }), None, class::CONTROL).frame);
        }
        let head = frames.len();
        // Only what a datagram could hold, compressed as well as any frames are (`wire::pack` reads no further).
        let (mut raw, mut acks) = (0, 0);
        let mut offered = Vec::new();
        for (i, candidate) in candidates.iter().enumerate() {
            if !self.room(candidate.class, now) || raw > wire::LIMIT {
                break;
            }
            if !candidate.eliciting && candidate.item.is_none() {
                if acks + candidate.frame.len() > allowance(self.budget()) {
                    continue;
                }
                acks += candidate.frame.len();
            }
            raw += candidate.frame.len();
            offered.push(i);
            frames.push(candidate.frame.clone());
        }
        let (mut plain, mut n) = wire::pack(&frames, &mut self.codecs, self.overhead, budget, self.config.pad);
        let mut taken = prefix(&offered, n.saturating_sub(head));
        let waiting = candidates[taken..].iter().any(|c| c.eliciting && self.room(c.class, now));
        if waiting && !candidates[..taken].iter().any(|c| c.eliciting) && offered.iter().any(|i| !candidates[*i].eliciting && candidates[*i].item.is_none()) {
            offered.retain(|i| candidates[*i].eliciting || candidates[*i].item.is_some());
            frames.truncate(head);
            frames.extend(offered.iter().map(|i| candidates[*i].frame.clone()));
            (plain, n) = wire::pack(&frames, &mut self.codecs, self.overhead, budget, self.config.pad);
            taken = prefix(&offered, n.saturating_sub(head));
        }
        let mut eliciting = candidates[..taken].iter().any(|c| c.eliciting);
        let heartbeat = self.heartbeat_at().is_some_and(|at| now >= at);
        let acked = head > 0 && n >= head;
        if !eliciting && (self.flight.probing() || heartbeat) {
            let header = head.min(n);
            frames.truncate(n);
            frames.insert(header, Candidate::new(Frame::Ping(Ping {}), None, class::CONTROL).frame);
            (plain, n) = wire::pack(&frames, &mut self.codecs, self.overhead, budget, self.config.pad);
            taken = prefix(&offered, n.saturating_sub(header + 1));
            eliciting = n > header;
        }
        if !eliciting && !due && !(waiting && (acked || candidates[..taken].iter().any(|c| c.item.is_some()))) {
            return None;
        }
        let class = candidates[..taken].iter().filter(|c| c.eliciting).map(|c| c.class).min().unwrap_or(class::BACKGROUND);
        let items: Vec<Item> = candidates[..taken].iter().filter_map(|c| c.item.clone()).collect();
        let (tokens, at) = self.tokens;
        self.tokens = ((tokens + now.saturating_sub(at) * COPIES).min(COPIES * 1000), now);
        let affordable = plain.len() <= SMALL || self.tokens.0 >= 1000;
        if !items.iter().any(|i| matches!(i, Item::Once | Item::Again(_) | Item::Fragment { .. })) && class <= class::FOCUSED && affordable && self.flight.loss() >= self.config.copy {
            if plain.len() > SMALL {
                self.tokens.0 -= 1000;
            }
            let later = ((self.link.srtt() / 4.0) as u64).clamp(5, 50);
            self.copies.push(Copy { due: now + later, plain: plain.clone(), items: items.clone() });
        }
        let (datagram, seq) = self.seal(now, &mut plain, eliciting, class, items, false)?;
        if acked {
            (self.owed, self.due) = (0, None);
            self.told.insert(seq, self.arrivals);
            self.prune_told(seq);
            for (_, times) in self.unlisted.values_mut() { *times += 1 }
            self.unlisted.retain(|_, (_, times)| *times < TOLD);
        }
        Some((datagram, taken))
    }

    /// When the last fresh datagram arrived.
    pub fn heard(&self) -> Option<u64> {
        self.link.heard()
    }

    /// The smoothed round trip measured so far, ms.
    pub fn srtt(&self) -> Option<f64> { self.link.measured().map(|(srtt, _)| srtt) }

    pub fn timeout(&self) -> u64 { self.link.rto().saturating_add(self.config.ack_delay) }

    /// Closing retains authentication and loss tracking, without old application copies or background probes.
    pub fn end(&mut self) {
        self.mtu = None;
        self.flight.retain_probe(None);
        self.copies.clear();
        self.config.heartbeat = 0;
        self.measurement = 0;
        self.factor = 1;
        self.flight.factor = 1;
        self.due = self.due.map(|_|0);
    }

    /// Largest datagram.
    pub fn budget(&self) -> usize {
        self.mtu.as_ref().map_or(self.config.budget, |mtu| mtu.budget())
    }

    /// Enable padded path discovery up to a UDP payload ceiling. The socket must disable IP fragmentation.
    pub fn discover(&mut self, maximum: usize) { self.mtu = Some(ssp::mtu::Mtu::new(self.config.budget, maximum)); }
    pub fn discovery(&self) -> bool { self.mtu.is_some() }
    pub fn padding(&mut self, padding: crate::key::Padding) { self.padding = Some(padding) }

    pub fn background(&mut self, factor: u64) {
        assert!(factor > 0, "background factor is positive");
        self.factor = factor;
        self.flight.factor = factor;
        self.measurement = 3000;
        if let Some(mtu) = &mut self.mtu { mtu.background(factor) }
    }

    pub fn report(&self) -> messages::api::LocalLink {
        let stats = self.stats();
        let measured = self.link.measured();
        let resolved = (stats.acked + stats.lost).min(64);
        messages::api::LocalLink {
            udp: true, rtt: measured.map(|(r, _)| r.ceil() as u32), rto: measured.map(|_| self.timeout() as u32),
            loss: (resolved > 0).then(|| f64::from(self.loss()) / resolved as f64), delivery: self.flight.delivery(),
            inflight: self.inflight() as u64, sent: stats.sent, sent_bytes: stats.bytes, received: stats.received, received_bytes: stats.received_bytes,
            lost: stats.lost, lost_unreliable: stats.lost_unreliable, mtu: self.budget() as u32, mtu_probes: stats.mtu_probes,
            ..Default::default()
        }
    }

    pub fn reset(&mut self, now: u64) { if let Some(mtu) = &mut self.mtu { mtu.reset(now) } }

    /// Bytes in flight.
    pub fn inflight(&self) -> usize {
        self.flight.inflight()
    }

    /// Of the last 64 datagrams resolved, how many were lost.
    pub fn loss(&self) -> u32 {
        self.flight.loss()
    }

    /// Counters for reports and invariants.
    pub fn stats(&self) -> Stats {
        let (acked, lost, probes) = self.flight.counts;
        Stats { acked, lost, probes, lost_unreliable: self.flight.unreliable, ..self.stats }
    }
}

#[cfg(test)]
#[path = "conn.test.rs"]
mod tests;
