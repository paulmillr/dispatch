//! The `stats` part (7): this host's typed native samples, read by owned bounded workers and sent unasked on route 0 as the
//! part's three notifications when helper/plugins/stats's schedule says (the spec's timings since the last stats.get), each
//! send all three, of each what the app draws (the processes it shows: helper/plugins/stats `shown`); whole to the app and a
//! parent on ssh, in pieces to a parent over UDP (helper/protocol/state's `State::send`, Replace: its value's root, then every
//! chunk, as stats.root and stats.chunk), which it puts back together for the app (`heard`). A read that fails sends
//! nothing of it. A send that is lost is never sent again: the next one replaces it.
use crate::parts::Part;
#[cfg(feature = "local")]
use crate::parts::helper::Helper;
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use crate::surface::{Out, Peer};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use messages::api::{self, Call, Envelope, EnvelopeNotify, Outcome, StatsGetParams, command, commands, notify};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use statistics::state::{Recovery, Replica, State};
use std::collections::BTreeMap;
#[cfg(feature = "local")]
use std::os::fd::RawFd;
#[cfg(feature = "local")]
use std::time::Duration;

const PART: u16 = commands::StatsGet::PART;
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
    /// The sends in pieces made (the last one's value and version).
    #[cfg(feature = "local")]
    sent: State,
    /// Each host's sends in pieces as they come, by its route.
    hosts: BTreeMap<u64, Replica>,
}

#[cfg(feature = "local")]
impl Stats {
    pub fn new(helper: Helper) -> std::io::Result<Stats> {
        let sampler = crate::stats::Sampler::new(helper.remote(), helper.tape())?;
        Ok(Stats { helper, sampler, schedule: statistics::Schedule::default(), last: 0, send: Vec::new(), sent: State::default(), hosts: BTreeMap::new() })
    }
}

impl Part for Stats {
    fn id(&self) -> u16 {
        PART
    }

    /// stats.get: a send now, then the faster timings (its result is empty).
    #[cfg(feature = "local")]
    fn call(&mut self, call: u64, command: u16, params: &[u8], now: u64, out: &mut Out) {
        let outcome = match (command, StatsGetParams::decode(params)) {
            (commands::StatsGet::ID, Some(params)) => {
                self.schedule.apply(&command::Stats::Get(params), Duration::from_millis(now));
                self.last = now;
                Outcome::Ok(Vec::new())
            }
            (commands::StatsGet::ID, None) => Outcome::Error("stats.get params do not read".into()),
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
        let replica = self.hosts.entry(route).or_default();
        if !replica.apply(piece) {
            return Vec::new();
        }
        let value = replica.state().expect("a replica that became complete holds its state").bytes();
        statistics::decode(&value).into_iter().map(|n| Envelope::Notify(EnvelopeNotify { route, ..n })).collect()
    }

    #[cfg(feature = "local")]
    fn descriptors(&mut self) -> Vec<(crate::io::Descriptor, bool,bool)> { self.sampler.descriptors() .into_iter().map(|(fd,write)|(fd,true,write)).collect() }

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
        if !super::permission::permits(&self.helper.policy(), "stats.sample") { self.sampler.stop(); self.send.clear(); return Ok(()) }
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
        self.sampler.close()
    }

    #[cfg(feature = "local")]
    /// The link ended: physically stop and reap this part's producers.
    fn end(&mut self, _now: u64) {
        self.sampler.stop();
        self.send.clear();
    }
}

#[cfg(all(test, feature = "local"))]
#[path = "stats.test.rs"]
mod tests;
