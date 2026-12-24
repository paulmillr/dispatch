//! The `stats` part (7): this host's typed native samples, read by owned bounded workers and sent unasked on route 0 as the
//! part's three notifications when helper/plugins/stats's schedule says (the spec's timings since the last stats.get), each
//! send all three, of each what the app draws (the processes it shows: helper/plugins/stats `shown`); whole to the app and a
//! parent on ssh, in pieces to a parent over UDP (helper/protocol/state's `State::send`, Replace: its value's root, then every
//! chunk, as stats.root and stats.chunk), which it puts back together for the app (`heard`). A read that fails sends
//! nothing of it. A send that is lost is never sent again: the next one replaces it. The 15 minutes before are the
//! recorder's (crate::stats::recorder, a process that outlives this helper), which stats.history asks and this part
//! keeps running while its client may read stats.
use crate::parts::Part;
#[cfg(feature = "local")]
use crate::parts::helper::Helper;
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use crate::surface::{Out, Peer};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use messages::api::{self, Call, Envelope, EnvelopeNotify, Outcome, StatsGetParams, StatsHistory, command, commands, notify};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use statistics::state::{Recovery, Replica, State};
use std::collections::BTreeMap;
#[cfg(feature = "local")]
use std::os::fd::RawFd;
#[cfg(feature = "local")]
use std::time::Duration;

const PART: u16 = commands::StatsGet::PART;
/// The highest CPU share a host may state, percent (each core counts 100; 4096 cores), the highest load (above Linux's
/// most processes, PID_MAX_LIMIT 2^22, so above any load a kernel counts), and the most bytes, bytes a second or seconds
/// (this helper's own rates and disk sizes are clamped to it: crate::stats).
const PERCENT: f64 = 409_600.0;
const LOAD: f64 = (1u64 << 23) as f64;
pub(crate) const AMOUNT: u64 = 1 << 60;

/// What a host says of its machine, checked once where it enters (parts/ssh.rs `hosted_notify`; `heard` for values its
/// pieces complete): every number finite, not negative and within its kind's bound above (the iPhone's stats
/// screens trap on values out of range). Err: why it is dropped (its route goes on: a statistic is not worth a route,
/// whose end costs a host on the ssh channel its native shells).
pub(crate) fn hosted(notify: &notify::Stats) -> Result<(), String> {
    fn within(mut values: impl Iterator<Item = f64>, high: f64) -> bool { values.all(|value| value.is_finite() && (0.0..=high).contains(&value)) }
    fn bytes(mut values: impl Iterator<Item = u64>) -> bool { values.all(|value| value < AMOUNT) }
    let fine = match notify {
        notify::Stats::Sample(s) => within([s.cpu].into_iter().flatten().chain(s.cores.iter().copied()), PERCENT)
            && within([s.load].into_iter().flatten().chain(s.loads.iter().flatten().copied()), LOAD)
            && within([s.received, s.sent, s.uptime].into_iter().flatten(), AMOUNT as f64)
            && bytes([s.swap_total, s.swap_used, s.memory_total, s.memory_used].into_iter().flatten().chain(s.memory.iter().flat_map(|m| [m.total, m.used]))),
        notify::Stats::Processes(p) => within(p.rows.iter().filter_map(|row| row.cpu), PERCENT) && bytes(p.rows.iter().filter_map(|row| row.rss)),
        notify::Stats::Disk(d) => bytes([d.total, d.available].into_iter().chain(d.volumes.iter().flatten().flat_map(|v| [v.total, v.available]))),
        notify::Stats::Root(r) => r.version < super::pty::POSITION && r.count <= (crate::surface::LIMIT as usize).div_ceil(statistics::state::CHUNK) as u64,
        notify::Stats::Chunk(c) => c.data.len() <= statistics::state::CHUNK && c.index < (crate::surface::LIMIT as usize).div_ceil(statistics::state::CHUNK) as u64,
    };
    if fine { Ok(()) } else { Err("a statistic is out of range".into()) }
}

#[cfg_attr(not(feature = "local"), derive(Default))]
pub struct Stats {
    #[cfg(feature = "local")]
    helper: Helper,
    #[cfg(feature = "local")]
    schedule: statistics::Schedule,
    #[cfg(feature = "local")]
    last: u64,
    #[cfg(feature = "local")]
    sampler: crate::stats::Sampler,
    #[cfg(feature = "local")]
    send: Vec<notify::Stats>,
    /// When the recorder was last started or told that it is wanted, and its reads for stats.history.
    #[cfg(feature = "local")]
    recorder: Option<u64>,
    #[cfg(feature = "local")]
    asking: Option<super::work::Worker<std::io::Result<StatsHistory>>>,
    /// The sends in pieces made (the last one's value and version).
    #[cfg(feature = "local")]
    sent: State,
    /// Each host's sends in pieces as they come, by its route, and whether one it completed was dropped (said once).
    hosts: BTreeMap<u64, (Replica, bool)>,
}

#[cfg(feature = "local")]
impl Stats {
    pub fn new(helper: Helper) -> std::io::Result<Stats> {
        let sampler = crate::stats::Sampler::new(helper.remote(), helper.tape())?;
        Ok(Stats { helper, sampler, schedule: statistics::Schedule::default(), last: 0, send: Vec::new(), recorder: None, asking: None, sent: State::default(), hosts: BTreeMap::new() })
    }
}

#[cfg(feature = "local")]
impl Stats {
    /// Asks the recorder on a worker (its socket may make it wait); its answer is a later `step`'s.
    fn history(&mut self, call: u64) -> std::io::Result<()> {
        if self.asking.is_none() { self.asking = Some(super::work::Worker::new(1, 16, self.helper.tape(), "stats/history".into())?); }
        let tape = self.helper.tape();
        self.asking.as_mut().expect("made above").submit(call, move || {
            let bytes = tape.call(&format!("stats/history/{call}"), "read", Vec::new(), || crate::stats::recorder::history().map(|history| history.encoded()))?;
            StatsHistory::decode(&bytes).ok_or_else(|| std::io::ErrorKind::InvalidData.into())
        })
    }

    fn answered(&mut self, out: &mut Out) -> std::io::Result<()> {
        let Some(worker) = &mut self.asking else { return Ok(()) };
        worker.drain(|done| match done.value {
            Some(Ok(history)) => out.result(0, done.id, Outcome::Ok(history.encoded())),
            Some(Err(error)) => out.error(0, done.id, format!("the stats recorder did not answer: {error}")),
            None => {}
        })
    }
}

impl Part for Stats {
    fn id(&self) -> u16 {
        PART
    }

    /// stats.get: a send now, then the faster timings (its result is empty). stats.history: the recorder's answer, later.
    #[cfg(feature = "local")]
    fn call(&mut self, call: u64, command: u16, params: &[u8], now: u64, out: &mut Out) {
        let outcome = match (command, StatsGetParams::decode(params)) {
            (commands::StatsGet::ID, Some(params)) => {
                self.schedule.apply(&command::Stats::Get(params), Duration::from_millis(now));
                self.last = now;
                Outcome::Ok(Vec::new())
            }
            (commands::StatsGet::ID, None) => Outcome::Error("stats.get params do not read".into()),
            (commands::StatsHistory::ID, _) => match self.history(call) {
                Ok(()) => return,
                Err(error) => Outcome::Error(format!("the stats recorder was not asked: {error}")),
            },
            _ => Outcome::Unsupported,
        };
        out.result(0, call, outcome);
    }

    /// A host's notification on its `route`: a piece of a send (over UDP), kept until its send is whole, then that send's
    /// notifications on the route (a send with a piece lost is dropped when the next one's root comes; nothing is asked);
    /// a whole one passes as it is.
    fn heard(&mut self, route: u64, envelope: Envelope, _now: u64, _out: &mut Out) -> Vec<Envelope> {
        let Envelope::Notify(n) = &envelope else { return vec![envelope] };
        let Some(api::Notify::Stats(value)) = api::Notify::read(n.part, n.notify, &n.data) else { return vec![envelope] };
        let Ok(piece) = statistics::carried(value) else { return vec![envelope] };
        let (replica, dropped) = self.hosts.entry(route).or_default();
        if !replica.apply(piece) {
            return Vec::new();
        }
        let value = replica.state().expect("a replica that became complete holds its state").bytes();
        // Every inner notification must belong to stats, decode as a whole stats notification (not nested state
        // pieces), and pass `hosted`: anything else is dropped while valid stats notifications in the bundle pass.
        let mut valid = Vec::new();
        for n in statistics::decode(&value) {
            if n.route != 0 || n.part != PART { continue }
            match api::Notify::read(n.part, n.notify, &n.data) {
                Some(api::Notify::Stats(inner)) if statistics::carried(inner.clone()).is_err() => match hosted(&inner) {
                    Ok(()) => valid.push(Envelope::Notify(EnvelopeNotify { route, ..n })),
                    Err(why) => if !std::mem::replace(dropped, true) {
                        note!("dispatch-helper: route {route}: the host's statistics: {why}; dropped (said once a route)");
                    },
                },
                _ => if !std::mem::replace(dropped, true) {
                    note!("dispatch-helper: route {route}: the host's statistics: invalid inner notification; dropped (said once a route)");
                },
            }
        }
        valid
    }

    #[cfg(feature = "local")]
    fn descriptors(&mut self) -> Vec<(crate::io::Descriptor, bool,bool)> {
        self.sampler.descriptors().into_iter().chain(self.asking.as_ref().and_then(super::work::Worker::descriptor)).map(|(fd, write)| (fd, true, write)).collect()
    }

    #[cfg(feature = "local")]
    fn cancel(&mut self, call: u64, _now: u64, out: &mut Out) -> bool {
        let taken = self.asking.as_mut().is_some_and(|worker| worker.cancel(call).unwrap_or(false));
        if taken { out.error(0, call, "cancelled"); }
        taken
    }

    /// The next send's time; none while its reads are out (the instance's answers wake the loop).
    #[cfg(feature = "local")]
    fn deadline(&self, _now: u64) -> Option<u64> {
        if !super::permission::permits(&self.helper.policy(), "stats.sample") { return None }
        if self.sampler.pending() { self.sampler.deadline() } else {
            Some(self.helper.timing().deadline(self.last, u64::try_from(self.schedule.next().as_millis()).unwrap_or(u64::MAX)))
        }
    }

    /// The reads' answers; once all came, the send; then the next reads when one is due.
    #[cfg(feature = "local")]
    fn step(&mut self, now: u64, _ready: &[(bool, bool)], out: &mut Out) -> std::io::Result<()> {
        self.answered(out)?;
        if !super::permission::permits(&self.helper.policy(), "stats.sample") { self.sampler.stop(); self.send.clear(); return Ok(()) }
        if self.recorder.is_none_or(|at| now >= at.saturating_add(crate::stats::recorder::RENEW)) {
            self.recorder = Some(now);
            crate::stats::recorder::launch(&self.helper.tape());
        }
        self.send.extend(self.sampler.take(now)?);
        if self.sampler.pending() { return Ok(()) }
        let mut send = std::mem::take(&mut self.send);
        send.sort_by_key(|value| match value { notify::Stats::Sample(_) => 0, notify::Stats::Processes(_) => 1, _ => 2 });
        let send: Vec<notify::Stats> = send.into_iter().map(|value| match value {
            notify::Stats::Processes(processes) => notify::Stats::Processes(statistics::shown(processes)),
            value => value,
        }).collect();
        if !send.is_empty() {
            // Over UDP a send may not fit one datagram: in pieces the receiving helper puts back together.
            let send = if out.peer == Peer::Udp { self.sent.send(0, &statistics::encode(&send), Recovery::Replace).into_iter().map(statistics::carry).collect() } else { send };
            send.into_iter().for_each(|value| out.notify(0, &api::Notify::Stats(value)));
        }
        if self.deadline(now).is_some_and(|at| at <= now) && self.schedule.poll(Duration::from_millis(now)) {
            self.last = now;
            self.sampler.start(now)?;
        }
        Ok(())
    }

    #[cfg(feature = "local")]
    fn close(&mut self, _reason: super::Close, _now: u64, _out: &mut Out) -> std::io::Result<bool> {
        self.send.clear();
        if let Some(worker) = &mut self.asking {
            worker.close()?;
            worker.drain(|_| {})?;
            if !worker.finish()? { return Ok(false) }
            self.asking = None;
        }
        self.sampler.close()
    }

    /// A host's sends in pieces end with its route.
    fn route_ended(&mut self, route: u64) {
        self.hosts.remove(&route);
    }

    /// The link ended: physically stop and reap this part's producers; the hosts' sends go with it.
    fn end(&mut self, _now: u64) {
        #[cfg(feature = "local")]
        { self.sampler.stop(); self.send.clear(); }
        self.hosts.clear();
    }
}

#[cfg(all(test, feature = "local"))]
#[path = "stats.test.rs"]
mod tests;
