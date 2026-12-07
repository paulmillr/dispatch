//! One setting shared by every background period of a helper. Interactive work uses no period and stays immediate.
//! With it the helper's other client setting, Slow connection mode (`local.output`), which its terminal views read.
use std::sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}};

#[derive(Clone, Debug)]
pub struct Timing(Arc<(AtomicU64, AtomicU64, AtomicBool, AtomicU64, AtomicBool)>);

impl Default for Timing {
    fn default() -> Self { Self(Arc::new((AtomicU64::new(1), AtomicU64::new(0), AtomicBool::new(false), AtomicU64::new(0), AtomicBool::new(true)))) }
}

impl Timing {
    pub fn factor(&self) -> u64 { self.0.0.load(Relaxed) }
    pub fn set(&self, enabled: bool) { self.0.0.store(if enabled { 2 } else { 1 }, Relaxed) }
    pub fn period(&self, ms: u64) -> u64 { ms.saturating_mul(self.factor()) }
    pub fn observe(&self, rto: Option<u64>) { self.0.1.store(rto.unwrap_or(0), Relaxed) }
    /// The link's retransmission timeout (ms), when it measures one.
    pub fn rto(&self) -> Option<u64> { Some(self.0.1.load(Relaxed)).filter(|rto| *rto > 0) }
    /// Slow connection mode (`local.output`): a pane whose state its link has not taken pauses its program (parts/pty.rs).
    pub fn window(&self) -> bool { self.0.2.load(Relaxed) }
    pub fn set_window(&self, window: bool) { self.0.2.store(window, Relaxed) }
    /// The link's smoothed round trip (ms), when it measures one.
    pub fn observe_rtt(&self, rtt: Option<u64>) { self.0.3.store(rtt.unwrap_or(0), Relaxed) }
    pub fn rtt(&self) -> Option<u64> { Some(self.0.3.load(Relaxed)).filter(|rtt| *rtt > 0) }
    /// Whether a client is there: a UDP server's viewer heard within `udp::UNATTENDED` (its heartbeat is 3 s). A helper
    /// nobody views samples nothing and lets go of the herdr terminals its views held (herdr has one controller a
    /// terminal: a client-less helper kept another device's view of it reconnecting), until its viewer is back.
    pub fn attended(&self) -> bool { self.0.4.load(Relaxed) }
    pub fn set_attended(&self, attended: bool) { self.0.4.store(attended, Relaxed) }
    pub fn resend(&self, resend: &mut state::Resend) {
        let (rto, rtt) = (self.0.1.load(Relaxed), self.0.3.load(Relaxed));
        resend.rto = (rto > 0).then_some(rto);
        resend.rtt = (rtt > 0).then_some(rtt);
        resend.factor = self.factor();
    }
    /// Whether a state's root (or gone) is due again now, by the link's current timeout and factor (`resend` first).
    pub fn poll(&self, resend: &mut state::Resend, now: u64) -> bool { self.resend(resend); resend.poll(now) }
    /// Scale an already scheduled period about its start. A command scheduled now has a zero period.
    pub fn deadline(&self, start: u64, due: u64) -> u64 { start.saturating_add(self.period(due.saturating_sub(start))) }
    pub fn after(&self, (start, period): (u64, u64)) -> u64 { start.saturating_add(self.period(period)) }
}
