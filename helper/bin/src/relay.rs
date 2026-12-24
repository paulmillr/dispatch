//! ssh.open's link to a host (spec "helper interfaces"): the host runs `local` on ssh's channel, the link's envelopes
//! both ways; with our UDP protocol on, the same envelopes with its udp.open server (the same surface, udp.rs) once
//! datagrams went both ways, ssh's channel let go then; the channel kept when none did in time (the server closed with
//! udp.close). Either way the route behaves the same.
use crate::bootstrap;
use crate::ssh::Channel;
use crate::surface::{Link, Pipe};
use crate::udp;
use messages::api::{Call, Envelope, EnvelopeCall, EnvelopeCancel, EnvelopeResult, Outcome, SshHostParams, UdpCloseParams, UdpOpenParams, UdpServer, commands};
use ssp::transport::Role;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::ops::ControlFlow;
use std::os::fd::RawFd;
use crate::udp::{key::Key, conn, way::Way};
use std::collections::{BTreeMap, BTreeSet};

/// One outgoing link's numbers. Sources name incoming links; owner tokens distinguish local callers on a source
/// without creating another object namespace (a part recovering an app object still refers to that app object).
pub struct Table<T> {
    serial: u64,
    object: u32,
    calls: BTreeMap<(u64, T, u64), u64>,
    /// Each pending call: its source, owner and number there, its part and command, whether its objects are the
    /// source's (`send`; else this helper's own: `call`), and when it was made (`at`'s clock).
    pending: BTreeMap<u64, (u64, T, u64, u16, u16, bool, u64)>,
    clock: u64,
    /// When the link's other end last said something (`heard`).
    heard: u64,
    objects: BTreeMap<(u64, u32), u32>,
    owners: BTreeMap<u32, (u64, u32)>,
    sources: BTreeSet<u64>,
    /// The pending calls that went to the link (`went`): its other end answers only those (`asked`). One a part of
    /// this helper took instead (a host file's read: parts/files/stream.rs `relay`) is pending here too, and is
    /// answered here alone.
    asked: BTreeSet<u64>,
    /// The pending close calls (`RELEASES`) and the link object each closes: its number is forgotten once the close is
    /// answered, so the maps keep only open objects (one entry per open would otherwise stay for the link's life).
    releasing: BTreeMap<u64, u32>,
}

/// The commands that close an object: once one is answered, its object's number on the link is forgotten.
const RELEASES: [(u16, u16); 5] = [
    (commands::PtyClose::PART, commands::PtyClose::ID), (commands::MuxClose::PART, commands::MuxClose::ID),
    (commands::FilesClose::PART, commands::FilesClose::ID), (commands::GitClose::PART, commands::GitClose::ID),
    (commands::ChatClose::PART, commands::ChatClose::ID),
];

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self { serial: 0, object: 0, calls: BTreeMap::new(), pending: BTreeMap::new(), clock: 0, heard: 0,
            objects: BTreeMap::new(), owners: BTreeMap::new(), sources: BTreeSet::new(), asked: BTreeSet::new(), releasing: BTreeMap::new() }
    }
}

impl<T: Clone + Ord> Table<T> {
    pub fn source(&mut self, source: u64) { self.sources.insert(source); }

    pub fn owner(&self, call: u64) -> Option<&T> { self.pending.get(&call).map(|(_, owner, ..)| owner) }

    /// The calls sent on this link not answered yet (this link's numbers).
    pub fn pending(&self) -> Vec<u64> { self.pending.keys().copied().collect() }

    /// Those calls with what each asked (its part and command): what a carrier taking the link over answers.
    pub fn carried(&self) -> Vec<(u64, u16, u16)> { self.pending.iter().map(|(&number, &(_, _, _, part, command, ..))| (number, part, command)).collect() }
    pub(crate) fn pending_count(&self) -> usize { self.pending.len() }
    /// Its maps' sizes, for tests: pending calls, their callers' numbers, those the link was asked, objects (the larger of
    /// its two maps of them).
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> [usize; 4] { [self.pending.len(), self.calls.len(), self.asked.len(), self.objects.len().max(self.owners.len())] }

    /// The link's clock now (ms): calls made from here on are made then (`due`).
    pub(crate) fn at(&mut self, now: u64) { self.clock = now; }

    /// What pending call `call` asked: its part and command (how its result reads).
    pub(crate) fn kind(&self, call: u64) -> Option<(u16, u16)> { self.pending.get(&call).map(|&(_, _, _, part, command, ..)| (part, command)) }

    /// The link's other end said something at `now` (an envelope of its own came).
    pub(crate) fn heard(&mut self, now: u64) { self.heard = self.heard.max(now); }

    /// Whether the other end went on talking for `limit` ms past one of this helper's own calls (`call`: a recovery,
    /// which a correct host answers at once) without answering it. A silent link (a laptop asleep, a network gone) is
    /// its transport's to time out, never this. The app's own calls have no such bound: some take long.
    pub(crate) fn overdue(&self, limit: u64) -> bool {
        self.pending.values().any(|(.., translate, made)| !translate && self.heard >= made.saturating_add(limit))
    }

    /// Its pending call `call` (this link's number) goes to the link now.
    pub(crate) fn went(&mut self, call: u64) { if self.pending.contains_key(&call) { self.asked.insert(call); } }

    /// Whether the link's other end was asked `call` and has not answered it: what it says of any other number is no
    /// answer (a host names the result of no call this helper answers itself).
    pub(crate) fn asked(&self, call: u64) -> bool { self.asked.contains(&call) }

    /// Forward a source's call or cancel. Call and object numbers belong solely to this outgoing link.
    pub fn send(&mut self, source: u64, owner: T, envelope: Envelope) -> io::Result<Option<Envelope>> {
        let broken = || io::Error::new(io::ErrorKind::InvalidData, "forwarded object references do not read");
        let mut closed = None;
        let envelope = match envelope {
            Envelope::Call(mut call) => {
                messages::api::Command::objects(call.part, call.command, &call.params, &mut |_| {}).ok_or_else(broken)?;
                let closes = RELEASES.contains(&(call.part, call.command));
                call.params = messages::api::Command::objects_mut(call.part, call.command, &call.params, &mut |object| {
                    let number = *self.objects.entry((source, object)).or_insert_with(|| {
                        self.object = self.object.checked_add(1).expect("link object numbers exhausted");
                        self.owners.insert(self.object, (source, object));
                        self.object
                    });
                    if closes { closed = Some((object, number)); }
                    number
                }).ok_or_else(broken)?;
                Envelope::Call(call)
            }
            envelope => envelope,
        };
        let sent = self.number(source, owner, envelope, true)?;
        // A close: the source's object no longer names this number (an open of it again gets a new one); the number
        // still finds the source until the close is answered.
        if let (Some((object, number)), Some(Envelope::Call(call))) = (closed, &sent) {
            self.objects.remove(&(source, object));
            self.releasing.insert(call.call, number);
        }
        Ok(sent)
    }

    /// A local recovery caller already uses this link's object namespace; only its call number changes.
    pub fn call(&mut self, source: u64, owner: T, envelope: Envelope) -> io::Result<Option<Envelope>> {
        self.number(source, owner, envelope, false)
    }

    fn number(&mut self, source: u64, owner: T, envelope: Envelope, translate: bool) -> io::Result<Option<Envelope>> {
        let envelope = match envelope {
            Envelope::Call(mut call) => {
                let key = (source, owner.clone(), call.call);
                if self.calls.contains_key(&key) {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "forwarded call is already pending"));
                }
                self.serial = self.serial.checked_add(1).expect("link call numbers exhausted");
                self.pending.insert(self.serial, (source, owner, call.call, call.part, call.command, translate, self.clock));
                self.calls.insert(key, self.serial);
                call.call = self.serial;
                Envelope::Call(call)
            }
            Envelope::Cancel(mut cancel) => {
                let Some(number) = self.calls.remove(&(source, owner, cancel.call)) else { return Ok(None) };
                self.pending.remove(&number).expect("forwarded cancel has its pending call");
                self.asked.remove(&number);
                self.releasing.remove(&number);
                cancel.call = number;
                Envelope::Cancel(cancel)
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "forwarding expects a call or cancel")),
        };
        self.sources.insert(source);
        Ok(Some(envelope))
    }

    /// Replies recover the original caller; object notifications recover their incoming link. Notifications with
    /// no object references belong to every source, but only those whose definition may name none: one that always
    /// names an object (`Notify::object_scoped`) goes to that object's owner or nowhere. One this version does not know
    /// (a newer host's part) goes as it came to the only source there is, and nowhere when there are several: whose it
    /// is cannot be told. Cancelled calls and released objects have no recipient.
    pub fn receive(&mut self, envelope: Envelope) -> io::Result<Vec<(u64, Option<T>, Envelope)>> {
        let broken = || io::Error::new(io::ErrorKind::InvalidData, "returned object references do not read");
        match envelope {
            Envelope::Result(mut result) => {
                let Some((source, owner, number, part, command, translate, _)) = self.pending.remove(&result.call) else { return Ok(Vec::new()) };
                self.asked.remove(&result.call);
                // An object closed: what comes for its number from now on has no recipient.
                if let Some(object) = self.releasing.remove(&result.call) && matches!(result.outcome, Outcome::Ok(_)) { self.owners.remove(&object); }
                self.calls.remove(&(source, owner.clone(), number)).expect("returned call has its source number");
                if let Outcome::Ok(bytes) = &mut result.outcome && translate {
                    let mut valid = true;
                    *bytes = messages::api::Command::result_objects_mut(part, command, bytes, &mut |object| {
                        match self.owners.get(&object).filter(|(link, _)| *link == source) {
                            Some((_, number)) => *number,
                            None => { valid = false; object }
                        }
                    }).ok_or_else(broken)?;
                    if !valid { return Err(broken()); }
                }
                result.call = number;
                Ok(vec![(source, Some(owner), Envelope::Result(result))])
            }
            Envelope::Notify(mut notify) => {
                let Some(scoped) = messages::api::Notify::object_scoped(notify.part, notify.notify) else {
                    let only = (self.sources.len() == 1).then(|| *self.sources.iter().next().unwrap());
                    return Ok(only.map(|source| (source, None, Envelope::Notify(notify))).into_iter().collect());
                };
                let (mut source, mut valid) = (None, true);
                notify.data = messages::api::Notify::objects_mut(notify.part, notify.notify, &notify.data, &mut |object| {
                    match self.owners.get(&object) {
                        Some((link, number)) if source.is_none_or(|s| s == *link) => { source = Some(*link); *number }
                        _ => { valid = false; object }
                    }
                }).ok_or_else(broken)?;
                if !valid || scoped && source.is_none() { return Ok(Vec::new()); }
                let sources: Vec<_> = source.map_or_else(|| self.sources.iter().copied().collect(), |s| vec![s]);
                Ok(sources.into_iter().map(|source| (source, None, Envelope::Notify(notify.clone()))).collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    /// An incoming link ended: cancel only its calls and stop delivering notifications for its objects.
    pub fn forget(&mut self, source: u64) -> Vec<Envelope> {
        self.sources.remove(&source);
        let calls: Vec<_> = self.pending.iter().filter(|(_, (s, ..))| *s == source).map(|(call, _)| *call).collect();
        calls.iter().for_each(|call| { self.pending.remove(call); self.asked.remove(call); self.releasing.remove(call); });
        self.calls.retain(|(s, ..), _| *s != source);
        self.objects.retain(|(s, _), _| *s != source);
        self.owners.retain(|_, (s, _)| *s != source);
        calls.into_iter().map(|call| Envelope::Cancel(EnvelopeCancel { route: 0, call })).collect()
    }

    /// The outgoing link ended: every pending caller gets exactly its own lost result.
    pub fn lost(&mut self) -> Vec<(u64, Option<T>, Envelope)> { self.lose(|_| true) }

    /// Those of its calls (`which`) went with a link that ended: each of their callers gets exactly its own lost result.
    pub fn lose(&mut self, which: impl Fn(u64) -> bool) -> Vec<(u64, Option<T>, Envelope)> {
        let calls: Vec<_> = self.pending.keys().copied().filter(|call| which(*call)).collect();
        calls.into_iter().flat_map(|call| self.receive(Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Error("lost".into()) })).expect("lost has no object references")).collect()
    }
}

/// The most recovery calls (state have, get_hashes) a part keeps open on a host's link for one object (each
/// root a host sent made one, without bound): a request and its acknowledgement with room for a walk; past it the
/// newest waits for an answer, replacing one waiting before.
pub const RECOVERIES: usize = 8;

/// Call numbers on a host's link from here up are this helper's own (its parts', surface.rs `Out::call`, then the
/// relay's): the app's are below.
pub const RESERVED: u64 = 1 << 63;

/// The lowest of the objects a viewer numbers for itself on its link (view.rs `FIRST`, `SECOND`: the top of the object
/// space; the app counts its own up from 1). On a host typed in a pane the viewer shares that link with the app's
/// helper: what else there numbers objects down from the top starts below it.
pub const VIEWER: u32 = u32::MAX - 1;

/// The relay's own calls on a host's link: udp.open, then udp.close; ssh.host.
pub const OWN: u64 = u64::MAX;
pub const HOST: u64 = OWN - 1;

/// Why a host is on ssh's channel by design, never a failure: ssh reaches it through a ProxyJump or ProxyCommand, so
/// this side has no address of the host's (spec: "when ssh command is complex (multi-hop ssh to remote server) udp
/// protocol may not work, we should gracefully degrade to ssh in this case").
pub const MULTIHOP: &str = "multi-hop";

/// How hosts' links are carried, the helper's `DISPATCH_TRANSPORT` (set, its shells get it too: native/startup.rs
/// INTEGRATION; unset, they keep their own environment's): `auto` (also unset), UDP once it comes up and ssh's channel when it does not (spec: "gracefully degrade
/// to ssh"); `ssh`, never UDP (a pane's login keeps its ssh master, which the old app's tests drive); `udp`, UDP
/// required end to end (tests, the bed): ssh's channel is an error unless it is the design (`MULTIHOP`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Auto, Ssh, Udp }

/// What the helper read when it started (`Mode::start`).
static MODE: std::sync::Mutex<Option<Result<Mode, String>>> = std::sync::Mutex::new(None);

impl Mode {
    /// Read at a helper's start (cli.rs; in the app's process, each start of its linked helper: surface.rs `serving`):
    /// what its decisions use until the next start.
    pub fn start() -> io::Result<Mode> {
        let mode = Mode::read(std::env::var_os("DISPATCH_TRANSPORT").as_deref());
        *MODE.lock().unwrap() = Some(mode.clone());
        mode.map_err(io::Error::other)
    }

    /// The helper's: read at its start, or now when nothing started it (a replay's peer).
    pub fn get() -> io::Result<Mode> {
        let kept = MODE.lock().unwrap().clone();
        kept.map_or_else(Mode::start, |mode| mode.map_err(io::Error::other))
    }

    fn read(value: Option<&std::ffi::OsStr>) -> Result<Mode, String> {
        match value.map(|value| value.to_str()) {
            None | Some(Some("auto")) => Ok(Mode::Auto),
            Some(Some("ssh")) => Ok(Mode::Ssh),
            Some(Some("udp")) => Ok(Mode::Udp),
            Some(_) => Err("DISPATCH_TRANSPORT must be auto, ssh or udp when set".into()),
        }
    }

    /// Where UDP goes for a host this side's ssh reached at `peer` (else why it has no address: `MULTIHOP` through a
    /// hop), unless `pipe` asks for ssh's channel; else why the host stays on it (none when asked for).
    pub fn udp(self, pipe: Option<bool>, peer: Result<IpAddr, String>) -> io::Result<Result<IpAddr, Option<String>>> {
        match (self, pipe, peer) {
            (Mode::Ssh, ..) => Ok(Err(None)),
            (_, Some(true), _) => self.fallback("pipe was requested").map(|()| Err(None)),
            (_, _, Err(why)) => self.fallback(&why).map(|()| Err(Some(why))),
            (_, _, Ok(peer)) => Ok(Ok(peer)),
        }
    }

    /// A host on ssh's channel for `why`: an error when UDP is required, unless ssh is the design (`MULTIHOP`).
    pub fn fallback(self, why: &str) -> io::Result<()> {
        if self == Mode::Udp && why != MULTIHOP { return Err(io::Error::other(format!("UDP required: {why}"))); }
        Ok(())
    }
}

/// How long UDP has at least to come up once udp.open's server is there, ms, and at least as long as getting there
/// took (the host's start over ssh and udp.open's round trip: UDP's first answer needs round trips too, a slow link's
/// are long): no datagram authenticated both ways by then (a firewall drops UDP, a jump host is in between), the host
/// stays on ssh's channel (spec: "udp protocol may not work, we should gracefully degrade to ssh").
const FALLBACK: u64 = 3000;

/// A host's link: its `local` on ssh's channel (the lease in the pipe), its UDP server, or a pane's `dispatch-helper ssh`
/// that has it (its socket: view.rs `Door`).
pub enum Remote {
    Channel(Pipe),
    Udp(udp::Stream),
    Attached(Pipe),
    #[cfg(feature = "capture")]
    Replay(Box<dyn Link>),
}

/// A channel's final flush and SSH completion run on an owned worker, outside the reactor.
pub(crate) type Release = Box<dyn FnOnce() -> io::Result<()> + Send>;

impl Remote {
    /// A pane's launcher says its own carrier (ssh.opened); this pipe is only the connection to it.
    pub fn transport(&self) -> Option<messages::api::HostTransport> {
        match self {
            Self::Channel(_) => Some(messages::api::HostTransport::SSH),
            Self::Udp(_) => Some(messages::api::HostTransport::UDP),
            Self::Attached(_) => None,
            #[cfg(feature = "capture")]
            Self::Replay(_) => Some(messages::api::HostTransport::UDP),
        }
    }

    pub fn new(Channel { input, output, lease, .. }: Channel) -> io::Result<Remote> {
        // Paced: its `local` beats too (ssh.rs asks it to).
        Ok(Remote::Channel(Pipe::new(input, output, Some(lease), true)?))
    }

    /// Kept on a recording reactor's `tape` as `section`: what its link does (a channel's or a pane launcher's; UDP's
    /// is kept by `Trying`).
    pub fn record(&mut self,tape:&crate::tape::Tape,section:&str,inputs:&crate::io::Inputs)->io::Result<()>{
        if let Remote::Channel(pipe)|Remote::Attached(pipe)=self{pipe.record(tape,section,inputs)?;}Ok(())
    }

    /// Whether the host's channel ended for good (`Exit::Refused`: a host key that changed at a key re-exchange).
    pub fn refused(&mut self) -> bool {
        let Remote::Channel(pipe) = self else { return false };
        use crate::ssh::Completion;
        pipe.lease.as_mut().and_then(|lease|lease.state().ok()).is_some_and(|state|state.exit == Some(crate::ssh::Exit::Refused))
    }

    /// What ssh said (its diagnostics), for a host that ended on its channel.
    pub fn said(&mut self) -> String {
        let Remote::Channel(pipe) = self else { return String::new() };
        use crate::ssh::Completion;
        pipe.lease.as_mut().and_then(|lease|lease.state().ok()).map(|state|String::from_utf8_lossy(&state.stderr).trim().to_string()).unwrap_or_default()
    }


    /// Asks the host's helper what host it is (ssh.host, the relay's own call `HOST`).
    pub fn ask(&mut self, now: u64) -> io::Result<()> {
        self.send(now, own::<commands::SshHost>(HOST, SshHostParams {}.encoded()))
    }

    /// Moves to UDP's `stream`: the channel let go (its `local` ends with its input; udp.open's server lives on), or a
    /// pane login's route taken over.
    pub fn udp(&mut self, stream: udp::Stream) -> io::Result<()> {
        match std::mem::replace(self, Remote::Udp(stream)) {
            Remote::Channel(pipe) => release(pipe),
            Remote::Udp(_) => unreachable!("a host moves to UDP once, from its channel"),
            // Its pane's login let go: this side took the route over (its connection to the login ends here).
            Remote::Attached(pipe) => { drop(pipe); Ok(()) },
            #[cfg(feature = "capture")]
            Remote::Replay(_) => unreachable!("a replay owns its transport"),
        }
    }

    /// Its pane's login took the route over (a fresh epoch of the same server, through its socket `by`): this side's
    /// stream goes without a bye (the server already follows the newer epoch).
    pub fn adopt(&mut self, by: Remote) { drop(std::mem::replace(self, by)); }

    /// Whether ssh on its channel ended already (its completion came), without waiting for it; never on another link.
    pub fn exited(&mut self) -> bool {
        let Remote::Channel(pipe) = self else { return false };
        pipe.lease.as_mut().is_some_and(|lease| crate::ssh::Completion::state(lease).is_ok_and(|state| state.exit.is_some()))
    }

    /// Readable when ssh on its channel says more or ends (its lease); none on another link.
    pub fn completion(&self) -> Option<crate::io::Descriptor> {
        let Remote::Channel(pipe) = self else { return None };
        pipe.lease.as_ref()?.descriptor.clone()
    }

    /// How the host's helper ended, its link (ssh's channel) having ended: ssh's exit status and diagnostics; none on
    /// another link.
    pub fn ended(self, stop: &crate::ssh::Stop) -> Option<crate::ssh::State> {
        let Remote::Channel(pipe) = self else { return None };
        let stream=pipe.finish().ok()?;
        let(mut input,mut lease)=stream.finish().ok()?;
        let result=input.close(||{}).and_then(|()|lease.as_mut().ok_or_else(||io::ErrorKind::NotConnected.into()).and_then(|lease|bootstrap::ended(lease,stop)));
        let closed=lease.as_mut().map_or(Ok(()),|lease|lease.close(||{}));
        result.and_then(|state|closed.map(|()|state)).ok()
    }

    /// Lets the host go: on its channel its `local` ends with its input, and ssh after it; on UDP a bye; a pane's
    /// launcher hears what waits for it first.
    pub fn close(self, now: u64) -> io::Result<Option<Release>> {
        match self {
            Remote::Channel(pipe) => Ok(Some(Box::new(move || release(pipe)))),
            Remote::Udp(mut stream) => Ok(Some(Box::new(move || { stream.end(now); Ok(()) }))),
            Remote::Attached(pipe) => Ok(Some(Box::new(move || pipe.finish().map(drop)))),
            #[cfg(feature = "capture")]
            Remote::Replay(mut link) => { link.end(now); Ok(None) },
        }
    }

    fn link(&self) -> &dyn Link {
        match self {
            Remote::Channel(pipe) | Remote::Attached(pipe) => pipe,
            Remote::Udp(stream) => stream,
            #[cfg(feature = "capture")]
            Remote::Replay(link) => &**link,
        }
    }

    fn link_mut(&mut self) -> &mut dyn Link {
        match self {
            Remote::Channel(pipe) | Remote::Attached(pipe) => pipe,
            Remote::Udp(stream) => stream,
            #[cfg(feature = "capture")]
            Remote::Replay(link) => &mut **link,
        }
    }
}

/// Who said an envelope that came on a host's link. On a pane's launcher's link (its door's) two speak: the launcher,
/// its own word (its state, its questions, its answers), and the host it relays. Which one is the route the launcher
/// put the envelope on, never what the envelope says; on any other link only the host speaks.
pub(crate) enum Said { Launcher(Envelope), Host(Envelope) }

/// The route of a launcher's link its host's envelopes are on (view/door.rs `hosted`). Here, not in the viewer: the
/// viewer is this machine's processes' (feature `local`), and a helper without them (the iPhone app's) reads links too.
pub(crate) const HOSTED: u64 = 1;

impl Remote {
    /// What came on the link, by who said it (`Link::receive` otherwise). A host: its own route's envelopes (0; its
    /// others are the hosts it opened, not relayed yet). A pane's launcher's link: the launcher's own word is on route
    /// 0, and what its host sent on the route the launcher relays it on (view/door.rs `hosted`), given here as the
    /// host's own again.
    pub(crate) fn heard(&mut self, now: u64, ready: &[(bool, bool)]) -> io::Result<Option<Vec<Said>>> {
        let door = matches!(self, Remote::Attached(_));
        let got = self.link_mut().receive(now, ready)?;
        Ok(got.map(|envelopes| envelopes.into_iter().filter_map(|envelope| match crate::surface::route(&envelope)? {
            0 if door => Some(Said::Launcher(envelope)),
            0 => Some(Said::Host(envelope)),
            HOSTED if door => Some(Said::Host(crate::surface::routed(envelope, 0))),
            _ => None,
        }).collect()))
    }
}

/// A pipe's ssh let go: what waits written, its input ended, ssh once its `local` ended (bootstrap.rs `release`).
fn release(pipe:Pipe)->io::Result<()>{bootstrap::release(pipe.finish()?)}

impl Link for Remote {
    fn report(&self) -> Option<messages::api::LocalLink> { self.link().report() }
    fn rto(&self) -> Option<u64> { self.link().rto() }
    fn password(&mut self, enabled: bool) { self.link_mut().password(enabled) }
    fn timing(&mut self, timing: &crate::timing::Timing) { self.link_mut().timing(timing) }
    fn budget(&self, now: u64, class: crate::surface::Class) -> usize {
        self.link().budget(now, class)
    }
    fn busy(&self) -> std::collections::BTreeSet<crate::surface::Stream> { self.link().busy() }

    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{self.link().descriptors()}

    fn deadline(&self, now: u64) -> Option<u64> {
        self.link().deadline(now)
    }

    /// The host's own route's envelopes (its others are the hosts it opened, not relayed yet).
    fn receive(&mut self, now: u64, ready: &[(bool, bool)]) -> io::Result<Option<Vec<Envelope>>> {
        let got = self.link_mut().receive(now, ready)?;
        Ok(got.map(|envelopes| envelopes.into_iter().filter(|e| crate::surface::route(e) == Some(0)).collect()))
    }

    fn send(&mut self, now: u64, envelopes: Vec<Envelope>) -> io::Result<()> {
        self.link_mut().send(now, envelopes)
    }
}

/// The relay's own call `call` on the host's route.
fn own<C: Call>(call: u64, params: Vec<u8>) -> Vec<Envelope> {
    vec![Envelope::Call(EnvelopeCall { route: 0, call, part: C::PART, command: C::ID, params })]
}

/// UDP coming up for a host on ssh's channel: udp.open asked (the relay's own call) at `asked`, the host's start begun
/// at `begun`, the host's address as this side's ssh reached it (`peer`); once it answered (`until` set), the port of
/// the server it started and that server's stream trying until `until` (ms, the link's clock); why UDP is not up if it
/// never comes (`reason`); the mode it began in (`mode`: whether giving up is an error).
pub struct Trying {
    mode: Mode,
    begun: u64,
    peer: IpAddr,
    asked: u64,
    until: Option<u64>,
    offer: Option<UdpServer>,
    ports: Option<std::ops::RangeInclusive<u16>>,
    client: Option<String>,
    stream: Option<udp::Stream>,
    reason: Option<String>,
    /// Where its stream is kept (a recording reactor's tape, its section) or comes from (a replay's).
    taped: (crate::tape::Tape, String),
    inputs:crate::io::Inputs,
}

impl Trying {
    /// Its stream kept on (or, replaying, from) `tape` as `section`.
    pub fn taped(self,tape:&crate::tape::Tape,section:&str,inputs:&crate::io::Inputs)->Trying{
        Trying{taped:(tape.clone(),section.into()),inputs:inputs.clone(),..self}
    }

    /// Asks the host on `remote` for its UDP server at `now`, the host's start having taken `took` ms, to reach it where
    /// this side's ssh did (`peer`), as the helper's mode decides (`Mode::udp`); else why not.
    pub fn new(remote: &mut impl Link, now: u64, took: u64, pipe: Option<bool>, peer: Result<IpAddr, String>, client: Option<String>) -> io::Result<Result<Trying, Option<String>>> {
        let mode = Mode::get()?;
        let peer = match mode.udp(pipe, peer)? { Ok(peer) => peer, Err(why) => return Ok(Err(why)) };
        remote.send(now, own::<commands::UdpOpen>(OWN, UdpOpenParams { client:client.clone(), network_timeout:std::env::var("MOSH_SERVER_NETWORK_TMOUT").ok().and_then(|s|s.trim().parse().ok()) }.encoded()))?;
        Ok(Ok(Trying { mode, begun: now.saturating_sub(took), peer, asked: now, until: None, offer: None, ports: None, client, stream: None, reason: None, taped: Default::default(),inputs:crate::io::Inputs::new(Default::default()) }))
    }

    /// Enforce a port range explicitly requested for this login.
    pub fn ports(mut self, range: std::ops::RangeInclusive<u16>) -> Self {
        self.ports = Some(range);
        self
    }

    /// The result of the relay's own call, at `now`: udp.open's server, whose stream starts; anything else (an error,
    /// a server this side cannot reach) refuses UDP. Later results (udp.close's) change nothing.
    pub fn answer(&mut self, result: &EnvelopeResult, now: u64) {
        if self.until.is_some() {
            return;
        }
        self.until = Some(now + FALLBACK.max(now - self.begun));
        let server = match &result.outcome {
            Outcome::Ok(data) => commands::UdpOpen::read_result(data).ok_or_else(|| "invalid udp.open response".to_string()),
            Outcome::Error(why) => Err(format!("udp.open: {why}")),
            other => Err(format!("udp.open: {other:?}")),
        };
        let started = server.and_then(|server| {
            self.offer = Some(server.clone());
            if self.ports.as_ref().is_some_and(|ports| !ports.contains(&server.port)) {
                return Err("UDP port outside requested range".into());
            }
            stream(&server, self.peer, &self.taped,&self.inputs).map_err(|error| error.to_string())
        });
        // Why, should it never answer: the host ssh reached is there, so UDP to it is what does not pass (a firewall).
        (self.stream, self.reason) = match started {
            Ok(stream) => (Some(stream), Some("udp blocked".into())),
            Err(reason) => (None, Some(reason)),
        };
    }

    /// udp.open answered without a server this side reaches.
    fn refused(&self) -> bool {
        self.until.is_some() && self.stream.is_none()
    }

    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{
        self.stream.as_ref().map(|s|s.descriptors()).unwrap_or_default()
    }

    /// When it gives up: UDP's time once udp.open answered; before, as any wait without progress (ssh.rs `QUIET`).
    fn limit(&self) -> u64 {
        self.until.unwrap_or(self.asked + crate::ssh::QUIET.as_millis() as u64)
    }

    pub fn deadline(&self, now: u64) -> u64 {
        self.stream.as_ref().and_then(|s| s.deadline(now)).unwrap_or(self.limit()).min(self.limit())
    }

    /// A step of the UDP stream (readiness in `fds`' order): nothing is called on it yet, so nothing comes. A stream that
    /// breaks (what came does not read: a host of another version) is UDP not coming up, why kept for `settle`.
    pub fn step(&mut self, now: u64, ready: &[(bool, bool)]) {
        if let Some(Err(error)) = self.stream.as_mut().map(|s| s.receive(now, ready)) { (self.stream, self.reason) = (None, Some(error.to_string())); }
    }

    /// After a step at `now`: UDP up, its stream (a datagram came from the server: it answers only a viewer it heard,
    /// so they went both ways); refused or past its time, none (given up: `end`); else still trying.
    pub fn settle(mut self, remote: &mut impl Link, now: u64) -> io::Result<ControlFlow<(Option<udp::Stream>, Option<String>), Trying>> {
        if self.stream.as_ref().is_some_and(|s| s.heard().is_some()) {
            return Ok(ControlFlow::Break((self.stream, None)));
        }
        if !self.refused() && now < self.limit() {
            return Ok(ControlFlow::Continue(self));
        }
        let reason = self.reason.clone().unwrap_or_else(|| "udp.open did not reply".into());
        // Lost contact keeps an authenticated server for reconnect; cancel only an unused discovery offer.
        self.stream.take();
        let mode = self.mode;
        self.end(remote, now)?;
        mode.fallback(&reason)?;
        Ok(ControlFlow::Break((None, Some(reason))))
    }

    /// Owner cleanup closes even an unconfirmed stream, then cancels an unused offer or unanswered udp.open.
    pub fn end(mut self, remote: &mut impl Link, now: u64) -> io::Result<()> {
        if let Some(stream) = &mut self.stream { stream.end(now); }
        match (self.offer, self.until) {
            (Some(server), _) => remote.send(now, own::<commands::UdpClose>(OWN, UdpCloseParams { port:server.port, epoch:server.epoch, client:self.client, key:Some(server.key) }.encoded())),
            (None, None) => remote.send(now, vec![Envelope::Cancel(EnvelopeCancel { route: 0, call: OWN })]),
            (None, Some(_)) => Ok(()),
        }
    }
}

/// The stream to `server` (udp.open's answer) at `peer`, kept nowhere: a login taking over the route its local opened.
pub(crate) fn connect(server: &UdpServer, peer: IpAddr) -> io::Result<udp::Stream> {
    stream(server, peer, &Default::default(), &crate::io::Inputs::new(Default::default()))
}

/// The stream to udp.open's server, its port and key, at the host this side's ssh reached (`peer`).
fn stream(server: &UdpServer, peer: IpAddr, (tape, section): &(crate::tape::Tape, String),inputs:&crate::io::Inputs) -> io::Result<udp::Stream> {
    // A server can select a custom range through DISPATCH_PROTOCOL_UDP_PORT.
    if server.port == 0 { return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid UDP server port")); }
    let key = Key(server.key.as_slice().try_into().map_err(|_| io::Error::other("bad key"))?);
    let peer = SocketAddr::new(peer, server.port);
    // A server that names no epoch would have this side start at one again under the same key: its nonces again.
    let epoch = server.epoch.ok_or_else(|| io::Error::other("udp.open's server names no epoch"))?;
    let way = Way::udp(key, Role::Client, conn::VIEWER, Some(epoch)).map_err(|_| io::Error::other("no AES instructions"))?;
    let address=SocketAddr::new(crate::udp::bind::listen(peer.ip()),0);
    let link=crate::udp::socket::Link::udp_on(tape.clone(),section.clone(),crate::value::text(&address.to_string()).encoded(),Some(peer),||std::net::UdpSocket::bind(address))?;
    let mut stream=udp::Stream::new(link,way,false)?;
    stream.record(tape,section,inputs)?;
    #[cfg(feature = "capture")]
    let stream = stream.recorded(crate::surface::Recording::open(&format!("udp-{}-{}.rpl.zst", std::process::id(), server.port), &udp::STREAMS));
    Ok(stream)
}

#[cfg(test)]
#[path = "relay.test.rs"]
mod tests;
