//! The pace of screens and bulk data (scrollback, files, images): a scavenger. What a person waits for (keys, screens)
//! shares the path's bottleneck with it, and a queue there delays both; so everything in flight while they go is kept to
//! the bottleneck's rate times (round trip + `QUEUE`): at most `QUEUE` ms of queue. The queue is measured: the least
//! round trip of the last round minus the path's own (jitter only adds delay, so the least of a round is its queue).
//! The path's own round trip is the least of rounds' least (the least single sample is a lucky one under jitter, which
//! a round seldom matches), kept while a round matches it again within ten seconds; else screens and bulk data stop
//! for two round trips, so whatever they had queued drains, and the least of the last round is the path's own again (a
//! standing queue would otherwise pass for the path's delay, and grow); one that differs from the old by more than
//! `QUEUE` is a new path, whose rate is found again by a quarter a round. Once per round, while the queue is under half
//! of `QUEUE`, the window grows: by a quarter until a queue was first seen (a transfer finds the bottleneck's rate
//! within a few dozen round trips, overshooting by at most a quarter of the round trip, once), then by the rate times
//! half of `QUEUE` (a faster path is found, never by more than that much queue); it starts at the rate measured (what
//! the screens' traffic showed) times the round trip. Once the queue is over `QUEUE` the window falls back to rate
//! times (round trip + `QUEUE`). Data goes out at the window per round trip, spread evenly. Loss is not taken as a sign of congestion: lossy
//! links lose without being full. Keys and commands are not paced (they are small, and nothing must hold them back);
//! screens are (udp.rs: a pane's newest one goes, never a backlog; a flood's screens at once would queue for a whole
//! window at the bottleneck, in front of the echo a person waits for). Delivery
//! rate: bytes acknowledged between a datagram's send and its ack, over that time (as BBR measures it), the best of the
//! last ten round trips.

use std::collections::VecDeque;

/// Queueing delay bulk data may add to what a person waits for (ms).
pub const QUEUE: u64 = 10;
/// How long the path's own round trip is trusted without being seen again (ms).
const TRUST: u64 = 10_000;

#[derive(Clone, Debug, Default)]
pub struct Pace {
    /// Bytes of eliciting datagrams acknowledged so far, and when the last were.
    delivered: u64,
    at: u64,
    /// (when, bytes per second) and (when, round trip in ms): the last ten round trips, and the last one.
    rates: VecDeque<(u64, u64)>,
    rtts: VecDeque<(u64, u64)>,
    /// The path's own round trip and when it was last seen; while draining, until when.
    base: Option<(u64, u64)>,
    drain: Option<u64>,
    /// The window (bytes; 0 before any round), when the last round ended, and whether a queue was seen.
    window: usize,
    round: u64,
    queued: bool,
    /// When bulk data may go next, in microseconds.
    next: u64,
}

impl Pace {
    /// What a datagram records when it is sent, to measure the rate when it is acked.
    pub fn stamp(&self) -> (u64, u64) {
        (self.delivered, self.at)
    }

    /// A round trip of `raw` ms whose datagram waited `delay` ms at the receiver for its ack: less the wait, unless
    /// that would put it below the path's own (QUIC's rule: a wait is not trusted to make the path faster).
    pub fn unwait(&self, raw: u64, delay: u64) -> u64 {
        let base = self.rtt().unwrap_or(0);
        if base.checked_add(delay).is_some_and(|minimum| raw >= minimum) { raw - delay } else { raw }
    }

    /// An eliciting datagram of `size` sent with `stamp` was acknowledged, its round trip `sample` ms when measured;
    /// `floor` and `ceiling` as for `window` (the window never grows past the ceiling: growth there means nothing, and
    /// on a path where no queue forms it would grow without bound); `used`: data in flight fills the window now (a
    /// window that is not used is not grown).
    pub fn acked(&mut self, now: u64, size: usize, stamp: (u64, u64), sample: Option<u64>, (floor, ceiling): (usize, usize), used: bool) {
        self.delivered += size as u64;
        self.at = now;
        let span = now.saturating_sub(stamp.1).max(1);
        self.rates.push_back((now, (self.delivered - stamp.0) * 1000 / span));
        if let Some(sample) = sample.map(|s| s.max(1)) {
            self.rtts.push_back((now, sample));
            self.base.get_or_insert((now, sample));
        }
        let Some((seen, rtt)) = self.base else { return };
        for (samples, keep) in [(&mut self.rates, 10 * rtt), (&mut self.rtts, rtt)] {
            for _ in 0..samples.len() {
                if samples.front().is_some_and(|(t, _)| t + keep < now) {
                    samples.pop_front();
                }
            }
        }
        let recent = self.rtts.iter().map(|r| r.1).min().unwrap_or(rtt);
        match self.drain {
            Some(until) if now >= until => {
                // A path whose own round trip changed (a route change, a longer path) is a new path: its rate is found
                // again by a quarter a round. Else a window cut by the old path's queue grows by `QUEUE`'s worth of a
                // rate it measured itself while cut: on a 2 Mbit/s path it took minutes to come back.
                if self.base.is_some_and(|(_, old)| old.abs_diff(recent) > QUEUE) { self.queued = false; }
                (self.drain, self.base, self.round) = (None, Some((now, recent)), now);
                // The next round is the new round trip's: this one's queue was measured against the old.
                return;
            }
            // Two round trips: one for the queue to empty, one for samples of datagrams that found it empty.
            None if now > seen + TRUST => self.drain = Some(now + 2 * rtt),
            _ => {}
        }
        if now < self.round + rtt || self.drain.is_some() {
            return;
        }
        self.round = now;
        // The path's own round trip is the least of rounds' least, not of single samples: jitter makes the least
        // sample a lucky one, which a round seldom matches, and would pass for a queue.
        if recent <= rtt {
            self.base = Some((now, recent));
        }
        let rate = self.rate(floor);
        let window = self.window.max((rate * rtt / 1000) as usize);
        if recent > rtt + QUEUE {
            (self.window, self.queued) = ((rate * (rtt + QUEUE) / 1000) as usize, true);
        } else if recent < rtt + QUEUE / 2 && used {
            self.window = (window + if self.queued { (rate * QUEUE / 2000) as usize } else { window / 4 }).min(ceiling.max(floor));
        }
    }

    /// Bytes per second the path delivered at best lately, and at least `floor` bytes per round trip.
    fn rate(&self, floor: usize) -> u64 {
        let rtt = self.rtt().unwrap_or(1);
        self.rates.iter().map(|r| r.1).max().unwrap_or(0).max(floor as u64 * 1000 / rtt)
    }

    /// The path's own round trip, ms.
    pub fn rtt(&self) -> Option<u64> {
        self.base.map(|(_, rtt)| rtt)
    }

    /// Best observed delivery rate, without the controller's synthetic startup floor. Not a capacity estimate.
    pub fn delivery(&self) -> Option<u64> { self.rates.iter().map(|r| r.1).max() }

    /// Bytes that may be in flight while bulk data goes: the window, at least `floor` (a few datagrams: what goes
    /// before anything is measured, and while draining), at most `ceiling`.
    pub fn window(&self, floor: usize, ceiling: usize) -> usize {
        let window = if self.drain.is_some() { floor } else { self.window };
        window.clamp(floor, ceiling.max(floor))
    }

    /// When (ms) bulk data may go next: as soon as its slot starts within the millisecond (the clock's grain: on a fast
    /// path many datagrams share one).
    pub fn when(&self) -> u64 {
        self.next.saturating_sub(999) / 1000
    }

    /// A bulk datagram of `size` went out now: the next may go after its share of a round trip (`floor` as for
    /// `window`).
    pub fn sent(&mut self, now: u64, size: usize, floor: usize) {
        let Some(rtt) = self.rtt() else { return };
        let window = self.window.max(floor) as u64;
        self.next = self.next.max(now * 1000) + size as u64 * rtt * 1000 / window;
    }
}

#[cfg(test)]
#[path = "pace.test.rs"]
mod tests;
