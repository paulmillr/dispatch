//! The viewer's own socket (`Door`).
use messages::api::Envelope;
use std::os::fd::AsRawFd;

/// The viewer's own socket (spec "`dispatch-helper ssh`": "when we start, we open socket"): its run directory's ssh.sock,
/// where a local that finds it by its process connects (parts/ssh.rs `find`); one at a time, the newest replacing the
/// one before, which hears why. A local hears at once what it would have heard so far (`said`): the viewer's state as
/// it said it last (`say`), and what the viewer asked it that no local answered yet (`ask`); then each change. It
/// shares the host's route (the app's envelopes through it both ways: its ssh.opened route); what the host sends reaches
/// it on a route of the link of its own (`HOSTED`), apart from the viewer's own word (route 0). None connected (the app
/// closed the route, the local ended), the viewer goes on alone. Its socket goes with it.
pub(crate) struct Pending { pub generation:u64, pub call:messages::api::EnvelopeCall }
#[derive(Clone,Copy,PartialEq,Eq,Debug)]
pub(crate) enum Phase { Active, Detaching, Detached, Opening, Authenticating }
pub(crate) struct Recovery {
    pub phase:Phase,
    pub detaches:Vec<Pending>,
    pub open:Option<Pending>,
    /// A replacement master authenticated by this parent, named with the existing ssh.opened.master notification.
    pub master:Option<String>,
}
#[derive(Default)]
pub struct Door {
    pub(super) listener: Option<Listening>,
    pub(super) said: Vec<Envelope>,
    /// The viewer's own calls on this link (each local's link hears the same numbers).
    pub(crate) serial: u64,
    pub parent: Option<crate::surface::Pipe>,
    /// Its local closed its route (ssh.close on route 0: the app ended the login): the viewer ends.
    pub closed: bool,
    pub(crate) generation:u64,
    pub(crate) recovery:Option<Recovery>,
    /// Its link's round trip as said last (ssh.rtt), ms.
    pub(super) rtt: Option<u32>,
    /// The connected local calls through it: it holds this login's route (a local asks ssh.host before it gives one),
    /// which it takes over when the terminal ends (cli.rs); a door client that only answers questions holds none.
    pub(crate) relays: bool,
    /// The panes its local's views show, by their objects (its pty.open and pty.close on the host's own route went
    /// through here): while one shows the login's pane, the app draws it in the tab itself and the viewer draws nothing.
    pub(crate) views: std::collections::BTreeMap<u32,u16>,
    /// Its local's take-over of the route (its own udp.open through this door): asked (`Some(false)`), answered
    /// (`Some(true)`); a udp.close or a refusal ends it. Only a route taken over goes on without this login's bye.
    pub(crate) took: Option<bool>,
    /// Why its last local's link ended, as this side saw it: kept, and in a debug build written beside the capture
    /// when one is configured (`parted`).
    pub(crate) parted: Option<String>,
    /// The parent's calls held while the login terminal is made: the shell exists before any integration call reaches
    /// the host, as the old login shell ran before its helper did (a grant withdrawn first cannot refuse the shell).
    pub held: Option<Vec<Envelope>>,
}

impl Door {
    /// Its run directory appears whole, the socket in it (a local's watch of the run directories looks at once, and
    /// one that came before the socket would wait for the next look): made under a hidden name beside it, then renamed.
    /// Either name there already is an ended process's (pids are unique among the running) and goes, unless a helper
    /// holds it (host.rs `live`): then it is not this one's to take.
    pub fn bind(path: &std::path::Path) -> std::io::Result<Door> {
        use std::os::unix::fs::DirBuilderExt;
        let clear = |directory: &std::path::Path| match std::fs::symlink_metadata(directory) {
            Err(_) => Ok(()),
            Ok(_) if crate::host::live(directory) => Err(std::io::Error::other(format!("{} belongs to a running helper", directory.display()))),
            Ok(_) => std::fs::remove_dir_all(directory),
        };
        let run = path.parent().expect("a run directory");
        let hidden = run.with_file_name(format!(".{}", run.file_name().expect("a named run directory").to_string_lossy()));
        clear(run)?;
        clear(&hidden)?;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&hidden)?;
        let (_directory, address) = crate::surface::socket(&hidden.join(path.file_name().expect("a named socket")))?;
        let listener = std::os::unix::net::UnixListener::bind(address)?;
        std::fs::rename(&hidden, run)?;
        listener.set_nonblocking(true)?;
        Ok(Door { listener: Some(Listening(listener, path.to_path_buf())), ..Default::default() })
    }

    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)> {
        use crate::surface::Link as _;
        self.listener.iter().map(|Listening(listener,_)|(crate::io::Descriptor::Live(listener.as_raw_fd()),true,false)).chain(self.parent.iter().flat_map(|p|p.descriptors())).collect()
    }

    /// One pass (readiness in `fds`' order): what the local sent (an answer settles its question); a local that
    /// connected is the one from now on.
    pub fn step(&mut self, now: u64, ready: &[(bool, bool)]) -> Vec<Envelope> {
        use crate::surface::Link as _;
        use messages::api::{Call as _, EnvelopeResult, Notify, Outcome, SshEnded, commands, notify};
        let listening = usize::from(self.listener.is_some());
        let count = self.parent.as_ref().map_or(0, |p| p.descriptors().len());
        let got = match self.parent.as_mut().map(|p| p.receive(now, &ready[listening..listening+count])) {
            Some(Ok(Some(got))) => got,
            Some(Ok(None)) => { self.part(now, "hung up (end of its link)".into()); Vec::new() }
            Some(Err(error)) => { self.part(now, format!("link failed: {error}")); Vec::new() }
            None => Vec::new(),
        };
        self.relays |= got.iter().any(|e| matches!(e, Envelope::Call(_)));
        for envelope in &got {
            use messages::api::{self,Call,commands};
            let Envelope::Call(c)=envelope else{continue};
            if c.route!=0||c.part!=commands::PtyOpen::PART{continue}
            if c.command==commands::PtyOpen::ID&&let Some(p)=api::PtyOpenParams::decode(&c.params){self.views.insert(p.object,p.pane);}
            if c.command==commands::PtyClose::ID&&let Some(p)=api::PtyCloseParams::decode(&c.params){self.views.remove(&p.object);}
        }
        let generation=self.generation;
        if self.parent.is_none() && let Some(recovery)=&mut self.recovery { recovery.open=None;recovery.master=None;recovery.detaches.clear(); }
        for answer in &got {
            if let Envelope::Result(r) = answer { self.said.retain(|e| !matches!(e, Envelope::Call(c) if c.call == r.call)); }
        }
        // Its own route's (0) ssh.close; an app's ssh.close on the host's route goes on to the host.
        let close = |e: &Envelope| matches!(e, Envelope::Call(c) if (c.route, c.part, c.command) == (0, commands::SshClose::PART, commands::SshClose::ID));
        self.closed |= got.iter().any(close);
        // The login terminal is the viewer's own (mux_create_params.login): a local's create saying it is answered here, refused.
        let login = |e: &Envelope| matches!(e, Envelope::Call(c) if (c.part, c.command) == (commands::MuxCreate::PART, commands::MuxCreate::ID)
            && messages::api::MuxCreateParams::decode(&c.params).is_some_and(|p| p.login == Some(true)));
        let mut forwarded=Vec::new();
        for e in got.into_iter().filter(|e|!close(e)) {
            match e {
                Envelope::Notify(n) if n.route == 0 && self.recovery.as_ref().is_some_and(|r|
                    r.phase == Phase::Detached && r.open.is_none()
                        || matches!(r.phase, Phase::Opening | Phase::Authenticating) && r.open.as_ref().is_some_and(|p| p.generation == generation))
                    && matches!(Notify::read(n.part, n.notify, &n.data), Some(Notify::Ssh(notify::Ssh::Opened(ref opened))) if opened.route == 0 && opened.master.as_ref().is_some_and(|path| path.starts_with('/'))) => {
                    let Some(Notify::Ssh(notify::Ssh::Opened(opened))) = Notify::read(n.part, n.notify, &n.data) else { unreachable!() };
                    self.recovery.as_mut().expect("a retained recovery").master = opened.master;
                },
                Envelope::Call(c) if c.route==0 && c.part==commands::SshDetach::PART && c.command==commands::SshDetach::ID => {
                    let valid=messages::api::SshDetachParams::decode(&c.params).is_some_and(|p|p.route==0);
                    if !valid || self.closed { if let Some(parent)=&mut self.parent {let _=parent.send(now,vec![Envelope::Result(EnvelopeResult{route:0,call:c.call,outcome:Outcome::Error("invalid_request: detached login is not available".into())})]);}continue; }
                    let recovery=self.recovery.get_or_insert(Recovery{phase:Phase::Active,detaches:Vec::new(),open:None,master:None});
                    recovery.master=None;
                    if recovery.phase!=Phase::Detached {recovery.phase=Phase::Detaching;}
                    recovery.detaches.push(Pending{generation,call:c});
                },
                Envelope::Call(c) if c.route==0 && c.part==commands::SshOpen::PART && c.command==commands::SshOpen::ID && messages::api::SshOpenParams::decode(&c.params).is_some_and(|p|p.launcher.is_some()) => {
                    if let Some(recovery)=self.recovery.as_mut().filter(|r|r.phase==Phase::Detached && r.open.is_none() && !self.closed) {recovery.open=Some(Pending{generation,call:c});recovery.phase=Phase::Opening;}
                    else if let Some(parent)=&mut self.parent {let _=parent.send(now,vec![Envelope::Result(EnvelopeResult{route:0,call:c.call,outcome:Outcome::Error("invalid_request: retained login is not ready".into())})]);}
                },
                Envelope::Cancel(c) if c.route==0 && self.recovery.as_ref().is_some_and(|r|r.open.as_ref().is_some_and(|p|p.generation==generation&&p.call.call==c.call)) => {
                    let recovery=self.recovery.as_mut().unwrap();recovery.open=None;recovery.master=None;
                    if recovery.phase==Phase::Opening {
                        recovery.phase=Phase::Detached;
                        if let Some(parent)=&mut self.parent {let _=parent.send(now,vec![Envelope::Result(EnvelopeResult{route:0,call:c.call,outcome:Outcome::Error("cancelled".into())})]);}
                    }
                },
                Envelope::Cancel(c) if c.route==0 && self.recovery.as_ref().is_some_and(|r|r.detaches.iter().any(|p|p.generation==generation&&p.call.call==c.call)) => {self.recovery.as_mut().unwrap().detaches.retain(|p|p.generation!=generation||p.call.call!=c.call);},
                other=>forwarded.push(other),
            }
        }
        let (refused, got): (Vec<Envelope>, Vec<Envelope>) = forwarded.into_iter().partition(login);
        let refusals: Vec<Envelope> = refused.into_iter().filter_map(|e| match e {
            Envelope::Call(c) => Some(Envelope::Result(EnvelopeResult { route: c.route, call: c.call, outcome: Outcome::Error("invalid_request: a login terminal is the viewer's own".into()) })),
            _ => None,
        }).collect();
        if !refusals.is_empty() && let Some(parent) = &mut self.parent && let Err(error) = parent.send(now, refusals) { self.part(now, format!("refusal not sent: {error}")); }
        let accepted = self.listener.as_ref().filter(|_| ready[0].0).and_then(|Listening(listener, _)| crate::surface::pipe(listener.accept().ok()?.0).ok());
        if let Some(mut parent) = accepted {
            self.generation=self.generation.checked_add(1).expect("parent generation exhausted");
            self.relays=false;self.took=None;self.views.clear();
            if let Some(recovery)=&mut self.recovery {recovery.open=None;recovery.master=None;recovery.detaches.clear();}
            if let Some(mut before) = self.parent.take() {
                let _ = before.send(now, vec![own(&Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why: "another local connected".into(), ..Default::default() })))]);
                self.parted(now, self.generation - 1, "replaced: another local connected");
            }
            if parent.send(now, self.said.clone()).is_ok() { self.parent = Some(parent); }
        }
        got
    }

    /// The viewer's state `notice` (about its host's route, 0 on its link), as a local hears it: sent to the one
    /// connected, kept for the next in place of the one of its kind said before, recorded on the journal's link stream.
    pub(crate) fn say(&mut self, journal: &mut super::journal::Journal, now: u64, notice: &messages::api::Notify) -> std::io::Result<()> {
        let envelope = own(notice);
        self.said.retain(|e| !matches!((e, &envelope), (Envelope::Notify(a), Envelope::Notify(b)) if (a.part, a.notify) == (b.part, b.notify)));
        self.tell(journal, now, envelope)
    }

    /// Its host's link broke with the login still running (`why`): the local connected now hears its route ended; one
    /// that connects later (a reconnect through this login) finds it offline, not ended. It waits as a detached one.
    pub(crate) fn offline(&mut self, journal: &mut super::journal::Journal, now: u64, why: String) -> std::io::Result<()> {
        use messages::api::{Notify, SshEnded, notify};
        self.say(journal, now, &Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why, ..Default::default() })))?;
        self.said.pop();
        self.recovery.get_or_insert(Recovery{phase:Phase::Detaching,detaches:Vec::new(),open:None,master:None});
        Ok(())
    }

    /// Its link's round trip (`rtt`, ms; none: no estimate), said when it changes: the local shows it as the host's latency.
    pub(crate) fn timed(&mut self, journal: &mut super::journal::Journal, now: u64, rtt: Option<u32>) -> std::io::Result<()> {
        use messages::api::{Notify, SshRtt, notify};
        if rtt == self.rtt { return Ok(()) }
        self.rtt = rtt;
        self.say(journal, now, &Notify::Ssh(notify::Ssh::Rtt(SshRtt { route: 0, rtt })))
    }

    /// The viewer's question `C` to its local (`params`): its number on this link, asked of every local that connects
    /// until one answers (`step`).
    pub(crate) fn ask<C: messages::api::Call>(&mut self, journal: &mut super::journal::Journal, now: u64, params: Vec<u8>) -> std::io::Result<u64> {
        self.serial = self.serial.checked_add(1).expect("door call numbers exhausted");
        self.tell(journal, now, Envelope::Call(messages::api::EnvelopeCall { route: 0, call: self.serial, part: C::PART, command: C::ID, params }))?;
        Ok(self.serial)
    }

    fn tell(&mut self, journal: &mut super::journal::Journal, now: u64, envelope: Envelope) -> std::io::Result<()> {
        use crate::surface::Link as _;
        journal.frames("link", false, std::slice::from_ref(&envelope))?;
        if let Some(parent) = &mut self.parent && let Err(error) = parent.send(now, vec![envelope.clone()]) { self.part(now, format!("not sent: {error}")); }
        self.said.push(envelope);
        Ok(())
    }

    /// Its local's link ends (`why`, as this side saw it).
    fn part(&mut self, now: u64, why: String) {
        self.parent = None;
        self.parted(now, self.generation, &why);
    }

    /// Why local `generation`'s link ended is kept, and in a debug build written beside the capture when one is
    /// configured (`door-<pid>.log`): a launcher's stderr is its terminal's, not a log. A release build writes none.
    fn parted(&mut self, now: u64, generation: u64, why: &str) {
        let line = format!("{now} ms: local {generation} {why}");
        if cfg!(debug_assertions) && let Some(pattern) = crate::surface::pattern() {
            use std::io::Write as _;
            let path = std::path::Path::new(&pattern).with_file_name(format!("door-{}.log", std::process::id()));
            let phase = self.recovery.as_ref().map(|r| r.phase);
            let _ = std::fs::OpenOptions::new().create(true).append(true).open(path)
                .and_then(|mut file| writeln!(file, "{line} (closed {}, phase {phase:?})", self.closed));
        }
        self.parted = Some(line);
    }
}

/// A door's listener and its socket's path: the socket goes with it.
pub(super) struct Listening(std::os::unix::net::UnixListener, std::path::PathBuf);

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.1);
    }
}

/// The route of the door's link the host's envelopes are on (`hosted`). The viewer's own word to its local is on route
/// 0 (`say`, `ask`, its answers), and only that: a local takes the viewer's state, questions and calls from route 0
/// alone (parts/ssh.rs `launcher`), so nothing a host sends can be the viewer's word.
pub(crate) use crate::relay::HOSTED;

/// What the host sent, as the viewer relays it to its local: on the host's route of the door's link, whatever route
/// the host put it on.
pub(crate) fn hosted(envelope: Envelope) -> Envelope { crate::surface::routed(envelope, HOSTED) }

/// `notice` about the link's own host, on its route 0.
fn own(notice: &messages::api::Notify) -> Envelope {
    let (part, notify) = notice.id();
    Envelope::Notify(messages::api::EnvelopeNotify { route: 0, part, notify, data: notice.encoded() })
}

#[cfg(test)]
#[path = "door.test.rs"]
mod tests;
