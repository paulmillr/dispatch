//! The helper's parts on the link (spec "Parts": "all parts are self contained"): each serves its own commands by its
//! part id (messages::api `Call::PART`) and writes its own results and notifications; registered here, one line each,
//! from the part's own file. The parts that need the helper's own crates share one instance of them (helper.rs).
use crate::ssh::Provider;
use crate::surface::Out;
use messages::api::Envelope;
use std::os::fd::RawFd;

pub mod chat;
pub mod files;
pub mod git;
#[cfg(feature = "local")]
pub(crate) mod helper;
#[cfg(feature = "local")]
pub(crate) use helper::storage;
mod mux;
#[cfg(feature = "local")]
pub(crate) use mux::Receiver as MuxReceiver;
pub mod pty;
mod ssh;
pub(crate) use ssh::Task as SshTask;
pub(crate) mod stats;
#[cfg(feature = "local")]
mod udp;
#[cfg(feature="local")]
mod mosh;
mod system;
mod local;
pub(crate) mod permission;
pub(crate) mod sync;
#[path = "parts/files/work.rs"]
pub(crate) mod work;
/// The longest working directory a pane is told with (mux.rs `DIRECTORY`).
pub(crate) const MUX_DIRECTORY: usize = mux::DIRECTORY;

/// Revocation drains controllers before the resources they control are released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reduction { Cancel, Release }

/// A client reset preserves retained work; final shutdown also drains its physical owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close { Reset, End }

/// A part's `Err` (from `step`, `close`, `reduce`, ...) is a failure of the helper itself: its link to the app, or state
/// it can no longer trust (a replay that diverged, a broken invariant). The helper ends on it, non-zero.
/// Anything else that fails is the end of the narrowest item that holds it (a pane, a tmux client, a stats job, a
/// channel, a route, a listing): that item reports its end (its final state and status, its pending calls answered
/// with the reason) and the part goes on serving the rest. A program that ends, a process killed, a read or write
/// that fails because of either, a command not found, a terminal control call that fails: each is an item's end.
/// When a part cannot tell which item failed, everything in that container ends, never the helper.
/// Calls answered because of an end say which: "lost" when the connection they went over ended (a dead route, an
/// ended chat link), "unavailable" when the connection is fine but nothing is there to serve them.
pub trait Part {
    /// Persistent typed state objects this client keeps in the part.
    fn objects(&self) -> usize { 0 }
    /// Whether this command opens another state object, rather than replacing an existing one.
    fn new_object(&self, _command: u16, _params: &[u8]) -> bool { false }
    /// Reset shared physical owners before any consumer advances this reactor pass.
    fn begin(&mut self) {}
    /// An authenticated new client epoch took over the link (UDP reconnect): reset per-epoch policy ceilings, or with
    /// `kept` (the epoch came of this connection's own `udp.open`: `issued`) narrow them to it (`Reactor::restarted`).
    fn restarted(&mut self, _kept: Option<&std::collections::BTreeSet<String>>) {}
    /// Whether this part's `udp.open`, called on this connection, was issued the UDP server epoch `at` (port, epoch):
    /// the grant in force when that call was admitted (taken: an epoch takes over once).
    fn issued(&mut self, _at: (u16, u64)) -> Option<std::collections::BTreeSet<String>> { None }
    /// The same ordered readiness slots, with recorded resources kept separate from host descriptors.
    fn descriptors(&mut self) -> Vec<(crate::io::Descriptor,bool,bool)> {Vec::new()}
    fn attachment(&self, _path: &[u8]) -> bool { false }
    fn reduction(&mut self) -> Option<(u64, Vec<String>)> { None }
    fn reduced(&mut self, _call: u64, _result: Result<(), String>, _now: u64, _out: &mut Out) {}
    fn reduce(&mut self, _call: u64, _removed: &[String], _phase: Reduction, _now: u64, _out: &mut Out) -> std::io::Result<bool> { Ok(true) }

    fn permissions(&self) -> Option<permission::Grants> { None }
    fn timing(&self) -> Option<crate::timing::Timing> { None }
    /// Admission is kept while this command waits for its owner's asynchronous prerequisites.
    fn ready(&self, _command:u16, _params:&[u8])->bool { true }
    fn routes(&self) -> Vec<(u64, bool)> { Vec::new() }
    fn links(&self) -> Vec<messages::api::LocalLink> { Vec::new() }
    /// Its part id.
    fn id(&self) -> u16;

    /// Advance recorded I/O on the caller's clock and name its next input, if this part has any. Live I/O keeps
    /// using its descriptors; a part without I/O needs no clock hook.
    fn clock(&mut self, _now: u64) -> Option<u64> { None }

    /// A release of an object this connection owns remains allowed after its feature is withdrawn.
    fn owns_release(&self, _command: u16, _params: &[u8]) -> bool { false }

    /// Only commands scoped to this connection's viewer terminal bypass feature grants.
    fn owns_terminal(&self, _command: u16, _params: &[u8]) -> bool { false }

    /// One of its commands (`command`, its `params`) on route 0, this helper's own: answered once, now or in a later
    /// `step`, through `out`.
    #[cfg(feature = "local")]
    fn call(&mut self, call: u64, command: u16, params: &[u8], now: u64, out: &mut Out);

    /// Default for a part without a route-0 role in builds without local processes.
    #[cfg(not(feature = "local"))]
    fn call(&mut self, call: u64, _command: u16, _params: &[u8], _now: u64, out: &mut Out) {
        out.result(0, call, messages::api::Outcome::Unsupported);
    }

    /// The app cancels a call on route 0: true when it was this part's, in flight (it answers it).
    fn cancel(&mut self, _call: u64, _now: u64, _out: &mut Out) -> bool {
        false
    }

    /// A call or cancel on a route other than 0: the part serving that route takes it; else it comes back.
    fn relay(&mut self, envelope: Envelope, _now: u64, _out: &mut Out) -> Option<Envelope> {
        Some(envelope)
    }

    /// What came from host `route` that is this part's (its notification, or the result of its own call there,
    /// `Out::call`), before the app gets it: what the app gets instead (as it came by default).
    fn heard(&mut self, _route: u64, envelope: Envelope, _now: u64, _out: &mut Out) -> Vec<Envelope> {
        vec![envelope]
    }

    fn deadline(&self, _now: u64) -> Option<u64> {
        None
    }

    /// One pass at `now`, its descriptors' readiness in `fds`' order.
    fn step(&mut self, _now: u64, _ready: &[(bool, bool)], _out: &mut Out) -> std::io::Result<()> {
        Ok(())
    }

    /// Seal admission and finish owned cleanup. Repeated until all physical work has ended.
    fn close(&mut self, _reason: Close, _now: u64, _out: &mut Out) -> std::io::Result<bool> { Ok(true) }

    /// Release shared physical resources after every controller has finished using them.
    fn release(&mut self, _reason: Close, _now: u64, _out: &mut Out) -> std::io::Result<bool> { Ok(true) }

    /// Host `route` ended and everything that came on it has gone through the parts (its lost answers too): what a
    /// part keeps for that route goes (route numbers are never reused, so nothing would ever look it up again).
    fn route_ended(&mut self, _route: u64) {}

    /// The link ended: what it holds for the link closes.
    fn end(&mut self, _now: u64) {}

    /// Certify any captured I/O after its resources were closed by end.
    fn certify(&self) -> std::io::Result<()> { Ok(()) }
}

/// The real parent parts with an already established host link; replay varies that link's network conditions.
#[cfg(feature = "capture")]
pub fn replay(provider: Provider, route: u64, link: Box<dyn crate::surface::Link>) -> std::io::Result<Vec<Box<dyn Part>>> {
    replay_with(provider, route, link, std::sync::Arc::new(files::source::Native::default()))
}

#[cfg(feature = "capture")]
pub fn replay_with(provider: Provider, route: u64, link: Box<dyn crate::surface::Link>, io: std::sync::Arc<dyn files::source::Io>) -> std::io::Result<Vec<Box<dyn Part>>> {
    let mut parts = all_with(provider.clone(), crate::surface::Peer::App, io)?;
    let at = parts.iter().position(|part| part.id() == <messages::api::commands::SshOpen as messages::api::Call>::PART).expect("ssh serves host routes");
    parts[at] = Box::new(ssh::Ssh::replay(provider.clone(), route, link)?);
    Ok(parts)
}

/// Every part this helper serves; `open`: the ssh transports of this build.
#[cfg(feature = "local")]
pub fn all(provider: Provider, peer: crate::surface::Peer) -> std::io::Result<Vec<Box<dyn Part>>> {
    all_with(provider, peer, files::source::configured(&Default::default()))
}

/// Actual parts with observable source-file I/O; download cache operations remain derived work.
#[cfg(feature = "local")]
pub fn all_with(provider: Provider, peer: crate::surface::Peer, io: std::sync::Arc<dyn files::source::Io>) -> std::io::Result<Vec<Box<dyn Part>>> {
    factory(provider,peer,io,Default::default())?()
}

/// Fresh per-client adapters over one retained backend and source-I/O boundary; `tape`: the reactor's (tape.rs).
#[cfg(feature = "local")]
pub fn factory(provider: Provider, peer: crate::surface::Peer, io: std::sync::Arc<dyn files::source::Io>, tape: crate::tape::Tape) -> std::io::Result<impl FnMut() -> std::io::Result<Vec<Box<dyn Part>>>> {
    factory_with_git(provider,peer,io,tape,std::sync::Arc::new(git::source::Native))
}

/// The same retained parts, with explicit physical Git I/O supplied by their host.
#[cfg(feature = "local")]
pub fn factory_with_git(provider: Provider, peer: crate::surface::Peer, io: std::sync::Arc<dyn files::source::Io>, tape: crate::tape::Tape, git: std::sync::Arc<dyn git::source::Io>) -> std::io::Result<impl FnMut() -> std::io::Result<Vec<Box<dyn Part>>>> {
    let startup=Startup::new(tape.clone());
    factory_on(provider,peer,io,tape,git,startup)
}

#[cfg(feature="local")]
pub use crate::native::startup::Startup;
#[cfg(feature="local")]
pub fn factory_on(provider:Provider,peer:crate::surface::Peer,io:std::sync::Arc<dyn files::source::Io>,tape:crate::tape::Tape,git:std::sync::Arc<dyn git::source::Io>,startup:std::rc::Rc<Startup>)->std::io::Result<impl FnMut()->std::io::Result<Vec<Box<dyn Part>>>>{
    let git=git::source::taped(&tape,git)?;
    let inputs=startup.inputs();
    let helper=if peer.journal(){None}else{Some(helper::Helper::on(peer!=crate::surface::Peer::App,tape.clone(),io.clone(),startup)?)};
    Ok(move || {
    let Some(helper)=helper.as_ref() else{return Ok(vec![Box::new(system::System) as Box<dyn Part>])};
    let panes = crate::ssh::Panes::default();
    let client = self::mux::Client::new(&helper);
    let images = pty::Images::default();
    Ok(vec![Box::new(permission::Permission::new(helper.clone(), peer)?) as Box<dyn Part>, Box::new(local::Local::new(helper.timing())), Box::new(self::git::Git::with(helper.clone(),git.clone())?), Box::new(self::mux::Mux::new(helper.clone(), panes.clone(), client.clone())?), Box::new(files::Files::with(helper.clone(), &files::root()?, io.clone())?.viewing(client.clone(), images.clone())), Box::new(self::chat::Chat::new(helper.clone())), Box::new(stats::Stats::new(helper.clone())?), Box::new(pty::Pty::new(helper.clone(), client.clone()).viewing(images)), Box::new(mosh::Mosh::new(helper.clone(),client.clone())), Box::new(ssh::Ssh::new(provider.clone(), panes)?.taped(tape.clone(),inputs.clone()).watching(helper.clone(),client.clone())?), Box::new(udp::Udp::new(tape.clone(),helper.native().borrow().startup.clone())), Box::new(system::System)])
    })
}

/// Without local processes, the parts with a parent role (what hosts send them they rebuild for the app, in the same
/// order as above), ssh, local connection settings and the app's own I/O (system: the phone's app records too). There is no instance of the helper's own process crates.
#[cfg(not(feature = "local"))]
pub fn all(provider: Provider, peer: crate::surface::Peer) -> std::io::Result<Vec<Box<dyn Part>>> {
    all_with(provider, peer, files::source::configured(&Default::default()))
}

#[cfg(not(feature = "local"))]
pub fn all_with(provider: Provider, peer: crate::surface::Peer, io: std::sync::Arc<dyn files::source::Io>) -> std::io::Result<Vec<Box<dyn Part>>> {
    factory(provider,peer,io,Default::default())?()
}

#[cfg(not(feature = "local"))]
pub fn factory(provider: Provider, peer: crate::surface::Peer, io: std::sync::Arc<dyn files::source::Io>, tape: crate::tape::Tape) -> std::io::Result<impl FnMut() -> std::io::Result<Vec<Box<dyn Part>>>> {
    let inputs=crate::io::Inputs::new(tape.clone());factory_on(provider,peer,io,tape,inputs)
}
#[cfg(not(feature="local"))]
pub fn factory_on(provider:Provider,peer:crate::surface::Peer,io:std::sync::Arc<dyn files::source::Io>,tape:crate::tape::Tape,inputs:crate::io::Inputs)->std::io::Result<impl FnMut()->std::io::Result<Vec<Box<dyn Part>>>>{
    Ok(move || if peer.journal(){Ok(vec![Box::new(system::System) as Box<dyn Part>])}else{Ok(vec![Box::new(permission::Permission::new(peer)) as Box<dyn Part>, Box::new(local::Local::new(Default::default())), Box::new(git::Git::default()), Box::new(mux::Mux::default()), Box::new(files::Files::observed(&files::root()?, io.clone(), tape.clone())?), Box::new(chat::Chat::default()), Box::new(stats::Stats::default()), Box::new(pty::Pty::default()), Box::new(ssh::Ssh::new(provider.clone(), Default::default())?.taped(tape.clone(),inputs.clone())), Box::new(system::System)])})
}
