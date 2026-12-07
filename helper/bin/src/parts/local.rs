//! Settings for this helper and its hosts, and opt-in link snapshots (spec Low-power mode, Testbed metrics).
use super::Part;
use crate::surface::Out;
use messages::api::{Call, Envelope, LocalLinks, LocalLinksParams, LocalOutputParams, LocalPowerParams, Outcome, commands};
use std::collections::BTreeMap;

pub struct Local {
    timing: crate::timing::Timing,
    pending: Vec<u64>,
    sent: BTreeMap<u64, (u64, bool)>,
    /// Slow connection mode as each host route last heard it, and over which transport: a route hears it only once it is
    /// on (a host that never heard it has it off), then on every change.
    output: BTreeMap<u64, (bool, bool)>,
}

impl Local {
    pub fn new(timing: crate::timing::Timing) -> Self { Self { timing, pending: Vec::new(), sent: BTreeMap::new(), output: BTreeMap::new() } }
}

impl Part for Local {
    fn id(&self) -> u16 { commands::LocalPower::PART }
    fn timing(&self) -> Option<crate::timing::Timing> { Some(self.timing.clone()) }
    fn call(&mut self, call: u64, command: u16, params: &[u8], _now: u64, out: &mut Out) {
        let outcome = match command {
            commands::LocalPower::ID => match LocalPowerParams::decode(params) {
                Some(p) => { self.timing.set(p.enabled); out.timing = self.timing.clone(); Outcome::Ok(Vec::new()) }
                None => Outcome::Error("local.power params do not read".into()),
            },
            commands::LocalOutput::ID => match LocalOutputParams::decode(params) {
                Some(p) => { self.timing.set_window(p.window); Outcome::Ok(Vec::new()) }
                None => Outcome::Error("local.output params do not read".into()),
            },
            commands::LocalLinks::ID => match LocalLinksParams::decode(params) {
                Some(p) if p.debug => { self.pending.push(call); out.debug = true; return }
                Some(_) => Outcome::Unsupported,
                None => Outcome::Error("local.links params do not read".into()),
            },
            _ => Outcome::Unsupported,
        };
        out.result(0, call, outcome);
    }
    fn cancel(&mut self, call: u64, _now: u64, out: &mut Out) -> bool {
        let had = self.pending.contains(&call);
        self.pending.retain(|c| *c != call);
        if had { out.error(0, call, "cancelled") }
        had
    }
    fn heard(&mut self, _route: u64, _envelope: Envelope, _now: u64, _out: &mut Out) -> Vec<Envelope> { Vec::new() }
    fn step(&mut self, _now: u64, _ready: &[(bool, bool)], out: &mut Out) -> std::io::Result<()> {
        for call in std::mem::take(&mut self.pending) {
            out.result(0, call, Outcome::Ok(LocalLinks { links: out.links.clone() }.encoded()));
        }
        out.debug = false;
        let factor = self.timing.factor();
        self.sent.retain(|route, _| out.routes.iter().any(|(r, _)| r == route));
        for (route, udp) in out.routes.clone() {
            if self.sent.get(&route) == Some(&(factor, udp)) { continue }
            let params = LocalPowerParams { enabled: factor > 1 }.encoded();
            out.call(route, commands::LocalPower::PART, commands::LocalPower::ID, params);
            self.sent.insert(route, (factor, udp));
        }
        let window = self.timing.window();
        self.output.retain(|route, _| out.routes.iter().any(|(r, _)| r == route));
        for (route, udp) in out.routes.clone() {
            if self.output.get(&route).map_or(!window, |said| *said == (window, udp)) { continue }
            out.call(route, commands::LocalOutput::PART, commands::LocalOutput::ID, LocalOutputParams { window }.encoded());
            self.output.insert(route, (window, udp));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "local.test.rs"]
mod tests;
