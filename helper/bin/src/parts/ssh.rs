//! The `ssh` part (8): the hosts this helper opens over ssh (spec "helper interfaces": `local` "has `ssh.open`"),
//! each a route of the link. ssh.open starts the host's `local` (bootstrap.rs, on a thread of its own) and, unless
//! `pipe` asks for ssh's channel only, tries UDP through its udp.open (relay.rs); its result is the route, once that is
//! settled. The app's calls
//! and cancels on the route go to that host, on ssh's channel or UDP alike, with their route rewritten to its own (0);
//! its results and notifications come back on the route; on ssh's channel paced by heartbeats both ways (surface.rs
//! `Paced`). ssh.close closes a host; a host that ends is ssh.ended.
//!
//! ssh typed in a pane of this helper is `dispatch-helper ssh` there (cli.rs `login`), which opens a socket of its own
//! (view.rs `Door`; spec: "`dispatch-helper local` detect this, connects to that socket and communicates via it instead
//! of pty"): this helper finds it by the pane's process (the mux part's foreground sample, `find`) and connects. The
//! launcher draws the host in the pane (the pane is the host's shell) and owns the remote helper's connection; it says
//! its state (ssh.connecting, ssh.opened, ssh.ended about its route 0), which the app hears on a route of this link,
//! and asks its questions (consent: permission.ask), which the app answers as this helper's own. Only what the launcher
//! itself says there (its socket's route 0) is its word; what its host sends comes on a route of its own (relay.rs
//! `Said`) and is a host's, as on any link: results and notifications, never a state, a scope, a question or a call
//! (nothing a host names is run or dialled here). The launcher ending
//! ends the route (ssh.ended); it outlives this helper in a multiplexer's pane, and the next local finds it the same way.
//!
//! With ordinary consent (an empty grant) nothing starts on the host: the opening keeps the connection, and its route's
//! other end is this side's stand-in for the host's helper (plain.rs, a thread of its own), its terminals the host's shells.
use crate::parts::Part;
use messages::api;
use super::permission::ssh::Host;
use crate::relay::{HOST, MULTIHOP, OWN, Remote, Trying};
use crate::ssh::{Ask, Provider, Stop};
use crate::surface::{self, HEARTBEAT, Link, Out};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use messages::api::{Call, Envelope, EnvelopeResult, Notify, Outcome, SshConnecting, SshDestination, SshEnded, SshHost};
use messages::api::{HostTransport, SshOpenParams, SshOpened, SshRoute, SshRtt, commands, notify};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::ops::ControlFlow;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;

/// A pane's `dispatch-helper ssh` this helper connected to: its process, the tty it was found in, its login scope (the
/// pane's presentation one) and consent scope, its destination as it said them, whether the app heard of its route
/// (ssh.connecting or ssh.opened), and its questions the app has (this helper's call -> the launcher's, and whether it
/// is its consent).
struct Pane {
    pid: u32,
    launcher: Option<api::SshProcess>,
    shell: Option<api::SshProcess>,
    tty: u64,
    scope: SshDestination,
    consent: Option<SshDestination>,
    destination: String,
    said: bool,
    questions: BTreeMap<u64, (u64, bool)>,
    /// The host pane the launcher shows (its login terminal), once made.
    terminal: Option<u16>,
    /// Its OpenSSH master's control socket, as it said it (ssh.opened).
    master: Option<String>,
    /// The launcher handed to its client (ssh.opened's hidden), as it said it last.
    hidden: Option<bool>,
    /// Its terminal ended over UDP (`since`): this side takes the route over once what it called through the login
    /// before (`before`, the route's numbers) is answered, or once that wait is past its bound (`Opened::handed`); the
    /// route's envelopes wait here meanwhile (`held`) and go on the new stream. The server drops an older epoch's
    /// datagrams once the new one's came (udp/way.rs) and what it had not delivered on it, so a result in flight to the
    /// login then, or a call it relayed after that, would never answer; a result the server makes later answers on the
    /// new stream.
    handover: Option<Handover>,
}
struct Handover {
    since: u64,
    before: Vec<u64>,
    held: Vec<Envelope>,
    /// An answer came on the route in this pass: an app call's leaves the route's numbers only after it (surface.rs
    /// Out::take), so it looks again in the next, at once.
    due: bool,
}
impl Pane {
    fn verified(&self,shared:&crate::ssh::Shared)->bool {
        #[cfg(feature="local")] {
            self.launcher.as_ref().is_some_and(|login|crate::ssh::verified(&shared.sampled,self.tty,login))
        }
        #[cfg(not(feature="local"))] {let _=shared;false}
    }
}

/// A host opened: its link, UDP trying over its channel, what host it is (its helper's ssh.host, asked at `asked`),
/// the app's ssh.open call (none for a pane's), whether its route was given (once the host said and UDP settled, or the
/// pane's launcher did), why a send to it failed (it ends then).
struct Opened {
    retained: Option<Retained>,
    client: Option<String>,
    remote: Remote,
    capabilities: Vec<String>,
    preflight: Option<(super::permission::ssh::Preflight, u64, Option<bool>, Result<std::net::IpAddr, String>)>,
    trying: Option<Trying>,
    host: Option<SshHost>,
    transport: Option<HostTransport>,
    reason: Option<String>,
    asked: u64,
    /// When it is given up unless its route was given (the host's helper has not said what host it is): its setup's
    /// deadline (bootstrap.rs `start`), which its greeting shares; none for a pane's (a launcher takes as long as its
    /// login does: a person's), an ordinary host's, or a replayed host.
    by: Option<u64>,
    open: Option<u64>,
    pane: Option<Pane>,
    given: bool,
    failed: Option<String>,
    /// The round trip the app heard last (ssh.rtt), ms.
    rtt: Option<u32>,
    /// A direct opening's ssh.open params should its helper not greet, and whether it is started once more first (else
    /// the host opens as plain SSH, saying why); none for a pane's, an ordinary host's, or a replayed host.
    again: Option<(SshOpenParams, bool)>,
    /// No helper there (ordinary consent, or none starts there): its route says no host.
    ordinary: bool,
    /// Whether a notification of its host's was dropped (`hosted_notify`) and said so: once a route.
    dropped: bool,
    /// The retained login this side's opening replaces until its launcher takes it over (replace.rs).
    #[cfg(feature = "local")] replaced: Option<replace::Replaced>,
}
// The retained carrier's lifecycle calls cannot share UDP's in-flight OWN call.
const RETAIN:u64=super::permission::ssh::GRANT-1;
/// How long a closed route's launcher has to end on its own once its close was delivered and its link closed (ms): one
/// ends at once; one still running then is ended here (a debug build says so on stderr): a detached launcher that never
/// ended held the app's ssh.close, and the app's teardown, for good.
#[cfg(feature="local")]
const GRACE:u64=3_000;
/// `owed`: the detaches its launcher has yet to answer (this side answered the app's itself: they come first); `carrier`:
/// the one its route was on when it let go (a UDP login's Reconnect is this side's: `replace.rs`).
struct Retained {
    owed:u32, detached:bool,
    selected:Option<(SshOpenParams,bool)>, joining:bool,
    carrier:Option<HostTransport>,
    #[cfg(feature="local")] auth:Option<Auth>,
    #[cfg(feature="local")] replacing:Option<replace::Replacing>,
    #[cfg(feature="local")] master:Option<Box<replace::Replacing>>,
}
#[cfg(feature="local")]
#[path = "ssh/replace.rs"]
mod replace;
#[cfg(feature="local")]
struct Auth {
    helper:super::helper::Helper,
    client:std::rc::Rc<super::mux::Client>,
    pty:super::pty::Pty,
    pane:Option<u16>,
    closing:Option<u64>,
    lease:Option<crate::io::Resource<std::os::fd::OwnedFd>>,
    failure:Option<String>,
    /// How its terminal ended (its view, this side's `FIRST`, said so): kept by whichever step saw it, the login's
    /// (`step`) or a Reconnect's (replace.rs), so neither misses it when the other stepped first.
    ended:Option<Option<i32>>,
}
#[cfg(feature="local")]
impl Auth {
    fn call(&mut self,c:&api::EnvelopeCall,open:u64,now:u64,out:&mut Out)->Option<Vec<Envelope>> {
        let mut reply=Out::default();
        match api::Command::read(c.part,c.command,&c.params)? {
            api::Command::Mux(api::command::Mux::Create(p)) if self.pane.is_none() && self.closing.is_none()
                && p.command.is_some() && p.detached && p.login!=Some(true) && p.parent==0 && p.axis.is_none()=>{
                match self.create(p,open,out) {
                    Ok(created)=>reply.result(0,c.call,Outcome::Ok(created.encoded())),
                    Err(Some(error))=>reply.error(0,c.call,error),
                    Err(None)=>{self.closing=Some(c.call);return Some(reply.envelopes)},
                }
            },
            api::Command::Mux(api::command::Mux::Kill(p)) if self.pane==Some(p.node) && self.closing.is_none()=>{self.closing=Some(c.call);},
            api::Command::Pty(api::command::Pty::Open(p)) if self.pane==Some(p.pane) && p.object==crate::view::FIRST && self.closing.is_none()=>{
                self.pty.call(c.call,c.command,&c.params,now,&mut reply);
            },
            api::Command::Pty(api::command::Pty::Close(p)) if p.object==crate::view::FIRST=>{
                self.pty.call(c.call,c.command,&c.params,now,&mut reply);
            },
            _ if c.part==commands::MuxCreate::PART || c.part==commands::PtyOpen::PART=>reply.error(0,c.call,"permission_denied: the request does not own the authentication terminal"),
            _=>return None,
        }
        Some(reply.envelopes)
    }
    /// The authentication terminal (`p`'s command in a detached Native pane of this helper, in the account's home), told
    /// to the app (ssh.authentication of `open`): its pane, or why not (none: made, but its lease failed: it closes).
    fn create(&mut self,mut p:api::MuxCreateParams,open:u64,out:&mut Out)->Result<api::MuxCreated,Option<String>> {
        p.parent=self.helper.native().borrow().backend;
        if p.directory.is_none(){use std::os::unix::ffi::OsStrExt;p.directory=Some(self.helper.home().as_os_str().as_bytes().to_vec());}
        let created=self.helper.native().borrow_mut().create(&p,self.client.source,&self.helper.integration()).map_err(Some)?;
        let owner=self.helper.native();let native=owner.borrow();
        let descriptor=native.panes.get(&created.pane).and_then(|pane|pane.master.as_ref()).expect("new native auth owns its PTY");
        let lease=crate::io::Resource::create(self.helper.tape(),format!("ssh/auth.{open}/pty"),crate::value::signed(descriptor.id().into()).encoded(),||{
            use std::os::fd::BorrowedFd;
            // The accepted Native auth pane owns this descriptor throughout this borrow.
            unsafe{BorrowedFd::borrow_raw(descriptor.host()?)}.try_clone_to_owned()
        });
        self.pane=Some(created.pane);
        match lease{Ok(lease)=>self.lease=Some(lease),Err(error)=>{self.failure=Some(error.to_string());return Err(None)}}
        out.notify(0,&Notify::Ssh(notify::Ssh::Authentication(api::SshAuthentication{open,terminal:Some(created.pane)})));
        Ok(created)
    }
    /// One step of its terminal; its end, when this step saw it, is kept (`ended`).
    fn pass(&mut self,now:u64,reply:&mut Out)->io::Result<()> {
        self.pty.step(now,&[],reply)?;
        if self.ended.is_none(){self.ended=replace::ended(reply);}
        Ok(())
    }
    fn step(&mut self,open:u64,now:u64,out:&mut Out)->io::Result<Vec<Envelope>> {
        let mut reply=Out::default();
        self.pass(now,&mut reply)?;
        if let Some(call)=self.closing && self.pane.map(|pane|self.helper.native().borrow_mut().retire(pane,None)).transpose()?.unwrap_or(true) {
            self.pty.end(now);self.pane=None;self.closing=None;
            if let Some(mut lease)=self.lease.take(){lease.close(||{})?;}
            reply.result(0,call,self.failure.take().map_or_else(||Outcome::Ok(Vec::new()),Outcome::Error));
            out.notify(0,&Notify::Ssh(notify::Ssh::Authentication(api::SshAuthentication{open,terminal:None})));
        }
        Ok(reply.envelopes)
    }
}

/// What an ssh.open's opening tries (`Ssh::start`): the helper, with one more start should it not greet; its last start,
/// by the first's setup deadline (bootstrap.rs `start`); or plain SSH (`why` no helper greeted), as upstream's fallback did.
enum Try { First, Last(std::time::Instant), Plain(String) }

/// Why a host's link stopped: it ended (its helper, its ssh), nothing said first.
const ENDED: &str = "the host ended";
/// After a greeting that did not read, how long ssh may take to end before its helper counts as running but not
/// answering (plain SSH), ms: upstream 0.1.10 SSHHostSessionDriver `exitWait`.
const EXIT_WAIT: u64 = 2_000;
/// A direct opening whose greeting did not read while its ssh still ran: its early end (ssh.open's call, its params and
/// whether it starts once more, why) waits for ssh's own end until `until` (`EXIT_WAIT`).
struct Exiting { call: u64, again: (SshOpenParams, bool), why: String, until: u64 }

/// An opening's failure as ssh.open says it: one only the user can fix (credentials refused, an untrusted host key, a
/// bad key, a question cancelled) as "refused: why" (the app's error code, Helper.swift's call: it does not retry those,
/// as upstream's HostConnectionPolicy.refused); any other (the network, a lost connection) as it is.
fn refusal(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::Interrupted | io::ErrorKind::InvalidInput => format!("refused: {error}"),
        _ => error.to_string(),
    }
}

/// An opening on its thread: the ssh.open call, its stop's other end (dropped: the opening stops), whether UDP is
/// asked.
struct Opening {
    client: Option<String>,
    call: u64,
    /// The host as the app named it (an ordinary host's session is named so).
    destination: String,
    stop: Option<UnixStream>,
    pipe: Option<bool>,
    ask: Ask,
    questions: BTreeMap<u64, u64>,
    again: Option<(SshOpenParams, bool)>,
    /// Why it is plain SSH though the app granted a helper (`Try::Plain`).
    reason: Option<String>,
}

impl Opening {
    fn close(mut self, tape:&crate::tape::Tape, route:u64, out: &mut Out) -> io::Result<()> {
        self.ask.close();
        for call in self.questions.into_keys() { out.envelope(&Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call })); }
        tape.call(&format!("ssh/open.{route}"),"stop",Vec::new(),||{self.stop.take();Ok(Vec::new())})?;
        Ok(())
    }
}

/// A physical worker remains owned until its thread has actually finished; EOF wakes the reactor to reap it.
pub(crate) struct Task { pub(crate) thread:Option<std::thread::JoinHandle<io::Result<()>>>, pub(crate) ended:UnixStream }
impl Task {
    pub(crate) fn start(name:&str, action:impl FnOnce()->io::Result<()>+Send+'static)->io::Result<Self> {
        let (ended,signal)=UnixStream::pair()?;
        let thread=std::thread::Builder::new().name(name.into()).spawn(move || {let _signal=signal;action()})?;
        Ok(Self {thread:Some(thread),ended})
    }
}
struct Worker { task:Option<Task>, descriptor:crate::io::Descriptor }
impl Worker {
    fn start(tape:&crate::tape::Tape,section:&str,live:impl FnOnce()->io::Result<Task>)->io::Result<Self> {
        let mut task=None;
        let descriptor=tape.descriptor(&format!("{section}/resource"),"open",Vec::new(),||{
            let physical=live()?;let fd=physical.ended.as_raw_fd();task=Some(physical);Ok(fd)
        })?;
        Ok(Self{task,descriptor})
    }
}

fn reaped(workers:&mut BTreeMap<u64,Worker>,tape:&crate::tape::Tape,section:&str)->io::Result<Vec<(u64,io::Result<()>)>> {
    let mut completed=Vec::new();
    for route in workers.keys().copied().collect::<Vec<_>>() {
        let worker=workers.get_mut(&route).unwrap();
        let completion=tape.ready(&format!("{section}.{route}"),"joined",|| {
            let task=worker.task.as_mut()?;
            if !task.thread.as_ref().is_some_and(|thread|thread.is_finished()) {return None}
            Some((Vec::new(),task.thread.take().unwrap().join().map_err(|_|io::Error::other("SSH worker panicked")).and_then(|result|result).map(|_|Vec::new())))
        })?;
        if let Some((_,result))=completion {
            tape.call(&format!("{section}.{route}/resource"),"close",crate::value::signed(worker.descriptor.id().into()).encoded(),||{worker.task.take();Ok(Vec::new())})?;
            workers.remove(&route);completed.push((route,result.map(drop)));
        }
    }
    Ok(completed)
}

pub struct Ssh {
    #[cfg(feature="local")] local:Option<(super::helper::Helper,std::rc::Rc<super::mux::Client>)>,
    provider: Provider,
    /// The ssh invocation this helper's own wrapped command runs (replace.rs's `/bin/sh -c`), by the app's call it opens
    /// for: its first start's, kept for the start that tries it again (`Try::Last`). Never from what the app sent.
    wrapped: BTreeMap<u64, Vec<String>>,
    closing: bool,
    released: bool,
    workers: BTreeMap<u64,Worker>,
    ordinary: BTreeMap<u64,Worker>,
    retired: BTreeMap<u64,super::work::Worker<io::Result<()>>>,
    releases: BTreeMap<u64,Vec<u64>>,
    #[cfg(feature="local")]
    exits: BTreeMap<u64,crate::process::observed::Exit>,
    /// A closed route's launcher still running once its close was delivered and its link closed: since when (ms), and
    /// whether it was ended for it (`GRACE`).
    #[cfg(feature="local")]
    graces: BTreeMap<u64,(u64,bool)>,
    errors: BTreeMap<u64,String>,
    panes: crate::ssh::Panes,
    /// The next route to number (never reused on this link).
    next: u64,
    /// Openings say they are done on `done`, and wake the link's loop through `wake`.
    wake: UnixStream,
    woken: UnixStream,
    done: mpsc::Sender<(u64, io::Result<Host>)>,
    started: mpsc::Receiver<(u64, io::Result<Host>)>,
    opening: BTreeMap<u64, Opening>,
    hosts: BTreeMap<u64, Opened>,
    /// The hosts whose greeting did not read, waiting for their ssh's end (`Exiting`).
    exiting: BTreeMap<u64, Exiting>,
    /// Published routes ended on this link: a close may arrive before the app hears ssh.ended.
    ended: crate::udp::Ranges,
    /// The panes' processes connected to once (or whose socket refused), not again while they are in a pane's
    /// foreground: a launcher let go, or taken over by a newer local, stays so. When the panes are looked at next.
    tried: BTreeSet<u32>,
    scan: u64,
    /// The panes' foreground as `find` last looked (`Shared::revision`), and whether a socket it found refused (it is
    /// tried again at the next sample): launchers are looked for when a pane's foreground changed, not every sample.
    #[cfg(feature = "local")]
    looked: Option<u64>,
    #[cfg(feature = "local")]
    refused: bool,
    /// The run directories' watch (a launcher's socket appears there as it starts: view.rs `Door`), on the helper's.
    #[cfg(feature = "local")]
    watch: Option<(crate::watch::Shared, u64)>,
    /// As `fds` listed them: the hosts' route, the host's descriptors, UDP's while it tries.
    polled: Vec<(u64, usize, usize)>,
    watch_error: Option<io::Error>,
    /// The reactor's (tape.rs): what its openings, hosts and the panes' launchers did (`ssh/...` sections), recorded or
    /// replayed; a replay runs no ssh, no install, connects to nothing.
    tape: crate::tape::Tape,
    inputs:crate::io::Inputs,
}

impl Ssh {
    #[cfg(feature = "capture")]
    pub(super) fn replay(provider: Provider, route: u64, link: Box<dyn Link>) -> io::Result<Self> {
        assert_ne!(route, 0, "a remote host has a nonzero route");
        let mut ssh = Self::new(provider, Default::default())?;
        ssh.next = route.checked_add(1).expect("remote routes fit the surface");
        ssh.hosts.insert(route, Opened { retained:None, client: None, remote: Remote::Replay(link), capabilities: Vec::new(), preflight: None, trying: None, host: None, transport:Some(messages::api::HostTransport::UDP), reason:None,
            asked: 0, by: None, open: None, pane: None, given: true, failed: None, rtt: None , again: None, ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
        Ok(ssh)
    }

    pub fn new(provider: Provider, panes: crate::ssh::Panes) -> io::Result<Ssh> {
        // Internal scheduling only: these sockets are not a represented SSH resource or a captured descriptor.
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        let (done, started) = mpsc::channel();
        let (hosts, opening, tried) = (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
        Ok(Ssh { #[cfg(feature="local")]local:None, provider, wrapped: BTreeMap::new(), closing:false,released:false,workers:Default::default(),ordinary:Default::default(),retired:Default::default(),releases:Default::default(),#[cfg(feature="local")]exits:Default::default(),#[cfg(feature="local")]graces:Default::default(),errors:Default::default(),panes, next: 1, wake, woken, done, started, opening, hosts, exiting: Default::default(), ended: Default::default(), tried, scan: 0, #[cfg(feature="local")] looked: None, #[cfg(feature="local")] refused: false, polled: Vec::new(), watch_error:None, tape: Default::default(),inputs:crate::io::Inputs::new(Default::default()),
            #[cfg(feature = "local")] watch: None })
    }

    /// What it does outside the reactor kept on (or, replaying, taken from) the reactor's `tape`.
    pub fn taped(self, tape: crate::tape::Tape,inputs:crate::io::Inputs) -> Ssh {
        Ssh { tape,inputs, ..self }
    }

    /// Finding the panes' launchers as they start, not only as the mux part samples the panes: the run directories
    /// watched (`find`).
    #[cfg(feature = "local")]
    pub fn watching(mut self, helper: super::helper::Helper, client:std::rc::Rc<super::mux::Client>) -> io::Result<Ssh> {
        let native=helper.native();
        let mut native=native.borrow_mut();
        let context=native.startup.context()?;
        let directory=crate::host::directory_at(context.home.as_deref().unwrap_or(std::path::Path::new(".")),context.pid);
        let runs=directory.parent().expect("a run directory has a parent");
        let runs=std::path::absolute(if runs.is_absolute(){runs.to_path_buf()}else{context.cwd.join(runs)})?;
        let id = native.source();
        let watch = crate::watch::Observer::new(helper.tape(), format!("ssh/{id}/watch"))?;
        let token = watch.borrow_mut().watch(&runs, true)?;
        self.watch = Some((watch, token));
        drop(native);
        self.local=Some((helper,client));
        Ok(self)
    }

    /// The panes' `dispatch-helper ssh`: a foreground process of a pane's tty with a socket in its run directory (view.rs
    /// `Door`), as the mux part sampled the panes, or (`appeared`: the run directories changed) as the system says of a
    /// process whose run directory has one now, is connected to, asked what host it is, and a route of its own.
    #[cfg(feature = "local")]
    fn find(&mut self, now: u64, appeared: bool) {
        if self.closing {return}
        let foreground=self.panes.borrow().foreground.clone();
        let connected: BTreeSet<u32> = self.hosts.values().filter_map(|h| Some(h.pane.as_ref()?.pid)).collect();
        // A pane's foreground can be the launcher's child: its ordinary ssh (before an upgrade, or as the session when no
        // helper starts) runs as a job of its own there, the launcher its parent (cli.rs `ordinary`).
        #[cfg_attr(not(feature = "local"), allow(unused_mut))]
        let mut found: Vec<(u64, u32)> = foreground.iter().flat_map(|(tty, pids)| pids.iter()
            .flat_map(move |process| [(*tty, process.process.pid), (*tty, process.parent)])).collect();
        // Once each: many panes share a parent (a herdr or tmux server), whose socket is looked for once.
        let mut once = BTreeSet::new();
        found.retain(|(_, pid)| once.insert(*pid));
        self.tried.retain(|pid| connected.contains(pid) || found.iter().any(|(_, p)| p == pid));
        // The run directories' launchers that appeared, and which candidates have a socket: what the system says, kept.
        let tried = self.tried.clone();
        let live = || {
            #[cfg(feature = "local")]
            if appeared && let Ok(runs) = std::fs::read_dir(runs()) {
                let pids = runs.filter_map(|run| run.ok()?.file_name().to_str()?.parse::<u32>().ok())
                    .filter(|pid| !tried.contains(pid) && crate::host::directory(*pid).join("ssh.sock").exists());
                found.extend(pids.filter_map(|pid| crate::ssh::process(pid)).filter(|p| p.group == p.foreground && foreground.contains_key(&p.tty)).map(|p| (p.tty, p.process.pid)));
            }
            Ok(Sockets(found.into_iter().map(|(tty, pid)| (tty, pid, crate::host::directory(pid).join("ssh.sock").exists(), {
                #[cfg(feature = "local")] { crate::ssh::process(pid).as_ref().map(process) }
                #[cfg(not(feature = "local"))] { None }
            })).collect()))
        };
        let Ok(Sockets(found)) = self.tape.value("ssh/find", "sockets", Vec::new(), live) else { return };
        #[cfg_attr(not(feature = "local"), allow(unused_mut, unused_variables))]
        let mut refused = false;
        for (tty, pid, socket, launcher) in found {
            if self.tried.contains(&pid) || !socket { continue; }
            let Some(next) = self.next.checked_add(1) else { break };
            let route = self.next;
            // Its socket file is there before it listens (bind, then listen): a refused try is tried again.
            let Ok(mut remote) = self.attach(pid,None) else { refused = true; continue };
            if remote.ask(now).is_err() { refused = true; continue; }
            self.tried.insert(pid);
            let pane = Pane { pid, launcher, shell: None, tty, scope: SshDestination::default(), consent: None, destination: String::new(), said: false, questions: BTreeMap::new(), terminal: None, master: None, hidden: None, handover: None };
            self.hosts.insert(route, Opened { retained:None, client: None, remote, capabilities: Vec::new(), preflight: None, trying: None, host: None, transport: None, reason: None,
                asked: now, by: None, open: None, pane: Some(pane), given: false, failed: None, rtt: None , again: None, ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
            self.next = next;
        }
        #[cfg(feature = "local")]
        { self.refused = refused; }
    }

    /// A pane's launcher `pid`'s socket connected to (a replay's: the recording's connection), kept on the tape as
    /// `ssh/pane.<pid>`.
    fn attach(&self, pid: u32, owner:Option<&api::SshProcess>) -> io::Result<Remote> {
        let section = format!("ssh/pane.{pid}");
        let args=owner.map(|owner|owner.encoded()).unwrap_or_default();
        let connect = || {
            let (_directory,address)=surface::socket(&crate::host::directory(pid).join("ssh.sock"))?;
            let stream=UnixStream::connect(address)?;
            #[cfg(feature="local")]
            if let Some(owner)=owner && crate::process::peer(stream.as_raw_fd())?!=*owner {return Err(io::ErrorKind::PermissionDenied.into())}
            Ok::<_,io::Error>(stream)
        };
        #[cfg(feature = "capture")]
        if self.tape.replaying() {
            self.tape.value(&section, "connect", args, || -> io::Result<()> { unreachable!("a replay connects to nothing") })?;
            return Ok(Remote::Attached(surface::Pipe::replayed(&self.tape, &section, false,&self.inputs)?));
        }
        let mut stream = None;
        self.tape.value(&section, "connect", args, || { stream = Some(connect()?); Ok(()) })?;
        let mut remote = Remote::Attached(surface::pipe(stream.expect("a live connect has its stream"))?);
        remote.record(&self.tape, &section,&self.inputs)?;
        Ok(remote)
    }

    fn resume(&mut self,route:u64,call:u64,params:SshOpenParams,now:u64,out:&mut Out) {
        #[cfg(feature="local")]
        {
            let host = self.hosts.get_mut(&route).expect("a retained route");
            let retained = host.retained.as_mut().expect("a retained launcher");
            if retained.carrier == Some(HostTransport::UDP) { return self.replace(route,call,params,now,out) }
            if retained.selected.is_some() { out.error(0,call,"the retained SSH login is reconnecting"); return }
            // Disconnect answered the app before the launcher retired its old master. Reopen uses the same
            // control number: sending it now could have its refusal mistaken for the outstanding detach reply.
            if retained.owed != 0 {
                retained.selected = Some((params, false));
                host.open = Some(call);
                return;
            }
        }
        let next=self.next;
        let Some(after)=next.checked_add(1)else{out.error(0,call,"SSH routes exhausted");return};
        let mut host=self.hosts.remove(&route).unwrap();
        if !host.pane.as_ref().is_some_and(|pane|pane.verified(&self.panes.borrow())) {
            self.hosts.insert(route,host);out.error(0,call,"the retained SSH owner changed");return
        }
        if let Err(error)=host.remote.send(now,vec![Envelope::Call(api::EnvelopeCall{route:0,call:RETAIN,part:commands::SshOpen::PART,command:commands::SshOpen::ID,params:params.encoded()})]){
            self.hosts.insert(route,host);out.error(0,call,error.to_string());return
        }
        if let Err(error)=host.remote.ask(now){host.failed=Some(error.to_string());}
        self.ended.insert(route,route+1);
        host.open=Some(call);host.asked=now;host.given=false;
        host.retained.as_mut().unwrap().detached=false;
        #[cfg(feature="local")] {let Some((helper,client))=&self.local else{self.hosts.insert(route,host);out.error(0,call,"local authentication is unavailable");return};host.retained.as_mut().unwrap().auth=Some(Auth{helper:helper.clone(),client:client.clone(),pty:super::pty::Pty::new(helper.clone(),client.clone()),pane:None,closing:None,lease:None,failure:None,ended:None});}
        host.pane.as_mut().unwrap().said=false;
        for origin in self.panes.borrow_mut().origins.values_mut().filter(|origin|origin.route==Some(route)){origin.route=Some(next);}
        self.next=after;self.hosts.insert(next,host);
    }

    /// An opening's thread: ssh, the install, the helper's start, until its stop (a replay's: none; what it did is the
    /// tape's `ssh/open.<route>`), as `attempt` says.
    fn start(&mut self, call: u64, params: SshOpenParams, attempt: Try) -> io::Result<()> { self.checked(call, params, attempt, None, None, None) }

    /// `start`, `check` first: the command a wrapper's opening stands for, checked against its consent (permission/ssh.rs
    /// recheck; the opening's own rides a private master).
    fn checked(&mut self, call: u64, mut params: SshOpenParams, attempt: Try, check: Option<SshOpenParams>, environment: Option<BTreeMap<String, String>>, directory: Option<std::path::PathBuf>) -> io::Result<()> {
        if self.closing {return Err(io::Error::new(io::ErrorKind::BrokenPipe,"SSH admission is closed"))}
        let route = self.next;
        let next = self.next.checked_add(1).ok_or_else(|| io::Error::other("SSH routes exhausted"))?;
        // The helper's own wrapper (`check`: the command it stands for; or, tried again, its first start's): what its
        // ssh is (permission/ssh.rs `wrapping`). An app's command has none and is held to its scope as it is; its first
        // start forgets any wrapper an earlier call of that number had.
        let retried = matches!(attempt, Try::Last(_));
        let wrapped = match &check {
            Some(check) => match &check.transport { api::SshTransport::Openssh(transport) => Some(transport.command.clone()), _ => None },
            None => self.wrapped.remove(&call).filter(|_| retried),
        };
        if let Some(wrapped) = wrapped.as_ref().filter(|_| !retried) {
            self.wrapped.insert(call, wrapped.clone());
            // A few at a time at most (a Reconnect each): the oldest go.
            while self.wrapped.len() > 64 { self.wrapped.pop_first(); }
        }
        let (again, reason, by) = match attempt {
            Try::First => (Some((params.clone(), true)), None, None),
            Try::Last(by) => (Some((params.clone(), false)), None, Some(by)),
            Try::Plain(why) => {
                params.permission = Some(messages::api::PermissionDecision { capabilities: Some(Vec::new()) });
                (None, Some(why), None)
            }
        };
        // Our UDP protocol unless the app asks for ssh's channel only (`pipe: true`): every part splits its values.
        let pipe = params.pipe;
        let client = params.client.clone();
        let (done, provider) = (self.done.clone(), self.provider.clone());
        let environment = environment.unwrap_or_default();
        #[cfg(feature = "local")]
        let provider = provider.with_session(environment.clone(), directory.clone(), check.as_ref().and_then(|params| match &params.transport {
            api::SshTransport::Openssh(transport) => Some(transport.command.clone()), _ => None,
        }));
        let mut stop=None;
        let ask = Ask::new(call, if self.tape.replaying(){None}else{Some(self.wake.try_clone()?)});
        let questions = ask.clone();
        let destination = params.destination.clone();
        let args = params.encoded();
        #[cfg(feature = "capture")]
        let args = captures::public_value("ssh_open_params", &args)?;
        self.tape.value(&format!("ssh/open.{route}"), "start", args, || Ok(()))?;
        let worker=Worker::start(&self.tape,&format!("ssh/open-workers.{route}"),|| {
            let (owner,ends)=UnixStream::pair()?;stop=Some(owner);
            let mut wake=self.wake.try_clone()?;
            Task::start("ssh.open",move || {
                let stop = Stop(vec![ends.into()]);
                let started = check.map_or(Ok(()), |check| super::permission::ssh::recheck_in(&check, &stop, &provider, &environment, directory.as_deref()))
                    .and_then(|()| {
                        let start = || super::permission::ssh::start(&params, questions, provider, &[(HEARTBEAT, "1")], &stop, by, None);
                        match wrapped { Some(invocation) => super::permission::ssh::wrapping(invocation, start), None => start() }
                    });
                if done.send((route, started)).is_ok() {
                    let _ = wake.write(&[1]);
                }
                Ok(())
            })
        })?;
        self.workers.insert(route,worker);
        self.next = next;
        self.opening.insert(route, Opening { client, call, destination, stop, pipe, ask, questions: BTreeMap::new(), again, reason });
        Ok(())
    }

    /// A host gone (`why`; none: the app closed it, or it never had its route): its calls in flight end lost, a pane's
    /// questions are withdrawn, and with a `why`, ssh.ended says so.
    fn gone(&mut self, route: u64, why: Option<String>, now: u64, out: &mut Out) {
        #[cfg(feature="local")]
        if let Some(host)=self.hosts.get_mut(&route)
            && let Some(auth)=host.retained.as_mut().and_then(|r|r.auth.as_mut()) && auth.pane.is_some() {
            auth.closing.get_or_insert(0);
            host.failed=Some(why.unwrap_or_else(||"the SSH route closed".into()));
            return;
        }
        // Losing an observer leaves the launcher alive. Final retirement of an accepted
        // retained owner instead joins authentication first, then closes that same broker.
        if (self.closing||self.releases.contains_key(&route)) && let Some(host)=self.hosts.get_mut(&route).filter(|host|host.retained.is_some()) {
            #[cfg(feature="local")]
            if !self.exits.contains_key(&route) && let Some(owner)=host.pane.as_ref().and_then(|pane|pane.launcher.clone()) {
                match crate::process::observed::Exit::new(self.tape.clone(),format!("ssh/close-owner.{route}"),owner) {
                    Ok(exit)=>{self.exits.insert(route,exit);},
                    Err(error)=>{self.errors.entry(route).or_insert_with(||error.to_string());},
                }
            }
            if let Err(error)=host.remote.send(now,vec![Envelope::Call(api::EnvelopeCall{route:0,call:0,part:commands::SshClose::PART,command:commands::SshClose::ID,params:SshRoute::default().encoded()})]) {
                self.errors.entry(route).or_insert_with(||error.to_string());
            }
        }
        for origin in self.panes.borrow_mut().origins.values_mut().filter(|origin|origin.route==Some(route)) { origin.route=None; }
        let Some(mut host) = self.hosts.remove(&route) else { return };
        if !self.closing && host.retained.as_ref().is_some_and(|r| r.detached && r.selected.is_some()) && let Some(call) = host.open.take() {
            out.error(0, call, "cancelled");
        }
        if host.given { self.ended.insert(route, route + 1); }
        let ended = why.map(|why| {
            let (said, refused) = (host.remote.said(), host.remote.refused());
            let why = if said.is_empty() { why } else { format!("{why}: {said}") };
            Notify::Ssh(notify::Ssh::Ended(SshEnded { route, why, refused }))
        });
        out.end(route, ended.as_ref());
        for call in host.pane.iter().flat_map(|p| p.questions.keys()) { out.envelope(&Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call: *call })); }
        let released=(|| -> io::Result<Option<crate::relay::Release>> {
            let failure=host.trying.take().and_then(|trying|trying.end(&mut host.remote,now).err());
            match (host.remote.close(now)?,failure) {
                (Some(action),Some(error))=>Ok(Some(Box::new(move || {let _=action();Err(error)}))),
                (action,None)=>Ok(action),
                (None,Some(error))=>Err(error),
            }
        })();
        match released {
            Ok(Some(action)) => {
                let worker=(||{
                    let mut worker=super::work::Worker::new(1,1,self.tape.clone(),format!("ssh/close-workers.{route}"))?;
                    worker.submit(route,action)?;
                    Ok::<_,io::Error>(worker)
                })();
                match worker {
                    Ok(worker)=>{self.retired.insert(route,worker);},
                    Err(error)=>{self.errors.entry(route).or_insert_with(||error.to_string());},
                }
            }
            Ok(None)=>{},
            Err(error)=>{self.errors.entry(route).or_insert_with(||error.to_string());},
        }
    }
    fn permitted(&self) -> bool {
        #[cfg(feature = "local")]
        if let Some((helper, _)) = &self.local {
            return super::permission::permits(&helper.policy(), api::permission_capability_names::SHELL_LIFECYCLE);
        }
        true
    }
}

/// Where the helpers' run directories are (host.rs `directory`): beside this one's.
#[cfg(feature = "local")]
fn runs() -> std::path::PathBuf {
    crate::host::run().parent().expect("a run directory has a parent").to_path_buf()
}

impl Opened {
    fn descriptors(&self) -> [Vec<(crate::io::Descriptor,bool,bool)>; 2] {
        [self.remote.descriptors(), self.trying.as_ref().map(Trying::descriptors).unwrap_or_default()]
    }

    /// The route given: the app's ssh.open has its result; a pane's, the app hears of it (ssh.opened).
    fn answer(&mut self, route: u64, outcome: Outcome, out: &mut Out) {
        if matches!(outcome, Outcome::Ok(_)) { self.notice(route, out); }
        if let Some(call) = self.open { out.result(0, call, outcome); }
    }

    fn notice(&mut self, route: u64, out: &mut Out) {
        if let Some(pane) = &mut self.pane {
            pane.said = true;
            out.notify(0, &Notify::Ssh(notify::Ssh::Opened(SshOpened { route, destination: pane.destination.clone(), pid: pane.pid, host: self.host.clone(),
                transport: self.transport.expect("an opened host has a decided carrier"), reason: self.reason.clone(), scope: pane.consent.clone(), terminal: pane.terminal,
                master: pane.master.clone(), hidden: pane.hidden, launcher: pane.launcher.clone(), shell: pane.shell.clone() })));
        }
    }

    /// A pane's launcher said its state (`own`: about its route 0): connecting (the app hears of the route, with its
    /// scope as far as known), opened (its carrier: `decision`), ended (why the route ends).
    fn said(&mut self, route: u64, own: notify::Ssh, out: &mut Out) -> Result<(), String> {
        // Its link's round trip: the launcher owns the link to the host.
        if let notify::Ssh::Rtt(SshRtt { rtt, .. }) = own { self.timed(route, rtt, out); return Ok(()) }
        let pane = self.pane.as_mut().expect("only a pane's launcher says its own route's state");
        match own {
            notify::Ssh::Connecting(SshConnecting { scope, .. }) => {
                pane.scope = scope.clone();
                pane.said = true;
                out.notify(0, &Notify::Ssh(notify::Ssh::Connecting(SshConnecting { route, scope, pid: pane.pid })));
                Ok(())
            }
            notify::Ssh::Opened(SshOpened { destination, transport, reason, scope, terminal, master, hidden, shell, .. }) => {
                let made = (pane.terminal, pane.hidden, &pane.shell) != (terminal, hidden, &shell);
                #[cfg(feature = "local")]
                if pane.terminal.is_some() && terminal.is_none() && let Some(retained) = &mut self.retained { retained.master = None; }
                pane.shell = shell;
                (pane.destination, pane.consent, pane.terminal, pane.master, pane.hidden) = (destination, scope, terminal, master, hidden);
                self.decision(route, (transport, reason), made, out).map_err(|error| error.to_string())
            }
            notify::Ssh::Ended(SshEnded { why, .. }) => Err(why),
            other => unreachable!("not a launcher's own state: {other:?}"),
        }
    }

    /// The route's round trip: the app hears it when it changes once the route is given (state: the newest replaces
    /// the one before).
    fn timed(&mut self, route: u64, rtt: Option<u32>, out: &mut Out) {
        let changed = rtt != self.rtt;
        self.rtt = rtt;
        if self.given && changed { out.notify(0, &Notify::Ssh(notify::Ssh::Rtt(SshRtt { route, rtt }))); }
    }

    /// The carrier decided (`moved`: the launcher's other state changed too): the app hears it again once the route is given.
    fn decision(&mut self, route: u64, (transport, reason): (HostTransport, Option<String>), moved: bool, out: &mut Out) -> io::Result<()> {
        if transport == HostTransport::SSH { crate::relay::Mode::get()?.fallback(reason.as_deref().unwrap_or("the launcher selected SSH"))?; }
        let changed = moved || (self.transport, &self.reason) != (Some(transport), &reason);
        self.transport = Some(transport);
        self.reason = reason;
        if self.given && changed { self.notice(route, out); }
        Ok(())
    }

    /// One pass at `now`: what came from the host, on `route` in `out`; UDP settled (the route given). Why it ended,
    /// once it did.
    fn step(&mut self, route: u64, now: u64, [ready, udp]: [&[(bool, bool)]; 2], tape: &crate::tape::Tape,inputs:&crate::io::Inputs, out: &mut Out) -> Option<String> {
        let table = out.numbers.entry(route).or_default();
        table.source(0);
        table.at(now);
        if let Some(why) = self.failed.take() {
            #[cfg(feature="local")]
            if let Some(auth)=self.retained.as_mut().and_then(|r|r.auth.as_mut()) && let Some(pane)=auth.pane {
                let retired=auth.helper.native().borrow_mut().retire(pane,None);
                match retired {
                    Ok(true)=>{auth.pty.end(now);auth.pane=None;if let Some(mut lease)=auth.lease.take(){if let Err(error)=lease.close(||{}){return Some(error.to_string())}}},
                    Ok(false)=>{self.failed=Some(why);return None},
                    Err(error)=>{self.failed=Some(error.to_string());return None},
                }
                if let Some(open)=self.open{out.notify(0,&Notify::Ssh(notify::Ssh::Authentication(api::SshAuthentication{open,terminal:None})));}
            }
            return Some(why);
        }
        #[cfg(feature="local")]
        if let Some(auth)=self.retained.as_mut().and_then(|r|r.auth.as_mut())
            && !super::permission::permits(&auth.helper.policy(),api::permission_capability_names::SHELL_LIFECYCLE) {
            self.failed=Some("permission_denied: SSH authentication grant was revoked".into());return None;
        }
        if let Some(handover) = self.pane.as_mut().and_then(|p| p.handover.as_mut()) { handover.due = false; }
        match self.remote.heard(now, ready) {
            Err(error) => return Some(error.to_string()),
            Ok(None) => return Some(ENDED.into()),
            Ok(Some(got)) => {
                // Who spoke is the link's word (relay.rs `Said`), not what an envelope says: only a pane's launcher's
                // own word is its state, its questions and its calls; a host's is results and notifications.
                for said in got {
                    let heard = match said {
                        crate::relay::Said::Launcher(envelope) => self.launcher(route, envelope, now, out),
                        crate::relay::Said::Host(envelope) => { out.numbers.entry(route).or_default().heard(now); self.hosted(route, envelope, now, tape, inputs, out) }
                    };
                    if let Err(why) = heard { return Some(why) }
                }
                // A host that talks on and leaves one of this helper's own calls unanswered (a recovery a correct one
                // answers at once) holds its route's budget: the route ends.
                if out.numbers.get(&route).is_some_and(|table| table.overdue(surface::OWN_CALL)) { return Some("the host did not answer this helper's call in time".into()) }
            }
        }
        #[cfg(feature="local")]
        if let Some(open)=self.open && let Some(auth)=self.retained.as_mut().and_then(|r|r.auth.as_mut()) {
            match auth.step(open,now,out).and_then(|reply|self.remote.send(now,reply)) {
                Ok(())=>{},Err(error)=>return Some(error.to_string()),
            }
        }
        // What it called through its login before is answered, or its wait is past its bound: it takes the route over.
        if let Some(handed) = self.handed() && let Some(Handover { before, .. }) = self.pane.as_ref().and_then(|p| p.handover.as_ref())
            && (now >= handed || before.iter().all(|call| out.numbers.get(&route).is_none_or(|t| t.owner(*call).is_none())))
            && let Err(why) = if self.handing(now) { Ok(()) } else { self.adopt(route, now, tape, inputs) } { return Some(why); }
        if let Some(mut trying) = self.trying.take() {
            trying.step(now, udp);
            let settled = trying.settle(&mut self.remote, now);
            match settled {
                Err(error) => return Some(error.to_string()),
                Ok(ControlFlow::Continue(trying)) => self.trying = Some(trying),
                // Taken over from its login: the route goes on on this stream (the server keeps its objects), or ends.
                // It is this side's own route then (no launcher to tell, watch or relay for; its pane names no host).
                Ok(ControlFlow::Break((udp, reason))) if matches!(self.remote, Remote::Attached(_)) => {
                    let Some(stream) = udp else { return Some(reason.unwrap_or_else(|| "udp.open did not reply".into())) };
                    let held = self.pane.take().and_then(|p| p.handover).map(|h| h.held).unwrap_or_default();
                    let mut stream = stream;
                    stream.carried(&out.numbers.get(&route).map(|table| table.carried()).unwrap_or_default());
                    if let Err(error) = self.remote.udp(stream).and_then(|()| self.remote.send(now, held)) { return Some(error.to_string()); }
                }
                Ok(ControlFlow::Break((udp, reason))) => {
                    if let Some(mut stream) = udp {
                        stream.carried(&out.numbers.get(&route).map(|table| table.carried()).unwrap_or_default());
                        if let Err(error) = self.remote.udp(stream).and_then(|()| self.remote.ask(now)) { return Some(error.to_string()); }
                        self.preflight = Some((super::permission::ssh::Preflight::new(self.capabilities.clone()), 0, None, Err("the host is on UDP already".into())));
                    }
                    if let Err(error) = self.decision(route, (self.remote.transport().expect("a direct host owns its carrier"), reason), false, out) { return Some(error.to_string()); }
                }
            }
        }
        match &self.host {
            Some(host) if self.ready() => {
                let state = SshRoute { route, host: (!self.ordinary).then(|| host.clone()), transport: self.transport.unwrap(), reason: self.reason.clone() };
                self.answer(route, Outcome::Ok(state.encoded()), out);
                // What the route's round trip was before it was given, the app hears now.
                let rtt = self.rtt.take();
                self.given = true;
                self.timed(route, rtt, out);
            }
            _ if !self.given && self.pane.is_none() && let Some(by) = self.by.filter(|by| now >= *by) => return Some(crate::bootstrap::late(self.asked, by).into()),
            _ => {}
        }
        // A link of its own (not a pane's launcher's socket): its round trip as it estimates it.
        if self.pane.is_none() { self.timed(route, self.remote.report().and_then(|r| r.rtt), out); }
        None
    }

    /// What a pane's launcher itself said on its door's link (route 0 there: view/door.rs `say`, `ask`, its answers): its
    /// calls for its authentication terminal while it authenticates again, its answers to this side's calls of it, its
    /// state, its questions to the app. Why the route ends, when it does.
    fn launcher(&mut self, route: u64, envelope: Envelope, now: u64, out: &mut Out) -> Result<(), String> {
        #[cfg(feature="local")]
        if let Envelope::Call(c)=&envelope && let Some(open)=self.open
            && let Some(auth)=self.retained.as_mut().and_then(|r|r.auth.as_mut())
            && let Some(reply)=auth.call(c,open,now,out) {
            return self.remote.send(now,reply).map_err(|error|error.to_string());
        }
        if self.preflight.is_some() { return Ok(()) }
        match envelope {
            // What its launcher answers while its Reconnect is this side's (it takes the route over by its carrier).
            #[cfg(feature="local")]
            Envelope::Result(result) if result.call==RETAIN && self.retained.as_ref().is_some_and(|r|r.owed==0&&r.replacing.is_some()) => {},
            // The detaches its launcher answers now: this side let go of the route when they were asked.
            Envelope::Result(result) if result.call==RETAIN && self.retained.as_ref().is_some_and(|r|r.owed>0) => {
                let retained = self.retained.as_mut().unwrap();
                retained.owed -= 1;
                if !matches!(result.outcome, Outcome::Ok(_)) && retained.detached && retained.selected.take().is_some()
                    && let Some(call) = self.open.take() { out.result(0, call, result.outcome); }
            },
            // A joining local's: it takes the launcher's retained carrier once it let go.
            Envelope::Result(result) if result.call==RETAIN && self.retained.as_ref().is_some_and(|r|r.joining) => {
                if self.retained.as_ref().is_some_and(|r|r.selected.is_some()) && !matches!(result.outcome,Outcome::Ok(_)) {return Err(match result.outcome{Outcome::Error(why)=>why,_=>"the retained SSH carrier could not detach".into()})}
                if matches!(result.outcome,Outcome::Ok(_)) {self.release(route,out);}
            },
            Envelope::Result(result) if result.call==RETAIN && self.retained.is_some() && matches!(result.outcome,Outcome::Error(_)) => {
                let retained=self.retained.as_mut().unwrap();
                #[cfg(feature="local")] if retained.auth.as_ref().is_some_and(|auth|auth.pane.is_some()) {return Err("the retained SSH attempt ended before its auth pane joined".into())}
                retained.detached=true;
                #[cfg(feature="local")] {retained.auth=None;}
                self.host=None;self.transport=None;self.reason=None;self.rtt=None;self.given=false;
                if let Some(call)=self.open.take(){out.result(0,call,result.outcome);}
                else {out.notify(0,&Notify::Ssh(notify::Ssh::Ended(SshEnded{route,why:match result.outcome{Outcome::Error(why)=>why,_=>unreachable!()},..Default::default()})));}
            },
            // Its own host's state (about its route 0).
            Envelope::Notify(n) if n.part == commands::SshOpen::PART && let Some(Notify::Ssh(own)) = Notify::read(n.part, n.notify, &n.data)
                && matches!(&own, notify::Ssh::Connecting(SshConnecting { route: 0, .. }) | notify::Ssh::Opened(SshOpened { route: 0, .. }) | notify::Ssh::Ended(SshEnded { route: 0, .. }) | notify::Ssh::Rtt(SshRtt { route: 0, .. })) => {
                // Its login's terminal ended over UDP: the session outlives the login (spec udp.open), this
                // side takes the route over by the same discovery, through the login while it is there.
                let gone = matches!(&own, notify::Ssh::Opened(SshOpened { terminal: None, transport: HostTransport::UDP, .. })) && self.pane.as_ref().is_some_and(|p| p.terminal.is_some());
                self.said(route, own, out)?;
                if gone && let Some(pane) = &mut self.pane { pane.handover = Some(Handover { since: now, before: out.numbers.get(&route).map(crate::relay::Table::pending).unwrap_or_default(), held: Vec::new(), due: true }); }
            }
            // Its answer to a call it took itself (a login terminal is its own, a call while its host is away).
            Envelope::Result(result) => return self.result(route, result, now, out),
            #[cfg(feature="local")]
            Envelope::Call(c) if let Some(replies) = self.taking(&c) => self.remote.send(now, replies).map_err(|error| error.to_string())?,
            // Its questions are this helper's to the app, answered back with its own number.
            Envelope::Call(c) if let Some(pane) = &mut self.pane => {
                let call = out.call(0, c.part, c.command, c.params);
                out.pending.insert(call, commands::SshOpen::PART);
                pane.questions.insert(call, (c.call, (c.part, c.command) == (commands::PermissionAsk::PART, commands::PermissionAsk::ID)));
            }
            Envelope::Cancel(c) if let Some(pane) = &mut self.pane => {
                if let Some(call) = pane.questions.iter().find_map(|(call, (theirs, _))| (*theirs == c.call).then_some(*call)) {
                    pane.questions.remove(&call);
                    out.envelope(&Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call }));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// What a host said, on its own link or relayed by its pane's launcher: its helper's results and notifications, on
    /// `route`. Never its launcher's word: nothing here reads a state, a scope, a question or a call from it (a host's
    /// helper calls nothing of this side's). Why the route ends, when it does.
    fn hosted(&mut self, route: u64, envelope: Envelope, now: u64, tape: &crate::tape::Tape, inputs: &crate::io::Inputs, out: &mut Out) -> Result<(), String> {
        if let Envelope::Result(result) = &envelope
            && matches!(result.call, HOST | super::permission::ssh::GRANT)
            && let Some((preflight, took, pipe, peer)) = &mut self.preflight {
            if let Some(host) = preflight.heard(result.clone(), &mut self.remote, now).map_err(|error| error.to_string())? {
                self.host = Some(host);
                if self.remote.transport() != Some(HostTransport::UDP) { match Trying::new(&mut self.remote, now, took.saturating_add(now.saturating_sub(self.asked)), *pipe, peer.clone(), self.client.clone()).map_err(|error| error.to_string())? {
                    Ok(trying) => self.trying = Some(trying.taped(tape, &format!("ssh/udp.{route}"),inputs)),
                    Err(why) => { self.transport = Some(HostTransport::SSH); self.reason = why; }
                } }
                self.preflight = None;
            }
            return Ok(());
        }
        if self.preflight.is_some() { return Ok(()) }
        match envelope {
            Envelope::Result(result) => self.result(route, result, now, out),
            // A notification is its part's first, once it reads and its values are ones a correct helper sends.
            // A statistic out of range is dropped, never its route's end (what a wrong number costs is a figure on a
            // screen; a route's end costs the host's native shells on the ssh channel): said once a route.
            Envelope::Notify(mut n) => {
                if let Some(why) = hosted_notify(n.part, n.notify, &mut n.data)? {
                    if !self.dropped { self.dropped = true; note!("dispatch-helper: route {route}: {why}; dropped (said once a route)"); }
                    return Ok(())
                }
                out.came(Some(n.part), surface::routed(Envelope::Notify(n), route));
                Ok(())
            }
            // A login typed on the host (ssh in its shell: nested) asks its consent through the host's helper, whose
            // call it is. No question of this side's (the app is asked nothing), and unanswered the login would wait
            // for it (ssh::CONSENT): answered here, ordinary, so it goes on as plain ssh from the host
            // (docs/integrations.md: "Nested interactive SSH stays plain").
            Envelope::Call(c) if (c.part, c.command) == (commands::PermissionAsk::PART, commands::PermissionAsk::ID) => {
                let ordinary = messages::api::PermissionDecision { capabilities: Some(Vec::new()) }.encoded();
                self.remote.send(now, vec![Envelope::Result(EnvelopeResult { route: 0, call: c.call, outcome: Outcome::Ok(ordinary) })]).map_err(|error| error.to_string())
            }
            _ => Ok(()),
        }
    }

    /// A result on the route: the relay's own calls' (the launcher's udp.open this side asked for it, udp.open and
    /// udp.close, ssh.host), else its caller's: a part's own call's result is that part's, any other the app's.
    fn result(&mut self, route: u64, result: EnvelopeResult, now: u64, out: &mut Out) -> Result<(), String> {
        #[cfg(feature="local")]
        if self.took(&result) { return Ok(()) }
        if result.call == OWN { self.trying.iter_mut().for_each(|t| t.answer(&result, now)); return Ok(()) }
        if result.call == HOST {
            // None when it does not answer one.
            let host = if let Outcome::Ok(data) = &result.outcome { commands::SshHost::read_result(data) } else { None };
            self.host = Some(host.filter(super::permission::ssh::identity).ok_or_else(|| "Invalid SSH helper identity".to_string())?);
            return Ok(());
        }
        // A host answers only what it was asked (relay.rs `Table::asked`): a call a part of this helper took itself
        // (a file's read, answered with this machine's copy of it) is pending under the link's numbers too, and a
        // result the host sends under its number is not its answer.
        if !out.numbers.get(&route).is_some_and(|table| table.asked(result.call)) { return Ok(()) }
        // An answer reads as its call's result does, before anything of this helper's or the app reads it.
        if let (Some((part, command)), Outcome::Ok(bytes)) = (out.numbers.get(&route).and_then(|table| table.kind(result.call)), &result.outcome) {
            hosted_result(part, command, bytes)?;
        }
        if let Some(handover) = self.pane.as_mut().and_then(|p| p.handover.as_mut()) { handover.due = true; }
        let table = out.numbers.entry(route).or_default();
        if table.owner(result.call).copied().flatten().is_some() {
            for (_, owner, envelope) in table.receive(Envelope::Result(result)).map_err(|error| error.to_string())? { out.came(owner.flatten(), surface::routed(envelope, route)); }
        } else {
            out.came(None, surface::routed(Envelope::Result(result), route));
        }
        Ok(())
    }

    /// Takes its pane login's UDP route over at `now`: udp.open through the login (which names its own discovery
    /// namespace), to the host where this side's ssh reaches it as the login's scope says.
    /// A takeover its launcher asks through this side (replace.rs): handed there, not here.
    fn handing(&mut self, now: u64) -> bool {
        #[cfg(feature="local")] { self.hand(now) }
        #[cfg(not(feature="local"))] { let _ = now; false }
    }

    fn adopt(&mut self, route: u64, now: u64, tape: &crate::tape::Tape, inputs: &crate::io::Inputs) -> Result<(), String> {
        #[cfg(feature = "local")]
        let peer = self.pane.as_ref().map(|p| &p.scope).ok_or_else(|| "the login names no scope".to_string())
            .and_then(|scope| scoped(tape, &format!("ssh/udp.{route}"), &[&[scope.executable.clone()][..], &scope.options[..]].concat(), &scope.destination));
        #[cfg(not(feature = "local"))]
        let peer = Err("no ssh here tells the host's address".to_string());
        // The route's own UDP namespace when it has one (a Reconnect's route its login took over is on that server, not
        // on the login's first one); none: the login's (its viewer names it, view.rs).
        match Trying::new(&mut self.remote, now, 0, None, peer, self.client.clone()).map_err(|error| error.to_string())? {
            Ok(trying) => { self.trying = Some(trying.taped(tape, &format!("ssh/udp.{route}"), inputs)); Ok(()) }
            Err(why) => Err(why.unwrap_or_else(|| "UDP was not taken over".into())),
        }
    }

    /// When a takeover from its login that has not started starts at the latest: what the login was owed in flight has
    /// come within the link's first-sample RTO from the route's round trip (RFC 6298 2.2: SRTT + 4 * RTT/2 = 3 RTT; the
    /// link's own estimate before it measured one) and its ack delay, as the link's own timeout (udp/conn.rs).
    fn handed(&self) -> Option<u64> {
        let since = self.pane.as_ref()?.handover.as_ref().filter(|_| self.trying.is_none())?.since;
        let rtt = self.rtt.map_or(crate::udp::conn::CONFIG.srtt, u64::from);
        Some(since.saturating_add(rtt.saturating_mul(3)).saturating_add(crate::udp::conn::CONFIG.ack_delay))
    }

    /// Its route ends here (ssh.ended: the carrier detached): its launcher keeps the pane, offline, retained for the next
    /// open; the host and what its pane said of it go.
    fn release(&mut self, route: u64, out: &mut Out) {
        let retained=self.retained.as_mut().expect("only a retained launcher lets go");
        retained.detached=true;retained.joining=false;retained.carrier=self.transport;
        #[cfg(feature = "local")]
        { retained.master = None; }
        self.given=false;
        self.host=None;self.transport=None;self.reason=None;self.rtt=None;
        let pane=self.pane.as_mut().expect("only a verified pane retains its launcher");
        pane.shell=None;pane.terminal=None;pane.master=None;
        for call in std::mem::take(&mut pane.questions).into_keys(){out.envelope(&Envelope::Cancel(api::EnvelopeCancel{route:0,call}));}
        out.end(route,Some(&Notify::Ssh(notify::Ssh::Ended(SshEnded{route,why:"the SSH carrier detached".into(), ..Default::default() }))));
    }

    /// Whether its route can be given now: the host known, settled on its carrier, not given yet.
    fn ready(&self) -> bool {
        !self.retained.as_ref().is_some_and(|r|r.detached||r.selected.is_some()) && self.host.is_some() && !self.given && self.preflight.is_none() && self.trying.is_none() && self.transport.is_some()
    }
}

/// A host's notification, before any part of this helper reads it or the app hears it: one of a kind this helper
/// knows reads whole (an unread one would end the app's link to this helper), and what it says is what a correct
/// helper says (each part's `hosted`; the apps rely on it). A kind this helper does not
/// know passes as it is (the app skips it). Err: why its route ends; Ok(Some): why it is dropped, its route going on
/// (a statistic out of range: `stats::hosted`).
pub(crate) fn hosted_notify(part: u16, id: u16, data: &mut Vec<u8>) -> Result<Option<String>, String> {
    if api::SCHEMA.notify((part, id)).is_none() { return Ok(None) }
    let mut notify = Notify::read(part, id, data).ok_or_else(|| format!("the host's notification {part}.{id} does not read"))?;
    if let Notify::Chat(value) = &mut notify && super::chat::filter_forms(value) {
        *data = notify.encoded();
    }
    if let Notify::Stats(n) = &notify { return Ok(super::stats::hosted(n).err().map(|why| format!("the host's statistics: {why}"))) }
    match &notify {
        Notify::Pty(n) => super::pty::hosted(n),
        Notify::Mux(n) => super::mux::hosted(n),
        Notify::Git(n) => super::git::hosted(n),
        Notify::Files(n) => super::files::hosted(n),
        Notify::Chat(n) => super::chat::hosted(n),
        _ => Ok(()),
    }.map(|()| None).map_err(|why| format!("the host's notification {part}.{id}: {why}"))
}

/// A host's answer to `(part, command)`, as `hosted_notify`: it reads as that command's result, and holds what a
/// correct helper's does.
pub(crate) fn hosted_result(part: u16, command: u16, bytes: &[u8]) -> Result<(), String> {
    if api::Command::result_reads(part, command, bytes) == Some(false) { return Err(format!("the host's answer to {part}.{command} does not read")) }
    if (part, command) == (commands::ChatAttachmentPut::PART, commands::ChatAttachmentPut::ID)
        && commands::ChatAttachmentPut::read_result(bytes).is_some_and(|a| a.size > super::chat::SIZE) {
        return Err("the host's attachment is larger than any it stores".into())
    }
    Ok(())
}

impl Part for Ssh {
    #[cfg(feature="local")]
    fn ready(&self,command:u16,_params:&[u8])->bool{command!=commands::SshOpen::ID||!self.local.as_ref().is_some_and(|(helper,_)|helper.native().borrow().startup.searching())}
    fn routes(&self) -> Vec<(u64, bool)> {
        self.hosts.iter().filter(|(_, h)| h.given).map(|(route, h)| (*route, matches!(h.remote, Remote::Udp(_)))).collect()
    }
    fn links(&self) -> Vec<messages::api::LocalLink> {
        self.hosts.iter().filter(|(_, h)| h.given).filter_map(|(route, h)| h.remote.report().map(|report| messages::api::LocalLink { route: *route, ..report })).collect()
    }
    fn id(&self) -> u16 {
        commands::SshOpen::PART
    }
    /// Its open or retained routes, and published ones that ended before the app heard so.
    fn owns_release(&self, command: u16, params: &[u8]) -> bool {
        command == commands::SshClose::ID && SshRoute::decode(params).is_some_and(|SshRoute { route, .. }|
            self.hosts.get(&route).is_some_and(|h| h.given || h.retained.is_some()) || self.ended.iter().any(|(start, end)| start <= route && route < end))
    }

    fn call(&mut self, call: u64, command: u16, params: &[u8], now: u64, out: &mut Out) {
        match command {
            commands::SshKey::ID => {
                let Some(params) = api::SshKeyParams::decode(params) else { out.error(0, call, "ssh.key params do not read"); return };
                // The app's file read or seed is raw input. Keep it before inspection: frame projection masks
                // material, while replay must derive the result from the same input, not from saved metadata.
                #[cfg(all(feature = "capture", not(feature = "local")))]
                let params = if matches!(&params.source, api::SshKeySource::Material(_)) && (self.tape.recording() || self.tape.replaying()) {
                    let input = (|| -> io::Result<api::SshKeyParams> {
                        let bytes = params.encoded();
                        let args = captures::public_value("ssh_key_params", &bytes)?;
                        self.tape.fact("ssh/key/input", "read", args, || Ok(crate::value::bytes(&bytes).encoded()), |bytes| {
                            let value = crate::value::read(bytes)?;
                            let bytes = crate::value::view(&value).bytes().ok_or(io::ErrorKind::InvalidData)?;
                            api::SshKeyParams::decode(bytes).ok_or_else(|| io::ErrorKind::InvalidData.into())
                        })
                    })();
                    match input {
                        Ok(params) => params,
                        Err(error) => { out.error(0, call, error.to_string()); return; }
                    }
                } else { params };
                let info = match (self.provider.inspect)(&params) {
                    Ok(info) => info,
                    Err(error) => { out.error(0, call, error.to_string()); return; }
                };
                let args = params.encoded();
                let bytes = info.encoded();
                #[cfg(feature = "capture")]
                let public = captures::public_value("ssh_key_params", &args)
                    .and_then(|args| captures::public_value("ssh_key_info", &bytes).map(|bytes| (args, bytes)));
                #[cfg(not(feature = "capture"))]
                let public = Ok::<_, io::Error>((args, bytes.clone()));
                let (args, public) = match public {
                    Ok(public) => public,
                    Err(_) => { out.error(0, call, "SSH key metadata could not be recorded"); return; }
                };
                match self.tape.call("ssh/key", "inspect", args, || Ok(public.clone())) {
                    Ok(recorded) if recorded == public => out.result(0, call, Outcome::Ok(bytes)),
                    Ok(_) => out.error(0, call, "SSH key metadata changed during replay"),
                    Err(error) => out.error(0, call, error.to_string()),
                }
            }

            commands::SshOpen::ID => match SshOpenParams::decode(params) {
                Some(params) if params.launcher.is_some() => {
                    let selected=params.launcher.as_ref().unwrap();
                    let mut matching=self.hosts.iter().filter_map(|(route,host)|{
                        let pane=host.pane.as_ref()?;
                        (pane.launcher.as_ref()==Some(selected) && pane.verified(&self.panes.borrow()) && host.retained.as_ref().is_some_and(|r|r.detached)
                            && pane.destination==params.destination && pane.consent==params.scope).then_some(*route)
                    });
                    let route=matching.next();
                    if self.closing || matching.next().is_some(){out.error(0,call,"the retained SSH launcher does not match");return}
                    #[cfg(feature="local")] if self.local.is_none(){out.error(0,call,"local authentication is unavailable");return}
                    if let Some(route)=route {self.resume(route,call,params,now,out);return}
                    #[cfg(feature="local")] {
                        let candidates:Vec<_>=self.panes.borrow().origins.iter().filter_map(|(tty,origin)|{
                            if origin.route.is_some()||origin.owner.as_ref()!=Some(selected){return None}Some((*tty,selected.clone()))
                        }).collect();
                        if let [(tty,owner)]=candidates.as_slice() {
                            let pane=Pane{pid:owner.pid,launcher:Some(owner.clone()),shell:None,tty:*tty,scope:SshDestination::default(),consent:None,destination:String::new(),said:false,questions:BTreeMap::new(),terminal:None,master:None,hidden:None,handover:None};
                            if !pane.verified(&self.panes.borrow()) || self.hosts.values().any(|host|host.pane.as_ref().is_some_and(|pane|pane.launcher.as_ref()==Some(selected))) {out.error(0,call,"the retained SSH owner changed");return}
                            let Some(next)=self.next.checked_add(1)else{out.error(0,call,"SSH routes exhausted");return};
                            // This attaches to the offline launcher; resume greets the new authenticated carrier.
                            match self.attach(owner.pid,Some(owner)) {
                                Ok(remote)=>{
                                    self.hosts.insert(self.next,Opened{retained:Some(Retained{owed:0,detached:false,selected:Some((params,false)),joining:false,carrier:None,auth:None,replacing:None,master:None}),client:None,remote,capabilities:Vec::new(),preflight:None,trying:None,host:None,transport:None,reason:None,asked:now,by:None,open:Some(call),pane:Some(pane),given:false,failed:None,rtt:None,again:None,ordinary:false,dropped:false,#[cfg(feature="local")]replaced:None});
                                    self.next=next;return
                                },
                                Err(error)=>{out.error(0,call,error.to_string());return},
                            }
                        }
                    }
                    out.error(0,call,"the retained SSH launcher does not match");
                },
                Some(params) => {
                    if let Err(error) = self.start(call, params, Try::First) {
                        out.error(0, call, error.to_string());
                    }
                }
                None => out.error(0, call, "ssh.open params do not read"),
            },
            commands::SshDetach::ID => match api::SshDetachParams::decode(params) {
                // A Reconnect here not taken over yet: this side's carrier ends; its launcher stays retained.
                #[cfg(feature="local")]
                Some(api::SshDetachParams{route}) if self.replacement(route) => {
                    self.gone(route, Some("the SSH carrier detached".into()), now, out);
                    out.result(0, call, Outcome::Ok(Vec::new()));
                },
                Some(api::SshDetachParams{route}) if !self.closing && self.hosts.get(&route).is_some_and(|h|h.pane.as_ref().is_some_and(|pane|pane.verified(&self.panes.borrow()))&&(h.given||h.retained.is_some())) => {
                    // The app's disconnect is this side's to do: the route ends here at once, its launcher lets its
                    // carrier go when it runs (a stopped one later), as upstream 2dc162c9's ended only the app's master.
                    let host=self.hosts.get_mut(&route).unwrap();
                    let retained=host.retained.get_or_insert(Retained{owed:0,detached:false,selected:None,joining:false,carrier:None,#[cfg(feature="local")]auth:None,#[cfg(feature="local")]replacing:None,#[cfg(feature="local")]master:None});
                    if !retained.detached {
                        if host.trying.is_some() || host.preflight.is_some(){out.error(0,call,"SSH carrier is still opening");return}
                        if let Err(error)=host.remote.send(now,vec![Envelope::Call(api::EnvelopeCall{route:0,call:RETAIN,part:commands::SshDetach::PART,command:commands::SshDetach::ID,params:api::SshDetachParams{route:0}.encoded()})]){out.error(0,call,error.to_string());return}
                        retained.owed+=1;
                        host.release(route,out);
                    }
                    out.result(0,call,Outcome::Ok(Vec::new()));
                },
                Some(_)=>out.error(0,call,"a verified local SSH launcher is not available"),
                None=>out.error(0,call,"ssh.detach params do not read"),
            },
            commands::SshClose::ID => match SshRoute::decode(params) {
                #[cfg(feature="local")]
                Some(SshRoute { route, .. }) if self.replacement(route) => {
                    self.releases.entry(route).or_default().push(call);
                    self.gone(route, None, now, out);
                }
                Some(SshRoute { route, .. }) if self.hosts.get(&route).is_some_and(|h| h.given||h.retained.is_some()) => {
                    #[cfg(feature="local")]
                    if let Some(owner)=self.hosts.get(&route).and_then(|host|host.pane.as_ref()).and_then(|pane|pane.launcher.clone()) {
                        match crate::process::observed::Exit::new(self.tape.clone(),format!("ssh/close-owner.{route}"),owner) {
                            Ok(exit)=>{self.exits.insert(route,exit);},
                            Err(error)=>{out.error(0,call,error.to_string());return},
                        }
                    }
                    // A pane's launcher hears it (its route 0): its login ends, as the app's own login does.
                    if let Some(host) = self.hosts.get_mut(&route).filter(|h| h.pane.is_some()&&h.retained.is_none()) {
                        let _ = host.remote.send(now, vec![Envelope::Call(messages::api::EnvelopeCall { route: 0, call: 0, part: commands::SshClose::PART,
                            command: commands::SshClose::ID, params: SshRoute::default().encoded() })]);
                    }
                    self.releases.entry(route).or_default().push(call);
                    self.gone(route, None, now, out);
                }
                Some(SshRoute { route, .. }) if self.ended.iter().any(|(start, end)| start <= route && route < end) => self.releases.entry(route).or_default().push(call),
                Some(SshRoute { route, .. }) => out.error(0, call, format!("route {route} is not open")),
                None => out.error(0, call, "ssh.close params do not read"),
            },
            commands::SshHost::ID => {
                #[cfg(feature = "local")]
                if self.watch.is_some() {
                    match self.tape.call("ssh/host", "facts", Vec::new(), || Ok(self.local.as_ref().ok_or(io::ErrorKind::NotConnected)?.0.host_facts()?.encoded())) {
                        Ok(bytes) if SshHost::decode(&bytes).is_some() => out.result(0, call, Outcome::Ok(bytes)),
                        Ok(_) => out.error(0, call, "ssh host facts do not read"),
                        Err(error) => out.error(0, call, error.to_string()),
                    }
                    return;
                }
                // Without the instance (no local processes) it cannot tell its host.
                let mut bytes = Vec::new();
                commands::SshHost::write_result(&SshHost { identity: None, account: None }, &mut bytes);
                out.result(0, call, Outcome::Ok(bytes));
            }
            _ => out.result(0, call, Outcome::Unsupported),
        }
    }

    /// An opening's call: it stops at once (what it started over ssh ends with its thread's waits).
    fn cancel(&mut self, call: u64, _now: u64, out: &mut Out) -> bool {
        #[cfg(feature = "local")]
        if let Some(retained) = self.hosts.values_mut().filter_map(|host| host.retained.as_mut())
            .find(|retained| retained.replacing.as_ref().is_some_and(|replacing| replacing.checking(call))) {
            retained.replacing = None;
            retained.auth = None;
            out.error(0, call, "cancelled");
            return true;
        }
        if let Some(route) = self.hosts.iter().find_map(|(route, h)| (!h.given && h.open == Some(call)).then_some(*route)) {
            let host=self.hosts.get_mut(&route).unwrap();
            if let Some(retained) = &mut host.retained {
                if let Some((_, cancelled)) = &mut retained.selected {
                    if retained.detached {
                        // A queued reconnect has not sent a launcher call to cancel.
                        retained.selected = None;
                        host.open = None;
                        out.error(0, call, "cancelled");
                    } else { *cancelled = true; }
                    return true;
                }
                if let Err(error)=host.remote.send(_now,vec![Envelope::Cancel(api::EnvelopeCancel{route:0,call:RETAIN})]) {host.failed=Some(error.to_string());}
                return true;
            }
            self.gone(route, None, _now, out);
            out.error(0, call, "cancelled");
            return true;
        }
        let Some(route) = self.opening.iter().find(|(_, o)| o.call == call).map(|(route, _)| *route) else { return false };
        if let Err(error)=self.opening.remove(&route).expect("opening found above").close(&self.tape,route,out){self.errors.entry(route).or_insert_with(||error.to_string());}
        out.error(0, call, "cancelled");
        true
    }

    fn relay(&mut self, envelope: Envelope, now: u64, out: &mut Out) -> Option<Envelope> {
        let route = crate::surface::route(&envelope)?;
        if !self.permitted() {
            if let Envelope::Call(call) = &envelope {
                out.error(route, call.call, "permission_denied: This SSH feature is disabled");
            }
            return None;
        }
        let Some(host @ Opened { given: true, .. }) = self.hosts.get_mut(&route) else { return Some(envelope) };
        if let Envelope::Call(call)=&envelope
            && matches!(api::Command::read(call.part,call.command,&call.params),Some(api::Command::Mux(api::command::Mux::Create(p))) if p.environment.is_some()){
            out.error(route,call.call,"invalid_request: a relayed create cannot name a session environment");return None
        }
        if host.pane.is_some() && let Envelope::Call(call)=&envelope && call.part==commands::MuxCreate::PART
            && matches!(api::Command::read(call.part,call.command,&call.params),Some(api::Command::Mux(api::command::Mux::Create(p))) if p.login==Some(true)){
            out.error(route,call.call,"invalid_request: a login terminal is the viewer's own");return None
        }
        let call = match &envelope { Envelope::Call(c) => c.call, Envelope::Cancel(c) => c.call, _ => return Some(envelope) };
        let owner = out.owner(route, call);
        let envelope = match owner {
            Some(part) => match out.numbers.entry(route).or_default().call(0, Some(part), surface::routed(envelope, 0)) {
                Ok(Some(envelope)) => envelope,
                Ok(None) => return None,
                Err(error) => { host.failed.get_or_insert(error.to_string()); return None; }
            },
            None => surface::routed(envelope, 0),
        };
        // What its host is asked, it may answer (`Opened::result`).
        if let Envelope::Call(c) = &envelope { out.numbers.entry(route).or_default().went(c.call); }
        // Its route being taken over from its login: on the new stream (step).
        if let Some(Handover { held, .. }) = host.pane.as_mut().and_then(|p| p.handover.as_mut()) { held.push(envelope); return None }
        // A send that fails (a broken channel, an envelope too large for a datagram) ends the host.
        host.remote.password(out.password_routes.contains(&route));
        if let Err(error) = host.remote.send(now, vec![envelope]) {
            host.failed.get_or_insert(error.to_string());
        }
        None
    }

    fn heard(&mut self, route: u64, envelope: Envelope, now: u64, _out: &mut Out) -> Vec<Envelope> {
        if route == 0 && let Envelope::Result(result) = envelope {
            #[cfg(feature="local")]
            if self.askpass_answered(&result) { return Vec::new() }
            // A login typed on a host (in this remote helper's pane) is never granted hooks, as upstream 2dc162c9's
            // logins keep their profile (helper/bin main.rs "full": no hooks.configure): no setup installs for it.
            #[cfg(feature="local")] let nested=self.local.as_ref().is_some_and(|(helper,_)|helper.remote());
            #[cfg(not(feature="local"))] let nested=false;
            for host in self.hosts.values_mut() {
                if let Some((call, consent)) = host.pane.as_mut().and_then(|p| p.questions.remove(&result.call)) {
                    let outcome = match result.outcome {
                        Outcome::Ok(bytes) if consent && nested => Outcome::Ok(commands::PermissionAsk::read_result(&bytes).map(|mut decision| {
                            if let Some(capabilities) = &mut decision.capabilities { capabilities.retain(|c| c != api::permission_capability_names::HOOKS_CONFIGURE); }
                            decision.encoded()
                        }).unwrap_or(bytes)),
                        outcome => outcome,
                    };
                    if let Err(error) = host.remote.send(now, vec![Envelope::Result(EnvelopeResult { call, outcome, ..result })]) { host.failed.get_or_insert(error.to_string()); }
                    return Vec::new();
                }
            }
            for opening in self.opening.values_mut() {
                if let Some(call) = opening.questions.remove(&result.call) {
                    opening.ask.answer(EnvelopeResult { call, ..result });
                    break;
                }
            }
            Vec::new()
        } else { vec![envelope] }
    }

    fn descriptors(&mut self) -> Vec<(crate::io::Descriptor,bool,bool)> {
        let mut fds = vec![(crate::io::Descriptor::Live(self.woken.as_raw_fd()),true,false)];
        #[cfg(feature = "local")]
        fds.extend(self.watch.as_ref().and_then(|(watch, _)| watch.borrow().descriptor()).map(|(fd,w)|(fd,true,w)));
        self.polled = self.hosts.iter().map(|(route, host)| {
            // One waiting for its ssh's end: only that end (its channel is not read again).
            let [mine, udp] = if self.exiting.contains_key(route) { [host.remote.completion().map(|fd| (fd, true, false)).into_iter().collect(), Vec::new()] } else { host.descriptors() };
            let counts = (*route, mine.len(), udp.len());
            fds.extend(mine.into_iter().chain(udp));
            counts
        }).collect();
        fds.extend(self.workers.values().chain(self.ordinary.values()).map(|worker|(worker.descriptor.clone(),true,false)));
        fds.extend(self.retired.values().filter_map(|worker|worker.descriptor()).map(|(fd,w)|(fd,true,w)));
        #[cfg(feature="local")]
        fds.extend(self.exits.values().filter_map(|exit|exit.descriptor()).map(|descriptor|(descriptor,true,false)));
        fds
    }

    fn deadline(&self, now: u64) -> Option<u64> {
        // A route that can be given is given at its next step, now (an ordinary host's: nothing on it wakes the part).
        let waits = |h: &Opened| [h.remote.deadline(now), h.trying.as_ref().map(|t| t.deadline(now)), h.by.filter(|_| !h.given && h.pane.is_none()), h.ready().then_some(now), h.failed.as_ref().map(|_|now), h.handed(),
            // A takeover waiting on its login's answers looks again at once after a pass one came in (step).
            (h.trying.is_none() && h.pane.as_ref().and_then(|p| p.handover.as_ref()).is_some_and(|h| h.due)).then_some(now)];
        // A Reconnect here: its authentication terminal's end is looked for (the native part reaps it).
        #[cfg(feature="local")]
        let authenticating = self.authenticating().then_some(now.saturating_add(50));
        #[cfg(not(feature="local"))]
        let authenticating = None;
        #[cfg(feature="local")]
        let graces = self.graces.values().filter(|(_,ended)|!ended).map(|(since,_)|since.saturating_add(GRACE)).min();
        #[cfg(not(feature="local"))]
        let graces = None;
        self.hosts.iter().filter(|(route, _)| !self.exiting.contains_key(route)).flat_map(|(_, h)| waits(h)).flatten()
            .chain(self.exiting.values().map(|exiting| exiting.until)).chain(authenticating).chain(graces).min()
    }

    fn step(&mut self, now: u64, ready: &[(bool, bool)], out: &mut Out) -> io::Result<()> {
        for (route,result) in reaped(&mut self.workers,&self.tape,"ssh/open-workers")? {
            if let Err(error)=result {
                if let Some(opening)=self.opening.remove(&route) {out.error(0,opening.call,error.to_string());if let Err(error)=opening.close(&self.tape,route,out){self.errors.entry(route).or_insert_with(||error.to_string());}}
                self.errors.entry(route).or_insert_with(||error.to_string());
            }
        }
        for (route,result) in reaped(&mut self.ordinary,&self.tape,"ssh/ordinary-workers")? {
            if let Err(error)=result {self.errors.entry(route).or_insert_with(||error.to_string());}
        }
        for route in self.retired.keys().copied().collect::<Vec<_>>(){
            let worker=self.retired.get_mut(&route).unwrap();
            let mut completed=false;
            let drained=worker.drain_with(|done,_cancelled|{
                completed=true;
                match done.value{
                    Some(Err(error))=>{self.errors.entry(route).or_insert_with(||error.to_string());},
                    None=>{self.errors.entry(route).or_insert_with(||"SSH release did not complete".into());},
                    Some(Ok(()))=>{},
                }
            });
            if let Err(error)=drained{completed=true;self.errors.entry(route).or_insert_with(||error.to_string());}
            // Sealing before completion would cancel a queued cleanup closure. Accepted release work must run.
            if completed{worker.close()?;}
            match worker.finish(){
                Ok(true)=>{self.retired.remove(&route);},
                Err(error)=>{self.errors.entry(route).or_insert_with(||error.to_string());self.retired.remove(&route);},
                Ok(false)=>{},
            }
        }
        for host in self.hosts.values_mut() { host.remote.timing(&out.timing) }
        if ready.first().is_some_and(|r| r.0) {
            let _ = (&self.woken).read(&mut [0; 64]);
        }
        let tape = &self.tape;
        for (route, opening) in self.opening.iter_mut() {
            // Its thread's questions, as they came (a replay's: the recording's).
            let mut asked = std::collections::VecDeque::from(opening.ask.take());
            for _ in 0.. {
                let question = asked.pop_front();
                #[cfg(feature = "capture")]
                let public = question.as_ref().map(|question| captures::public_envelope(question, None)).transpose()?;
                #[cfg(not(feature = "capture"))]
                let public = question.clone();
                let live = || public.map(|question| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| question.write(out)); (bytes, Ok(Vec::new())) });
                let Some((mut bytes, _)) = tape.ready(&format!("ssh/ask.{route}"), "ask", live)? else { break };
                let question = match question {
                    Some(question) => question,
                    None => surface::envelopes(&mut bytes)?.pop().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "an ssh question does not read"))?,
                };
                match question {
                    Envelope::Call(c) => {
                        let call = out.call(0, c.part, c.command, c.params);
                        out.pending.insert(call, commands::SshOpen::PART);
                        opening.questions.insert(call, c.call);
                    }
                    Envelope::Cancel(c) => {
                        if let Some(call) = opening.questions.iter().find_map(|(call, local)| (*local == c.call).then_some(*call)) {
                            opening.questions.remove(&call);
                            out.envelope(&Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call }));
                        }
                    }
                    _ => unreachable!("SSH question is neither call nor cancel"),
                }
            }
        }
        // The openings' ends, as they came (a replay's: the recording's, with no channel: its host is the tape's).
        // Cancelled while it opened: what it started ends with the channel dropped here.
        let mut came: BTreeMap<u64, _> = self.started.try_iter().filter(|(route, _)| self.opening.contains_key(route)).collect();
        let (mut channels, routes) = (BTreeMap::new(), self.opening.keys().copied().collect::<Vec<_>>());
        for route in routes {
            let section = format!("ssh/open.{route}");
            let pipe = self.opening.get(&route).and_then(|opening| opening.pipe);
            let live = || came.remove(&route).map(|started| started.map(|host| match host {
                Host::Helper(channel, took, capabilities, by) => {
                    // Only UDP negotiation consumes the peer, a requested SSH-only channel never. Why it has none is the
                    // reason, but through a hop (none: what a recording without one says too).
                    let (peer, reason) = match &channel.peer {
                        _ if pipe == Some(true) => (None, None),
                        Ok(peer) => (Some(*peer), None),
                        Err(why) => (None, (why != MULTIHOP).then(|| why.clone())),
                    };
                    channels.insert(route, Ok(channel));
                    Started(took, capabilities, peer, false, reason, Some(by.saturating_duration_since(std::time::Instant::now()).as_millis() as u64))
                }
                Host::Ordinary(connection, reason) => {
                    channels.insert(route, Err(connection));
                    Started(0, Vec::new(), None, true, reason, None)
                }
            }));
            let Some(started) = self.tape.came(&section, "started", live)? else { continue };
            let mut opening = self.opening.remove(&route).expect("an opening's end");
            let (call, pipe, again, fallback) = (opening.call, opening.pipe, opening.again.take(), opening.reason.take());
            let destination = std::mem::take(&mut opening.destination);
            let client = opening.client.take();
            opening.close(&self.tape,route,out)?;
            let opened = started.and_then(|Started(took, capabilities, peer, ordinary, reason, left)| {
                // A helper that did not start or stopped before it greeted (why: the bootstrap's `reason`, or the plain
                // retry's `fallback`) leaves the host on ssh's channel: an error when UDP is required, before anything
                // serves it. Consent's ordinary session (neither) asked for no UDP.
                if let Some(why) = reason.as_deref().or(fallback.as_deref()).filter(|_| ordinary) { crate::relay::Mode::get()?.fallback(why)?; }
                let section = format!("ssh/route.{route}");
                let mut worker=None;
                let mut remote = match channels.remove(&route) {
                    Some(Ok(channel)) => Remote::new(channel)?,
                    // The stand-in on a thread of its own (spec "Protocol": a separate reactor thing may be a thread of
                    // the app's process): it serves the route on the far end; its end is this end closing.
                    Some(Err(connection)) => {
                        let mut near=None;
                        worker=Some(Worker::start(&self.tape,&format!("ssh/ordinary-workers.{route}"),||{
                            let (owner,far)=UnixStream::pair()?;near=Some(owner);
                            Task::start("ssh.ordinary",move || { let _ = crate::plain::serve(connection, destination, far); Ok(()) })
                        })?);
                        Remote::Channel(surface::pipe(near.expect("a live ordinary worker owns its channel"))?)
                    }
                    #[cfg(feature = "capture")]
                    None => {
                        if ordinary{worker=Some(Worker::start(&self.tape,&format!("ssh/ordinary-workers.{route}"),||unreachable!("replay never starts an ordinary SSH worker"))?);}
                        Remote::Channel(surface::Pipe::replayed(&self.tape, &section, !ordinary,&self.inputs)?)
                    },
                    #[cfg(not(feature = "capture"))]
                    None => unreachable!("a live opening's end has its channel"),
                };
                remote.record(&self.tape, &section,&self.inputs)?;
                if ordinary {
                    self.ordinary.insert(route,worker.expect("an ordinary host owns its worker resource"));
                    return Ok(Opened { retained:None, client, remote, capabilities, preflight: None, trying: None, host: Some(SshHost::default()), transport: Some(HostTransport::SSH), reason: reason.or(fallback),
                        asked: now, by: None, open: Some(call), pane: None, given: false, failed: None, rtt: None, again: None, ordinary, dropped: false, #[cfg(feature = "local")] replaced: None });
                }
                remote.ask(now)?;
                let pipe = super::permission::pipe(&capabilities, pipe);
                let peer = peer.ok_or_else(|| reason.unwrap_or_else(|| MULTIHOP.into()));
                let preflight = Some((super::permission::ssh::Preflight::new(capabilities.clone()), took, pipe, peer));
                Ok(Opened { retained:None, client, remote, capabilities, preflight, trying: None, host: None, transport: None, reason: None, asked: now, by: left.map(|left| now.saturating_add(left)), open: Some(call), pane: None, given: false, failed: None, rtt: None, again, ordinary, dropped: false, #[cfg(feature = "local")] replaced: None })
            });
            match opened {
                Ok(opened) => drop(self.hosts.insert(route, opened)),
                Err(error) => out.error(0, call, refusal(&error)),
            }
        }
        #[cfg_attr(not(feature = "local"), allow(unused_mut))]
        let (mut at, mut appeared) = (1, false);
        #[cfg(feature = "local")]
        if let Some((watch, token)) = &self.watch {
            at += 1;
            appeared = watch.borrow_mut().changed()?.contains(token);
        }
        // Hosts that said what no correct helper says (an answer whose objects do not read, a value a part refused:
        // surface.rs `Out::fault`) end at their step below, as any failed route does.
        for (route, why) in std::mem::take(&mut out.faulted) {
            if let Some(host) = self.hosts.get_mut(&route) { host.failed.get_or_insert(why); }
        }
        let (mut ended, mut early, mut again) = (Vec::new(), Vec::new(), Vec::new());
        let mut resumed:Vec<(u64,u64,SshOpenParams)>=Vec::new();
        self.exiting.retain(|route, _| self.hosts.contains_key(route));
        for (route, mine, udp) in std::mem::take(&mut self.polled) {
            let spans = [&ready[at..at + mine], &ready[at + mine..at + mine + udp]];
            at += mine + udp;
            let Some(opened) = self.hosts.get_mut(&route) else { continue };
            // Its greeting did not read: its early end once its ssh ended, or its wait did.
            if let Some(exiting) = self.exiting.get(&route) {
                if now < exiting.until && !opened.remote.exited() { continue }
                let Exiting { call, again, why, .. } = self.exiting.remove(&route).expect("an exiting host");
                early.push((route, call, again, why, true));
                continue;
            }
            if let Some(why) = opened.step(route, now, spans, &self.tape,&self.inputs, out) {
                if opened.retained.as_ref().is_some_and(|retained|retained.selected.is_some()) {
                    if let Some(call)=opened.open.take(){out.error(0,call,&why);}
                    ended.push((route,None));continue
                }
                // Ended before the app heard of its route. A direct opening's helper that did not greet is started once
                // more, or the host opens as plain SSH saying why (below); else the app's ssh.open ends with why, and no
                // ssh.ended.
                if opened.given || opened.pane.as_ref().is_some_and(|p| p.said) {
                    ended.push((route, Some(why)));
                } else if let (Some(again), None, Some(call)) = (opened.again.take(), &opened.host, opened.open) {
                    early.push((route, call, again, why, false));
                } else {
                    opened.answer(route, Outcome::Error(why), out);
                    ended.push((route, None));
                }
            }
            #[cfg(feature="local")]
            if let Some(retained)=opened.retained.as_mut().filter(|retained|retained.selected.is_some()&&!retained.joining) {
                let pane=opened.pane.as_ref().unwrap();
                if !pane.verified(&self.panes.borrow()) {opened.failed=Some("the retained SSH owner changed".into());continue}
                if retained.detached {
                    if retained.owed != 0 { continue }
                    let (params,cancelled)=retained.selected.take().unwrap();
                    let call=opened.open.take().unwrap();
                    if cancelled {out.error(0,call,"cancelled");} else {resumed.push((route,call,params));}
                } else if !pane.destination.is_empty() {
                    let (params,_)=retained.selected.as_ref().unwrap();
                    if pane.destination!=params.destination || pane.consent!=params.scope {opened.failed=Some("the retained SSH scope changed".into());continue}
                    match opened.remote.send(now,vec![Envelope::Call(api::EnvelopeCall{route:0,call:RETAIN,part:commands::SshDetach::PART,command:commands::SshDetach::ID,params:api::SshDetachParams{route:0}.encoded()})]) {
                        Ok(())=>retained.joining=true,
                        Err(error)=>opened.failed=Some(error.to_string()),
                    }
                }
            }
        }
        for (route,call,params) in resumed {self.resume(route,call,params,now,out);}
        #[cfg(feature="local")]
        self.replacing(now, out);
        // The panes are looked at as often as the mux part samples them (a launcher's socket can come just after), and
        // as soon as a launcher's socket appears.
        #[cfg(feature = "local")]
        if !self.closing && self.permitted() && (appeared || now >= self.scan && (self.refused || self.looked != Some(self.panes.borrow().revision))) {
            self.scan = now.saturating_add(out.timing.period(crate::parts::mux::SAMPLE));
            self.looked = Some(self.panes.borrow().revision);
            self.find(now, appeared);
        }
        #[cfg(feature = "local")]
        {
            let mut shared = self.panes.borrow_mut();
            let crate::ssh::Shared {origins,sampled,..} = &mut *shared;
            origins.retain(|tty,origin|origin.owner.as_ref().is_some_and(|owner|crate::ssh::verified(sampled,*tty,owner)));
            for (route,host) in &self.hosts {
                let Some(pane)=host.pane.as_ref().filter(|p|p.said) else{continue};
                let Some(owner)=pane.launcher.as_ref() else{continue};
                if !crate::ssh::verified(sampled,pane.tty,owner){continue}
                // A detached login is offline: its pane names no host until it reconnects.
                if host.retained.as_ref().is_some_and(|state|state.detached){origins.remove(&pane.tty);continue}
                origins.insert(pane.tty,crate::ssh::Origin {route:Some(*route),destination:pane.scope.clone(),hidden:pane.hidden==Some(true),owner:Some(owner.clone())});
            }
        }
        for (route, why) in ended {
            self.gone(route, why, now, out);
        }
        // A helper that ended before it greeted, by how it ended (its ssh's status: bootstrap.rs `stopped`, as the app's
        // bootstrap did, upstream df50934): 126, 127 or a setup reason, and its second end, open the host as plain SSH
        // with why (upstream's fallback: SSHHostSessionDriver.fallback, the phone's plain mode with its reason); any
        // other first end is started once more while its setup's deadline has time left (upstream's setup attempt). One
        // that said something else first (no identity, no grant applied, not greeted in time) is plain SSH with why too.
        for (route, call, (params, more), why, waited) in early {
            // A greeting that did not read while ssh still runs: up to `EXIT_WAIT` for ssh's end, which says whose failure
            // it is (below), before the helper counts as running but not answering (upstream 0.1.10
            // SSHHostSessionDriver.greet `end(of:within: exitWait)`, then `HelperUnavailable`: plain SSH).
            if !waited && why != ENDED && let Some(host) = self.hosts.get_mut(&route) && host.remote.completion().is_some() && !host.remote.exited() {
                self.exiting.insert(route, Exiting { call, again: (params, more), why, until: now.saturating_add(EXIT_WAIT) });
                continue;
            }
            self.panes.borrow_mut().origins.retain(|_,origin|origin.route!=Some(route));
            out.numbers.remove(&route);
            let Some(mut host) = self.hosts.remove(&route) else { continue };
            // Whatever the step said (its link's end, a greeting that did not read), ssh's connection gone already is that
            // end (upstream 5c2a590 SSHHostSessionDriver.establish: "whatever the step reported, this is a loss"); one
            // whose ssh ended with a status, or still runs, is the helper's failure (upstream's fallback, open).
            use crate::ssh::Exit;
            let state = if why == ENDED || host.remote.exited() { host.remote.ended(&Stop::default()) } else { None };
            let gone = state.filter(|state| why == ENDED || matches!(state.exit, Some(Exit::Lost | Exit::Refused | Exit::Cancelled)));
            // Its connection's end for good (a host key changed at a key re-exchange), or its cancel, is final, as before
            // its start line (bootstrap.rs `lost`; upstream 0.1.10 SSHHostSessionDriver.establish throws a final lossError
            // whether the helper's start or its greeting failed, and a cancelled one starts nothing more): ssh.open says
            // so, nothing starts again, no plain SSH.
            if let Some(error) = gone.as_ref().filter(|state| matches!(state.exit, Some(Exit::Refused | Exit::Cancelled))).and_then(|state| crate::bootstrap::lost(state, "helper's greeting")) {
                out.error(0, call, refusal(&error));
                continue;
            }
            let (why, retry) = match gone {
                Some(state) => crate::bootstrap::stopped(&state),
                None if why == ENDED => (ENDED.to_string(), true),
                None => (why, false),
            };
            again.push((call, params, match host.by.filter(|by| retry && more && now < *by) {
                Some(by) => Try::Last(std::time::Instant::now() + std::time::Duration::from_millis(by - now)),
                None => Try::Plain(why),
            }));
        }
        for (call, params, attempt) in again {
            if let Err(error) = self.start(call, params, attempt) { out.error(0, call, error.to_string()); }
        }
        #[cfg(feature="local")]
        {
        if !self.tape.replaying() {
            let mut unended=Vec::new();
            for (&route,exit) in &self.exits {
                if self.hosts.contains_key(&route)||self.retired.contains_key(&route) {continue}
                let (since,ended)=*self.graces.entry(route).or_insert((now,false));
                if ended||now<since.saturating_add(GRACE) {continue}
                if cfg!(debug_assertions) {note!("dispatch-helper: LAUNCHER DID NOT END: pid {} of route {route} still running {} ms after its ssh.close was delivered and its link closed; ending it (SIGKILL) to answer the close",exit.pid(),now-since);}
                self.graces.insert(route,(since,true));
                if let Err(error)=crate::ssh::signal(exit.pid(),9) {unended.push((route,format!("the launcher {} did not end and could not be ended: {error}",exit.pid())));}
            }
            // One that cannot be ended is not waited for: its close is answered with why.
            for (route,error) in unended {
                let mut exit=self.exits.remove(&route).unwrap();
                let _=exit.close();
                self.graces.remove(&route);
                note!("dispatch-helper: route {route}: {error}");
                self.errors.entry(route).or_insert(error);
            }
        }
        let finished=self.exits.iter_mut().filter_map(|(&route,exit)|match exit.poll(){Ok(false)=>None,result=>Some((route,result))}).collect::<Vec<_>>();
        for (route,result) in finished {
            let mut exit=self.exits.remove(&route).unwrap();
            self.graces.remove(&route);
            let closed=exit.close();
            if let Err(error)=result.map(|_|()).and(closed){self.errors.entry(route).or_insert_with(||error.to_string());}
        }
        }
        let released=self.releases.keys().copied().filter(|route|!self.hosts.contains_key(route)&&!self.workers.contains_key(route)&&!self.ordinary.contains_key(route)&&!self.retired.contains_key(route)&&{#[cfg(feature="local")]{!self.exits.contains_key(route)}#[cfg(not(feature="local"))]{true}}).collect::<Vec<_>>();
        for route in released {
            for call in self.releases.remove(&route).unwrap() {
                match self.errors.get(&route) {
                    Some(error)=>out.error(0,call,error.clone()),
                    None=>out.result(0,call,Outcome::Ok(Vec::new())),
                }
            }
        }
        Ok(())
    }

    fn reduce(&mut self, _call: u64, removed: &[String], _phase: super::Reduction, now: u64, out: &mut Out) -> io::Result<bool> {
        if !removed.iter().any(|c| c == api::permission_capability_names::SHELL_LIFECYCLE) {
            return Ok(true);
        }
        for (route, opening) in std::mem::take(&mut self.opening) {
            out.error(0, opening.call, "permission_denied: This SSH feature is disabled");
            if let Err(error) = opening.close(&self.tape, route, out) {
                self.errors.entry(route).or_insert_with(|| error.to_string());
            }
        }
        for (_, exiting) in std::mem::take(&mut self.exiting) {
            out.error(0, exiting.call, "permission_denied: This SSH feature is disabled");
        }
        for host in self.hosts.values_mut() {
            host.again = None;
        }
        let routes: Vec<u64> = self.hosts.keys().copied().collect();
        for route in routes {
            if let Some(call) = self.hosts.get(&route).and_then(|h| (!h.given).then_some(h.open).flatten()) {
                out.error(0, call, "permission_denied: This SSH feature is disabled");
            }
            self.gone(route, Some("permission_denied: This SSH feature is disabled".into()), now, out);
        }
        self.tried.clear();
        if !self.hosts.is_empty() || !self.workers.is_empty() || !self.ordinary.is_empty() || !self.retired.is_empty() {
            return Ok(false);
        }
        #[cfg(feature = "local")]
        if !self.exits.is_empty() {
            return Ok(false);
        }
        Ok(true)
    }

    fn close(&mut self,_reason:super::Close,now:u64,out:&mut Out)->io::Result<bool> {
        if !self.closing {
            self.closing=true;
            #[cfg(feature="local")]
            if let Some((watch,_))=self.watch.take()&&let Err(error)=watch.borrow_mut().close(){self.watch_error.get_or_insert(error);}
            for (route,opening) in std::mem::take(&mut self.opening) {
                out.error(0,opening.call,"cancelled");
                if let Err(error)=opening.close(&self.tape,route,out){self.errors.entry(route).or_insert_with(||error.to_string());}
            }
            for host in self.hosts.values_mut() {host.again=None;}
            let unpublished=self.hosts.iter().filter(|(_,host)|!host.given).map(|(&route,_)|route).collect::<Vec<_>>();
            for route in unpublished {
                if let Some(call)=self.hosts.get(&route).and_then(|host|host.open) {out.error(0,call,"cancelled");}
                self.gone(route,None,now,out);
            }
        }
        Ok(self.workers.is_empty())
    }

    fn release(&mut self,_reason:super::Close,now:u64,out:&mut Out)->io::Result<bool> {
        if !self.released {
            self.released=true;
            let routes=self.hosts.keys().copied().collect::<Vec<_>>();
            for route in routes {self.gone(route,None,now,out);}
        }
        if !self.hosts.is_empty() || !self.workers.is_empty() || !self.ordinary.is_empty() || !self.retired.is_empty() {return Ok(false)}
        #[cfg(feature="local")]
        if !self.exits.is_empty(){return Ok(false)}
        // Each route's failure was its own end (its calls were answered); none is the helper's.
        for (route,error) in std::mem::take(&mut self.errors){note!("dispatch-helper: route {route} ended: {error}");}
        if let Some(error)=self.watch_error.take(){note!("dispatch-helper: the SSH watch did not close: {error}");}
        Ok(true)
    }

    fn end(&mut self, _now: u64) {
        #[cfg(feature="local")]
        assert!(self.exits.is_empty(),"SSH exit resources must finish before end");
        assert!(self.opening.is_empty() && self.hosts.is_empty() && self.workers.is_empty() && self.ordinary.is_empty() && self.retired.is_empty(),"SSH resources must finish before end");
        #[cfg(feature="local")]
        if let Some((watch,_))=self.watch.take()&&let Err(error)=watch.borrow_mut().close(){self.watch_error.get_or_insert(error);}
        self.panes.borrow_mut().origins.clear();
    }
}

/// An opening's end as its tape row keeps it: what its start took, its capabilities, the host's address as ssh reached it,
/// whether it is ordinary (no helper there), why when no helper starts there, what was left of its setup's deadline for
/// its greeting (ms; a helper's only).
struct Started(u64, Vec<String>, Option<std::net::IpAddr>, bool, Option<String>, Option<u64>);

/// The panes' launcher candidates as the `ssh/find` row keeps them: tty, pid, whether its socket file is there.
struct Sockets(Vec<(u64, u32, bool, Option<api::SshProcess>)>);

#[cfg(feature = "local")]
pub(super) fn process(p: &crate::process::Snapshot) -> api::SshProcess {
    p.process.clone()
}

#[cfg(feature = "capture")]
impl crate::tape::Row for Started {
    fn row(&self) -> Vec<u8> {
        use crate::value as v;
        let Started(took, capabilities, peer, ordinary, reason, left) = self;
        let peer = peer.map(|peer| peer.to_string());
        v::map(vec![("took", v::unsigned(*took)), ("capabilities", v::list(capabilities.iter().map(|c| v::text(c)).collect())),
            ("peer", peer.as_deref().map_or_else(v::null, v::text)), ("ordinary", v::boolean(*ordinary)), ("reason", reason.as_deref().map_or_else(v::null, v::text)),
            ("left", left.map_or_else(v::null, v::unsigned))]).encoded()
    }
    fn read(bytes: &[u8]) -> Option<Self> {
        use crate::value as v;
        let owned = v::read(bytes).ok()?;
        let value = v::view(&owned);
        let capabilities = value.get("capabilities")?.array()?.map(|c| c.string().map(String::from)).collect::<Option<_>>()?;
        let peer = value.get("peer")?;
        let peer = if peer.is_null() { None } else { Some(peer.string()?.parse().ok()?) };
        let ordinary = value.get("ordinary").and_then(v::View::boolean).unwrap_or(false);
        let reason = value.get("reason").and_then(v::View::string).map(String::from);
        // A recording from before the greeting shared its setup's deadline has none: its helper's had `QUIET`.
        let left = match value.get("left") {
            Some(left) if left.is_null() => None,
            Some(left) => Some(left.unsigned()?),
            None => (!ordinary).then_some(crate::ssh::QUIET.as_millis() as u64),
        };
        Some(Started(value.get("took")?.unsigned()?, capabilities, peer, ordinary, reason, left))
    }
}

#[cfg(feature = "capture")]
impl crate::tape::Row for Sockets {
    fn row(&self) -> Vec<u8> {
        use crate::value as v;
        v::list(self.0.iter().map(|(tty, pid, socket, process)| v::list(vec![v::unsigned(*tty), v::unsigned((*pid).into()), v::boolean(*socket), process.as_ref().map_or_else(v::null, |p| {
            v::list(vec![v::unsigned(p.pid.into()), v::text(&p.executable), v::unsigned(p.seconds), v::unsigned(p.microseconds)])
        })])).collect()).encoded()
    }
    fn read(bytes: &[u8]) -> Option<Self> {
        let owned = crate::value::read(bytes).ok()?;
        crate::value::view(&owned).array()?.map(|item| {
            let mut item = item.array()?;
            Some((item.next()?.unsigned()?, u32::try_from(item.next()?.unsigned()?).ok()?, item.next()?.boolean()?, item.next().and_then(|v| { let mut fields = v.array()?; Some(api::SshProcess { pid: u32::try_from(fields.next()?.unsigned()?).ok()?, executable: fields.next()?.string()?.into(), seconds: fields.next()?.unsigned()?, microseconds: fields.next()?.unsigned()? }) })))
        }).collect::<Option<_>>().map(Sockets)
    }
}

#[cfg(test)]
#[path = "ssh.test.rs"]
mod tests;
#[cfg(test)]
#[path = "ssh.host.test.rs"]
mod hostile;

/// Where `ssh` with `prefix`'s options connects to for `host` (`ssh -G`, ssh.rs `peer`), kept on the tape: a replay
/// answers what the recording's ssh said, as its configuration and the host's names are not there to ask again (a
/// replay that ran `ssh -G` itself ended a route the recording kept: "ssh -G does not say where it connects").
#[cfg(feature = "local")]
fn scoped(tape: &crate::tape::Tape, section: &str, prefix: &[String], host: &str) -> Result<std::net::IpAddr, String> {
    use crate::value;
    let args = value::list(prefix.iter().chain([host.to_owned()].iter()).map(|word| value::text(word)).collect()).encoded();
    let bytes = tape.call(section, "peer", args, || Ok(match crate::ssh::peer(prefix, host) {
        Ok(address) => value::map(vec![("address", value::text(&address.to_string()))]),
        Err(why) => value::map(vec![("why", value::text(&why))]),
    }.encoded())).map_err(|error| error.to_string())?;
    let owned = value::read(&bytes).map_err(|error| error.to_string())?;
    let answer = value::view(&owned);
    if let Some(why) = answer.get("why").and_then(|why| why.string()) { return Err(why.to_owned()) }
    answer.get("address").and_then(|address| address.string()).and_then(|address| address.parse().ok())
        .ok_or_else(|| "the recorded ssh -G answer does not read".to_string())
}
