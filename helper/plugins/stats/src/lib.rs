//! Stats (spec "Stats"): a host's three reads (stats.sample, stats.processes, stats.disks: the part's notifications,
//! `messages::api::notify::Stats`), sent from server to client without the client asking, each send all three. Pure:
//! when to send (`Schedule`), which processes (`shown`), and a send as one value (`encode`, `decode`) that
//! helper/protocol/state splits over UDP, where it may not fit one datagram, carried in the part's own notifications
//! (`carry`, `carried`); the driver makes the reads, keeps the time and sends. A read is cheap and every send is a
//! fresh one ("stats always re-read"), so a lost send is never sent again ("stale stats never retransmitted"): the next
//! replaces it (state's `Recovery::Replace`).

use messages::api::{Envelope, EnvelopeNotify, Notify, StatsProcess, StatsProcesses, command, notify};
use messages::wire::Cursor;
/// The driver syncs its sends with it (`State::send`; `Replica::apply`, `state`).
pub use state;
use std::time::Duration;

/// The interval after the last `stats.get`, as (get younger than, interval): the spec's timings, <5 min 1 s, <15 min
/// 10 s, <1 h 1 min, >= 1 h 5 min. Never opened counts as opened infinitely long ago (the user), so it is the last row.
const TIMINGS: [(Duration, Duration); 4] = [(Duration::from_secs(5 * 60), Duration::from_secs(1)), (Duration::from_secs(15 * 60), Duration::from_secs(10)), (Duration::from_secs(60 * 60), Duration::from_secs(60)), (Duration::MAX, Duration::from_secs(5 * 60))];

/// When one client gets a send. Times are since the protocol started (spec: never sent as is).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule { opened: Option<Duration>, next: Duration, sent: Option<Duration> }

impl Schedule {
    /// `stats.get` (the app's stats tab opened; sent again once a minute to keep the rate): a send now, then by the
    /// timings since this get. Never sooner than the fastest interval after the last send: that send is the current state
    /// the client has, and one read a few ms after it measures rates over a window below the counters' resolution.
    pub fn apply(&mut self, call: &command::Stats, now: Duration) {
        // Reading the history is no wish for more sends.
        let command::Stats::Get(_) = call else { return };
        (self.opened, self.next) = (Some(now), self.sent.map_or(now, |at| now.max(at + TIMINGS[0].1)));
    }

    /// When the next send is due (the first one at once).
    pub fn next(&self) -> Duration { self.next }

    /// Whether a send is due now. A late call sends once and counts from now (no catch-up).
    pub fn poll(&mut self, now: Duration) -> bool {
        if now < self.next { return false }
        self.sent = Some(now);
        let since = self.opened.map_or(Duration::MAX, |at| now - at);
        self.next = now + TIMINGS.iter().find(|(within, _)| since < *within).map_or(TIMINGS[TIMINGS.len() - 1].1, |&(_, every)| every);
        true
    }
}

/// How many processes the app shows of each of its two lists (Dispatch/Views/HostStatsView.swift: 3 rows, of `topCPU`
/// or `topMemory` (Dispatch/Stats/HostStatisticsStore.swift) as its metric is).
pub const SHOWN: usize = 3;

/// The processes the app shows: the top `SHOWN` by CPU (a finite one only, the higher first, then the lower pid), then
/// the top `SHOWN` by memory not among them (the more first, then the lower pid). Either of its lists reads the same
/// from these as from every row; `truncated` as read.
pub fn shown(processes: StatsProcesses) -> StatsProcesses {
    let mut cpu: Vec<StatsProcess> = processes.rows.iter().filter(|p| p.cpu.is_some_and(f64::is_finite)).cloned().collect();
    cpu.sort_by(|a, b| b.cpu.unwrap_or(0.0).total_cmp(&a.cpu.unwrap_or(0.0)).then(a.pid.cmp(&b.pid)));
    cpu.truncate(SHOWN);
    let mut memory = processes.rows.clone();
    memory.sort_by(|a, b| b.rss.unwrap_or(0).cmp(&a.rss.unwrap_or(0)).then(a.pid.cmp(&b.pid)));
    memory.truncate(SHOWN);
    let rows = cpu.iter().cloned().chain(memory.into_iter().filter(|p| !cpu.contains(p))).collect();
    StatsProcesses { rows, ..processes }
}

/// A send's value: its notifications framed as the link frames envelopes (each sized, route 0).
pub fn encode(send: &[notify::Stats]) -> Vec<u8> {
    let mut out = Vec::new();
    for value in send {
        let value = Notify::Stats(value.clone());
        let (part, id) = value.id();
        messages::wire::sized(&mut out, |out| Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: value.encoded() }).write(out));
    }
    out
}

/// A send's notifications from its value, as the link frames them (route 0, stats part only), which its root vouches
/// for: malformed framing drops the send; envelopes naming another part, route, or kind are discarded.
pub fn decode(bytes: &[u8]) -> Vec<EnvelopeNotify> {
    let part = <messages::api::commands::StatsGet as messages::api::Call>::PART;
    let mut cursor = Cursor::new(bytes);
    let mut send = Vec::new();
    for _ in 0..bytes.len() {
        if !cursor.more() { break }
        match cursor.bytes().and_then(Envelope::decode) {
            Some(Envelope::Notify(n)) if n.route == 0 && n.part == part => send.push(n),
            Some(_) => {}
            None => return Vec::new(),
        }
    }
    send
}

/// State's notification as the part's own: what a send of its value is (state's Replace: its root, then its chunks).
pub fn carry(notify: state::Notify) -> notify::Stats {
    match notify {
        state::Notify::Root(root) => notify::Stats::Root(root),
        state::Notify::Chunk(chunk) => notify::Stats::Chunk(chunk),
        other => unreachable!("a stats send is a root, then chunks: {other:?}"),
    }
}

/// The part's notification as state's, when it is a piece of a send (`stats.root`, `stats.chunk`); else as it is,
/// whole.
pub fn carried(value: notify::Stats) -> Result<state::Notify, notify::Stats> {
    match value {
        notify::Stats::Root(root) => Ok(state::Notify::Root(root)),
        notify::Stats::Chunk(chunk) => Ok(state::Notify::Chunk(chunk)),
        whole => Err(whole),
    }
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;
