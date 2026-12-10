//! What a connection has in flight and what became of it: a record per datagram (what it carried, its class, when),
//! acknowledgments, losses (three later datagrams acked, or 9/8 RTT older than one that was), probe timeouts, the
//! in-flight cap and bulk data's pace. It never sees bytes: `Conn` seals and opens datagrams and tells it what went
//! out and what came back.

use crate::udp::conn::{Config, Item, class};
use crate::udp::pace::Pace;
use std::collections::BTreeMap;


/// The round-trip estimate the link measured: smoothed RTT, and the RTO (RTT + 4 RTTVAR), ms.
#[derive(Clone, Copy, Debug)]
pub struct Rtt {
    pub srtt: f64,
    pub rto: u64,
}

struct Sent {
    time: u64,
    size: usize,
    eliciting: bool,
    probe: bool,
    /// The most urgent class it carries.
    class: u8,
    items: Vec<Item>,
    /// What was delivered when it went out (pace.rs).
    stamp: (u64, u64),
    /// Once given up as lost: which resolution counted it (`resolutions` then), to take it back if it arrived.
    resolution: u64,
}

pub struct Flight {
    config: Config,
    pub(super) factor: u64,
    sent: BTreeMap<u64, Sent>,
    inflight: usize,
    /// Bulk data's pace.
    pace: Pace,
    acked: Option<u64>,
    /// When an ack last acknowledged something new.
    answered: Option<u64>,
    /// The highest sequence number sent.
    top: Option<u64>,
    probes: u32,
    probe: bool,
    /// When the last datagram that asked for an ack went out.
    eliciting: Option<u64>,
    /// The last 64 datagrams resolved, newest in bit 0: 1 lost, 0 acked.
    loss: u64,
    /// Records given up when too many were kept, for `expire`.
    dropped: Vec<Item>,
    /// Records given up as lost, kept while an ack may still name them (a path slower than the probe timeout, a
    /// reordering): one that does delivers what it carried, and its loss is taken back. At most `config.records`, none
    /// further below the newest acknowledged number than an ack reaches (`config.window`).
    gone: BTreeMap<u64, Sent>,
    /// Datagrams resolved so far (`loss` holds the last 64).
    resolutions: u64,
    /// Datagrams acked, lost; probe timeouts.
    pub counts: (u64, u64, u64),
    feedback: Vec<(usize, bool)>,
    pub unreliable: u64,
}

impl Flight {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            factor: 1,
            sent: BTreeMap::new(),
            inflight: 0,
            pace: Pace::default(),
            acked: None,
            answered: None,
            top: None,
            probes: 0,
            probe: false,
            eliciting: None,
            loss: 0,
            dropped: Vec::new(),
            gone: BTreeMap::new(),
            resolutions: 0,
            counts: (0, 0, 0),
            feedback: Vec::new(),
            unreliable: 0,
        }
    }

    /// Datagram `seq` went out now: `size` bytes carrying `items`, the most urgent of them of `class`.
    pub fn record(&mut self, now: u64, seq: u64, size: usize, eliciting: bool, class: u8, items: Vec<Item>) {
        self.top = Some(seq);
        if eliciting {
            self.probe = false;
            self.eliciting = Some(now);
            self.inflight += size;
        }
        if class >= class::STRUCTURE {
            self.pace.sent(now, size, self.floor());
        }
        let stamp = self.pace.stamp();
        self.sent.insert(seq, Sent { time: now, size, eliciting, probe: false, class, items, stamp, resolution: 0 });
        if self.sent.len() > self.config.records {
            let oldest = *self.sent.keys().next().unwrap();
            let mut lost = std::mem::take(&mut self.dropped);
            self.lose(oldest, &mut lost);
            self.dropped = lost;
        }
    }

    /// MTU probes consume the window but have their own timer and never measure application loss or delivery rate.
    pub fn record_probe(&mut self, now: u64, seq: u64, size: usize) {
        self.retain_probe(None);
        self.record(now, seq, size, false, class::CONTROL, Vec::new());
        self.sent.get_mut(&seq).expect("a new probe has its record").probe = true;
        self.inflight += size;
    }

    pub fn retain_probe(&mut self, pending: Option<u64>) {
        let gone: Vec<_> = self.sent.iter().filter(|(seq, s)| s.probe && Some(**seq) != pending).map(|(seq, _)| *seq).collect();
        for seq in gone { self.lose(seq, &mut Vec::new()) }
    }

    pub fn feedback(&mut self) -> Vec<(usize, bool)> { std::mem::take(&mut self.feedback) }

    pub fn delivery(&self) -> Option<u64> { self.pace.delivery() }
    pub fn last(&self) -> Option<u64> { self.eliciting }
    pub fn budget(&mut self, size: usize) { self.config.budget = size }

    /// An ack: the datagrams in `ranges` arrived (first and last number of each, newest first), `largest` the newest of
    /// them, which waited `delay` ms for the ack. Returns what they carried (delivered) and what the ack shows lost. The
    /// round trip is measured on the largest alone, less its wait (the others' waits are not known). It costs what is in
    /// flight in those ranges, not their length.
    pub fn ack(&mut self, now: u64, (largest, delay): (u64, u64), ranges: impl IntoIterator<Item = (u64, u64)>, rtt: Rtt) -> (Vec<Item>, Vec<Item>) {
        let (mut delivered, mut lost) = (Vec::new(), Vec::new());
        // An ack for a number never sent is bogus (only a buggy peer holding the key sends one).
        if self.top.is_none_or(|top| largest > top) {
            return (delivered, lost);
        }
        let mut seqs = Vec::new();
        for (first, last) in ranges {
            let start = seqs.len();
            seqs.extend(self.sent.range(first..=last).map(|(seq, _)| *seq).chain(self.gone.range(first..=last).map(|(seq, _)| *seq)));
            seqs[start..].sort_unstable_by(|a, b| b.cmp(a));
        }
        let (mut fresh, mut late) = (false, false);
        for seq in seqs {
            // Given up, but it arrived: what it carried is delivered (each transmission has its own number, so its round
            // trip is its own), and it was no loss. The probe timeout's backoff stays (Karn's rule): only an ack of a
            // datagram still awaited shows the timeout is long enough, else a probe acked just after its timeout
            // probes again at once, without end.
            if let Some(sent) = self.gone.remove(&seq) {
                self.unlose(&sent);
                self.feedback.push((sent.size, true));
                let sample = (seq == largest).then(|| now.saturating_sub(sent.time)).map(|raw| self.pace.unwait(raw, delay));
                let (floor, ceiling) = (self.floor(), self.config.inflight / 2);
                self.pace.acked(now, sent.size, sent.stamp, sample, (floor, ceiling), false);
                late = true;
                delivered.extend(sent.items);
                continue;
            }
            if let Some(sent) = self.sent.remove(&seq) {
                if sent.probe { self.inflight -= sent.size; }
                if sent.eliciting {
                    self.feedback.push((sent.size, true));
                    self.resolved(false);
                    self.inflight -= sent.size;
                    let (floor, ceiling) = (self.floor(), self.config.inflight / 2);
                    let used = 2 * self.inflight >= self.pace.window(floor, ceiling);
                    let sample = (seq == largest).then(|| now.saturating_sub(sent.time)).map(|raw| self.pace.unwait(raw, delay));
                    self.pace.acked(now, sent.size, sent.stamp, sample, (floor, ceiling), used);
                    fresh = true;
                }
                delivered.extend(sent.items);
            }
        }
        if fresh {
            self.probes = 0;
        }
        if fresh || late {
            self.answered = Some(now);
        }
        self.acked = Some(self.acked.map_or(largest, |a| a.max(largest)));
        // No ack names a number further back than its window.
        let reach = largest.saturating_sub(self.config.window);
        for _ in 0..self.gone.len() {
            if self.gone.first_key_value().is_none_or(|(seq, _)| *seq >= reach) { break }
            self.gone.pop_first();
        }
        self.detect(now, rtt, &mut lost);
        (delivered, lost)
    }

    fn resolved(&mut self, lost: bool) {
        if lost {
            self.counts.1 += 1;
        } else {
            self.counts.0 += 1;
        }
        self.loss = self.loss << 1 | u64::from(lost);
        self.resolutions += 1;
    }

    /// A datagram counted lost arrived after all: counted acknowledged instead, in the recent loss too.
    fn unlose(&mut self, sent: &Sent) {
        (self.counts.0, self.counts.1) = (self.counts.0 + 1, self.counts.1.saturating_sub(1));
        let back = self.resolutions - 1 - sent.resolution;
        if back < 64 { self.loss &= !(1 << back); }
        if !sent.items.is_empty() && sent.items.iter().all(|i| *i == Item::Once) { self.unreliable = self.unreliable.saturating_sub(1) }
    }

    /// Declares lost what is three datagrams older than the newest acked, or older than it by 9/8 RTT.
    fn detect(&mut self, now: u64, rtt: Rtt, lost: &mut Vec<Item>) {
        let Some(acked) = self.acked else { return };
        let delay = loss_delay(rtt);
        let gone: Vec<u64> = self.sent.range(..acked).filter(|(seq, s)| acked - **seq >= 3 || s.time + delay <= now).map(|(seq, _)| *seq).collect();
        for seq in gone {
            self.lose(seq, lost);
        }
    }

    fn lose(&mut self, seq: u64, lost: &mut Vec<Item>) {
        if let Some(mut sent) = self.sent.remove(&seq) {
            if sent.probe { self.inflight -= sent.size; }
            // Only what asks for an ack counts: an ack alone is acknowledged only when something else goes back.
            if sent.eliciting {
                self.feedback.push((sent.size, false));
                if !sent.items.is_empty() && sent.items.iter().all(|i| *i == Item::Once) { self.unreliable += 1 }
                self.resolved(true);
                self.inflight -= sent.size;
            }
            lost.extend(sent.items.iter().cloned());
            if sent.eliciting && !sent.probe {
                sent.resolution = self.resolutions - 1;
                self.gone.insert(seq, sent);
                if self.gone.len() > self.config.records { self.gone.pop_first(); }
            }
        }
    }

    /// The probe timeout: for data a person waits for RTT + 2 RTTVAR, else RTT + 4 RTTVAR (the RTO), plus the ack delay
    /// (a probe too early costs a small datagram, one too late costs the person). Then, while urgent data waits and the
    /// peer acked recently, every half RTT (a lossy link keeps losing: what gets through is what is sent often); else
    /// doubling.
    fn pto(&self, rtt: Rtt) -> u64 {
        let (low, high) = self.config.probe;
        let urgent = self.sent.values().any(|s| s.eliciting && s.class <= class::FOCUSED);
        let deviations = if urgent { 2.0 } else { 4.0 };
        // The path's own timeout, however long: one cut short of its round trip gives up every datagram before its ack.
        let base = ((rtt.srtt + deviations * (rtt.rto as f64 - rtt.srtt) / 4.0).ceil() as u64 + self.config.ack_delay).clamp(low, CEILING);
        let recent = self.answered.is_some_and(|a| self.eliciting.unwrap_or(0) < a + self.config.urgent);
        let wait = if self.probes == 0 { base } else if urgent && recent {
            ((rtt.srtt / 2.0) as u64).clamp(low, base)
        } else { base.saturating_mul(1 << self.probes.min(16)).min(high.max(base)) };
        let interactive = self.sent.values().any(|s| s.eliciting && s.class <= class::FOCUSED && s.items.iter().any(|i| matches!(i, Item::Stream { .. })));
        wait.saturating_mul(if interactive { 1 } else { self.factor })
    }

    /// Losses found by time, and the probe timeout: returns what to send again. On a probe timeout every datagram that
    /// asked for an ack at least a timeout ago is given up (a fade or an outage took them all; the probes that follow
    /// carry whatever of their content is still needed, at once, rather than one datagram per round trip).
    pub fn expire(&mut self, now: u64, rtt: Rtt) -> Vec<Item> {
        let mut lost = std::mem::take(&mut self.dropped);
        self.detect(now, rtt, &mut lost);
        if self.probe_at(rtt).is_some_and(|at| now >= at) {
            let timeout = self.pto(rtt);
            self.probes += 1;
            self.counts.2 += 1;
            self.probe = true;
            let gone: Vec<u64> = self.sent.iter().filter(|(_, s)| s.eliciting && s.time + timeout <= now).map(|(seq, _)| *seq).collect();
            for seq in gone {
                self.lose(seq, &mut lost);
            }
        }
        lost
    }

    fn probe_at(&self, rtt: Rtt) -> Option<u64> {
        let pending = self.sent.values().any(|s| s.eliciting);
        pending.then(|| self.eliciting.unwrap_or(0) + self.pto(rtt))
    }

    /// When `expire` has something to do.
    pub fn deadline(&self, rtt: Rtt) -> Option<u64> {
        let delay = loss_delay(rtt);
        let loss = self.acked.and_then(|acked| self.sent.range(..acked).map(|(_, s)| s.time + delay).min());
        loss.into_iter().chain(self.probe_at(rtt)).min()
    }

    /// When data of `class` may go out: now (`Some(0)`) when the in-flight cap has room, bulk classes also after
    /// their pace and within the bulk window (pace.rs); None until acks make room. A probe may always go.
    pub fn when(&self, class: u8) -> Option<u64> {
        if self.probe {
            return Some(0);
        }
        if self.inflight + self.config.budget > self.config.inflight {
            return None;
        }
        // Everything in flight counts (keys and screens queue at the bottleneck too); below the window one more
        // datagram may go, whatever its size.
        let room = self.inflight < self.pace.window(self.floor(), self.config.inflight / 2);
        // What a person waits for goes at once (keys, commands, events: small). Screens and bulk work go within the
        // window, spread over the round trip at the measured delivery rate (pace.rs): a window sent at once would
        // queue at the path's bottleneck for as long as the round trip. Spec mosh.md: only the latest state, never a
        // backlog of stale ones: a screen that cannot go yet is replaced by the next (udp.rs `busy`); screens go
        // before bulk work (their class waits first, udp.rs `datagrams`).
        if class < class::STRUCTURE {
            return Some(0);
        }
        // A screen's few datagrams (a key's echo: its root and a chunk or two) go together whatever was measured, as
        // TCP's initial window lets ten segments go: paced at an idle path's measured rate, the third of them waited
        // a whole round trip.
        if class < class::SCROLLBACK && self.inflight < SCREEN * self.config.budget {
            return Some(0);
        }
        room.then(|| self.pace.when())
    }

    /// Bulk data may always keep two datagrams in flight, whatever was measured (pace.rs).
    fn floor(&self) -> usize {
        2 * self.config.budget
    }

    /// A probe is due: the next datagram must ask for an ack.
    pub fn probing(&self) -> bool {
        self.probe
    }

    /// Of the last 64 datagrams resolved, how many were lost.
    pub fn loss(&self) -> u32 {
        self.loss.count_ones()
    }

    pub fn inflight(&self) -> usize {
        self.inflight
    }

}

/// The longest probe timeout, ms (as long as the link's longest RTO, ssp's).
const CEILING: u64 = 60_000;

/// Datagrams of screens that may be in flight whatever the window (RFC 6928's initial window).
const SCREEN: usize = 10;

fn loss_delay(rtt: Rtt) -> u64 {
    ((rtt.srtt * 9.0 / 8.0) as u64).max(1)
}

#[cfg(test)]
#[path = "flight.test.rs"]
mod tests;
