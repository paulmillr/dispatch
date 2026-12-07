//! Datagram packetization-layer MTU discovery (RFC 8899, QUIC's use in RFC 9000 §14). Sizes include the whole UDP
//! payload. A probe carries no application data, and only its authenticated acknowledgment raises the budget.

/// RFC 8899 §5.1: three attempts, at least a second per probe, a fresh search after ten minutes.
const ATTEMPTS: u32 = 3;
const RETRY: u64 = 1000;
const RAISE: u64 = 600_000;
/// A smaller gain than one padding increment is not worth another probe (spec "Timings").
const GAIN: usize = 128;

#[derive(Clone, Debug)]
pub struct Mtu {
    base: usize,
    maximum: usize,
    budget: usize,
    upper: usize,
    bounded: bool,
    target: usize,
    next: (u64, u64),
    pending: Option<(u64, u64, u64)>,
    factor: u64,
    tries: u32,
    losses: u32,
}

impl Mtu {
    pub fn new(base: usize, maximum: usize) -> Self {
        assert!(base > 0 && maximum >= base, "MTU search bounds");
        Self { base, maximum, budget: base, upper: maximum, bounded: false, target: base, next: (0, 0), pending: None, factor: 1, tries: 0, losses: 0 }
    }

    pub fn budget(&self) -> usize { self.budget }

    pub fn deadline(&self) -> Option<u64> {
        let (start, delay) = self.pending.map_or(self.next, |(_, start, delay)| (start, delay));
        Some(start.saturating_add(delay.saturating_mul(self.factor)))
    }

    pub fn pending(&self) -> Option<u64> { self.pending.map(|(seq, _, _)| seq) }
    pub fn background(&mut self, factor: u64) { assert!(factor > 0, "background factor is positive"); self.factor = factor }

    /// Due probe's size, after expiring its predecessor. The caller uses its normal in-flight allowance.
    pub fn probe(&mut self, now: u64) -> Option<usize> {
        if self.pending.is_some() && self.deadline().is_some_and(|at| at <= now) {
            self.pending = None;
            self.tries += 1;
            if self.tries == ATTEMPTS {
                self.tries = 0;
                if self.target > self.budget {
                    self.upper = self.target;
                    self.bounded = true;
                    self.choose(now);
                } else if self.budget > self.base {
                    self.reset(now);
                } else {
                    self.finish(now);
                }
            }
        }
        (self.pending.is_none() && self.deadline().is_some_and(|at| now >= at)).then_some(self.target)
    }

    /// A padded probe went out with this sequence; its timer must cover the current retransmission timeout.
    pub fn sent(&mut self, now: u64, seq: u64, timeout: u64) {
        assert!(self.pending.is_none(), "MTU probe already pending");
        self.pending = Some((seq, now, timeout.max(RETRY)));
    }

    pub fn acked(&mut self, now: u64, seq: u64) {
        if !self.pending.is_some_and(|(sent, _, _)| sent == seq) { return }
        (self.pending, self.tries, self.losses, self.budget) = (None, 0, 0, self.target);
        self.choose(now);
    }

    fn choose(&mut self, now: u64) {
        let target = if !self.bounded { self.budget.saturating_mul(2).min(self.upper) } else { self.budget + (self.upper - self.budget) / 2 };
        if target.saturating_sub(self.budget) < GAIN {
            self.finish(now);
        } else {
            (self.target, self.next) = (target, (now, 0));
        }
    }

    fn finish(&mut self, now: u64) {
        (self.target, self.upper, self.next) = (self.budget, self.maximum, (now, RAISE));
        self.bounded = false;
    }

    /// Ordinary acknowledged data confirms the working size; probe loss is never fed here.
    pub fn delivered(&mut self, size: usize) {
        if size >= self.budget { self.losses = 0 }
    }

    /// Repeated losses above the base indicate a possible black hole, even if small packets still arrive.
    pub fn lost(&mut self, now: u64, size: usize) {
        if size <= self.base { return }
        self.losses += 1;
        if self.losses >= ATTEMPTS { self.reset(now) }
    }

    /// A different path (roaming) must prove its sizes independently; late ACKs of the old probe are ignored.
    pub fn reset(&mut self, now: u64) {
        *self = Self { next: (now, 0), factor: self.factor, ..Self::new(self.base, self.maximum) };
    }
}
