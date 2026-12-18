//! The `git` part (5): what the app reads from git (helper/plugins/git: a key's runs, the app's own commands, and how their
//! results make its value). Each key the app opens under an object id is read through the current native Git worker
//! (its read-only allow-list, trusted Git and safe configuration), one read at a time, so
//! results apply in the order their reads started; closing or opening the object again ends its read (its answers
//! are dropped). The value goes
//! out as git.state when it changed since the last one sent for the object, and only then. A key that can change is
//! read again `PERIOD` after its last read ended (the old helper watches nothing); a commit's is read once. Over UDP
//! it sends its own root/chunks through state's Ask API; a parent rebuilds them in heard, by route and object.
#[cfg(feature = "local")]
#[path="git/native.rs"] mod native;
#[cfg(feature = "local")]
#[path="git/source.rs"] pub mod source;
#[cfg(feature="local")]
use native::{Answer as Ran, Request as Runner};
use crate::parts::Part;
#[cfg(feature = "local")]
use crate::parts::helper::Helper;
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use crate::surface::{Out, Peer};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use git::{GitKey, GitResult, GitState, Read};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use git::state::{self, Answer, Object as _, Recovery, Replica, Resend, State};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use messages::api::{self, Call, Envelope, EnvelopeNotify, Outcome, commands, notify};
use std::collections::BTreeMap;
#[cfg(feature = "local")]
use std::os::fd::RawFd;

const PART: u16 = commands::GitOpen::PART;
/// How long after a read of a key that can change the next starts: the app's own cadence for its git tabs (its files
/// loader's 2 s tick), so the host runs no more git than before, and only changes go out.
#[cfg(feature = "local")]
const PERIOD: u64 = 2_000;

/// What a host says of a repository, checked once where it enters (parts/ssh.rs `hosted_notify`; the receiver for
/// values its pieces complete): versions below pty's `POSITION`, a diff's sizes within what the apps convert to a
/// signed 64-bit size (`Int64(size)` traps past it). Err: why the host's route ends.
pub(crate) fn hosted(notify: &notify::Git) -> Result<(), String> {
    let version = |version: u64| if version < super::pty::POSITION { Ok(()) } else { Err(format!("version {version} is out of range")) };
    match notify {
        notify::Git::State(update) => hosted_update(update),
        notify::Git::Root(r) => {
            version(r.version)?;
            if r.count > <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64 { return Err("chunk count is out of range".into()) }
            Ok(())
        }
        notify::Git::Gone(g) => version(g.version),
        notify::Git::Chunk(c) => {
            if c.data.len() > state::CHUNK || c.index >= <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64 {
                return Err("chunk is out of range".into());
            }
            Ok(())
        }
        notify::Git::Hashes(_) => Ok(()),
    }
}

fn hosted_update(update: &api::GitUpdate) -> Result<(), String> {
    if update.version >= super::pty::POSITION { return Err(format!("version {} is out of range", update.version)) }
    // A commit's parents and refs within what this helper reads one with (git parse.rs `PARENTS`, `REFS`).
    let commits: Vec<&api::GitLogCommit> = match &update.state {
        Some(api::GitState::Page(page)) => page.commits.iter().collect(),
        Some(api::GitState::Commit(detail)) => vec![&detail.commit],
        _ => Vec::new(),
    };
    if commits.iter().any(|commit| commit.parents.len() > git::parse::PARENTS || commit.refs.len() > git::parse::REFS) {
        return Err("a commit has more parents or refs than any a helper reads".into())
    }
    if let Some(api::GitState::Diff(diff)) = &update.state && [diff.old_size, diff.new_size].into_iter().flatten().any(|size| size > i64::MAX as u64) {
        return Err("a diff's size is out of range".into())
    }
    Ok(())
}

/// A remote open, known before its first push (which may be lost whole). Replies follow arrivals; until acknowledged,
/// the sender resends its root, including when a later push was lost whole. Its recovery calls open (at most
/// `relay::RECOVERIES`), and the newest reply waiting for one's answer.
struct Host {
    key: GitKey,
    replica: Replica,
    paused: bool,
    pending: usize,
    queued: Option<state::Command>,
}

/// An open key: the read in flight (the results so far, and the runs it waits on by index), when the next starts
/// (none: never, a commit's key read once), the latest value and version (kept even while its transfer is paused).
#[cfg(feature = "local")]
struct Object {
    key: GitKey,
    done: Vec<GitResult>,
    waiting: Vec<Option<GitResult>>,
    next: Option<(u64, u64)>,
    version: u64,
    sent: Option<(Option<GitState>, Option<String>)>,
    pieces: State,
    resend: Resend,
    paused: bool,
}

#[cfg(feature = "local")]
impl Object {
    fn send(&mut self, piece: state::Notify, now: u64, out: &mut Out) {
        out.timing.resend(&mut self.resend);
        self.resend.sent(&piece, now);
        out.notify(0, &api::Notify::Git(git::carry(piece)));
    }
}

#[cfg_attr(not(feature = "local"), derive(Default))]
pub struct Git {
    #[cfg(feature = "local")]
    helper: Helper,
    #[cfg(feature="local")]
    native:native::Native,
    #[cfg(feature="local")]
    closing:bool,
    #[cfg(feature="local")]
    closed:bool,
    #[cfg(feature = "local")]
    objects: BTreeMap<u32, Object>,
    /// The instance's calls in flight: the object and the run each is for.
    #[cfg(feature = "local")]
    calls: BTreeMap<u64, (u32, usize)>,
    hosts: BTreeMap<(u64, u32), Host>,
    requests: BTreeMap<u64, (u64, u32)>,
    /// The greatest transport version used; a reopened object starts beyond all its old packets, without tombstones.
    #[cfg(feature = "local")]
    version: u64,
}

#[cfg(feature = "local")]
impl Git {
    pub fn new(helper: Helper) -> std::io::Result<Git> {
        Self::with(helper,std::sync::Arc::new(source::Native))
    }

    pub fn with(helper: Helper, source: std::sync::Arc<dyn source::Io>) -> std::io::Result<Git> {
        let id=helper.native().borrow_mut().source();
        let native=native::Native::new(helper.tape(),format!("git/{id}"),helper.access(),source)?;
        Ok(Git { helper, native, closing:false, closed:false, objects: BTreeMap::new(), calls: BTreeMap::new(), hosts: BTreeMap::new(), requests: BTreeMap::new(), version: 0 })
    }

    /// Finish a read. UDP holds the same key/update in state's Ask mode; other links keep their whole notification.
    fn finish(&mut self, id: u32, value: Option<(Option<GitState>, Option<String>)>, now: u64, out: &mut Out) {
        let Some(o) = self.objects.get_mut(&id) else { return };
        let kept = value.as_ref().is_some_and(|(state, _)| state.is_some()) && git::fixed(&o.key.item);
        o.waiting.clear();
        (o.done, o.next) = (Vec::new(), (!kept).then_some((now, PERIOD)));
        if let Some(value) = value.filter(|value| o.sent.as_ref() != Some(value)) {
            o.version += 1;
            let (state, error) = value.clone();
            let update = api::GitUpdate { object: id, version: o.version, state, error };
            o.sent = Some(value);
            if out.peer == Peer::Udp {
                let pieces = o.pieces.send(id, &git::GitValue { key: o.key.clone(), update }.encoded(), Recovery::Ask);
                self.version = self.version.max(o.pieces.version());
                if !o.paused {
                    discard(id, out);
                    for piece in pieces { o.send(piece, now, out) }
                }
            } else if !o.paused {
                out.notify(0, &api::Notify::Git(notify::Git::State(update)));
            }
        }
    }

    /// State's commands, carried only by git. A read not finished yet has no pieces; its later push will answer it.
    fn sync(&mut self, command: state::Command, now: u64, out: &mut Out) {
        let id = command.object();
        if matches!(command, state::Command::Cancel(_)) {
            if let Some(o) = self.objects.get_mut(&id) { o.paused = true; o.resend = Resend::default(); }
            discard(id, out);
            return;
        }
        let Some(o) = self.objects.get_mut(&id) else {
            self.version += 1;
            out.notify(0, &api::Notify::Git(notify::Git::Gone(api::StateGone { object: id, version: self.version })));
            return;
        };
        o.paused = false;
        let Some((value, error)) = &o.sent else { return };
        if out.peer != Peer::Udp {
            out.notify(0, &api::Notify::Git(notify::Git::State(api::GitUpdate { object: id, version: o.version, state: value.clone(), error: error.clone() })));
            return;
        }
        out.timing.resend(&mut o.resend);
        if !o.resend.heard(&command, now) { return }
        match o.pieces.answer(&command) {
            Answer::Reply(piece) => o.send(piece, now, out),
            Answer::Stream(runs) => {
                discard(id, out);
                if !runs.is_empty() {
                    for piece in o.pieces.push(id, &runs) { o.send(piece, now, out) }
                }
            }
        }
    }

    fn command(&mut self, command: u16, params: &[u8], now: u64, out: &mut Out) -> Result<(), String> {
        let unread = || format!("git command {command}: its params do not read");
        match command {
            commands::GitOpen::ID => {
                let p = api::GitOpenParams::decode(params).ok_or_else(unread)?;
                let root = std::str::from_utf8(&p.key.root).ok().filter(|root| root.starts_with('/') && !root.contains('\0'));
                if root.is_none() || git::runs(&p.key.item, u64::MAX).is_none() {
                    return Err(format!("git object {}: its key names nothing git may be asked about", p.object));
                }
                self.close(p.object);
                discard(p.object, out);
                let object = Object { key: p.key, done: Vec::new(), waiting: Vec::new(), next: Some((now, 0)), version: 0, sent: None, pieces: State::new(self.version, &[]), resend: Resend::default(), paused: false };
                self.objects.insert(p.object, object);
            }
            commands::GitClose::ID => {
                let p = api::GitCloseParams::decode(params).ok_or_else(unread)?;
                self.close(p.object).ok_or_else(|| format!("git object {} is not open", p.object))?;
                discard(p.object, out);
            }
            _ => {
                let Some(api::Command::Git(c)) = api::Command::read(PART, command, params) else { return Err(unread()) };
                let c = git::requested(c).map_err(|_| format!("git command {command} is not served"))?;
                self.sync(c, now, out);
            }
        }
        Ok(())
    }

    /// Frees the object.
    fn close(&mut self, object: u32) -> Option<Object> {
        self.stop(object);
        self.objects.remove(&object)
    }

    /// Ends the object's reads in the engine.
    fn stop(&mut self, object: u32) {
        self.calls.retain(|call, (o, _)| {
            if *o != object { return true }
            self.native.cancel(*call);
            false
        });
    }

    /// The folders a status of `root` leaves out (upstream 0.1.10 GitQueries.unscanned): only on the Mac's own local
    /// helper, where reading them raises macOS's consent prompt; over SSH nothing can prompt.
    fn unscanned(&self, root: &str) -> Vec<String> {
        if !cfg!(target_os = "macos") || self.helper.remote() {
            return Vec::new();
        }
        self.helper.home().to_str().map_or_else(Vec::new, |home| git::unscanned(root, home))
    }

    /// The read's next step for `object`: its runs, its value (sent when it changed), or nothing now.
    fn advance(&mut self, id: u32, now: u64, out: &mut Out) -> std::io::Result<()> {
        let unscanned = self.objects.get(&id).filter(|o| matches!(o.key.item, api::GitItem::Status))
            .and_then(|o| std::str::from_utf8(&o.key.root).ok()).map_or_else(Vec::new, |root| self.unscanned(root));
        let o = self.objects.get_mut(&id).expect("an object just named");
        let root = std::str::from_utf8(&o.key.root).expect("git.open took a UTF-8 root");
        if matches!(o.key.item, api::GitItem::Branch) {
            o.waiting = vec![None];
            self.calls.insert(self.native.run(Runner::Branch(root.into())), (id, 0));
            return Ok(());
        }
        let next = if matches!(o.key.item, api::GitItem::Repository) { self.native.repository(std::path::Path::new(root), &o.done) } else { git::read_in(&o.key.item, &o.done, &unscanned) };
        let (root, runs) = match next {
            Read::Run(runs) => (root.to_string(), runs),
            Read::At(root, runs) => (root, runs),
            Read::Done(state) => { self.finish(id, Some((state, None)), now, out); return Ok(()) }
            Read::Again => { self.finish(id, None, now, out); return Ok(()) }
        };
        o.waiting = vec![None; runs.len()];
        for (index, (args, limit)) in runs.into_iter().enumerate() {
            self.calls.insert(self.native.run(Runner::Run { path: (&root).into(), args, limit }), (id, index));
        }
        Ok(())
    }

    /// An answer of the instance's: a run's result, or why it did not run.
    fn answered(&mut self, event: native::Event, now: u64, out: &mut Out) -> std::io::Result<()> {
        let native::Event{call,result}=event;
        let Some((id, index)) = self.calls.remove(&call) else { return Ok(()) };
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => {
                // A run helper/plugins/git made that the executor refused (`invalid_request`: an InvalidInput error, as
                // a spawn's EINVAL) is that key's failure, said, never this helper's end.
                if error.code == "invalid_request" { note!("dispatch-helper: the Git executor refused a run: {}", error.message); }
                // Busy: many git runs waiting on the host; not an answer about the key, so it is read again later.
                let value = (error.code != "busy").then_some((Some(GitState::Failure(api::GitFailure {
                    kind: api::GitFailureKind::FAILED, message: error.message, code: Some(error.code.into()),
                })), None));
                self.stop(id);
                self.finish(id, value, now, out);
                return Ok(());
            }
        };
        let Some(o) = self.objects.get_mut(&id) else { return Ok(()) };
        match answer {
            Ran::Branch(branch) => self.finish(id, Some((Some(GitState::Branch(api::GitStateBranch { branch })), None)), now, out),
            Ran::Run(git) => {
                o.waiting[index] = Some(GitResult { status: git.status as i32, output: git.output, truncated: git.truncated });
                if o.waiting.iter().all(Option::is_some) {
                    let ran = std::mem::take(&mut o.waiting);
                    o.done.extend(ran.into_iter().flatten());
                    self.advance(id, now, out)?;
                }
            }
        }
        Ok(())
    }
}

/// Only this object's queued pieces are superseded or cancelled; other git objects and other parts keep their turn.
#[cfg(feature = "local")]
fn discard(object: u32, out: &mut Out) {
    out.envelopes.retain(|e| {
        let Envelope::Notify(n) = e else { return true };
        if n.part != PART { return true }
        let Some(api::Notify::Git(n)) = api::Notify::read(n.part, n.notify, &n.data) else { return true };
        !git::carried(n).is_ok_and(|n| n.object() == object)
    });
}

impl Part for Git {
    #[cfg(feature = "local")]
    fn objects(&self) -> usize { self.objects.len() }
    #[cfg(feature = "local")]
    fn new_object(&self, command: u16, params: &[u8]) -> bool {
        command == commands::GitOpen::ID && api::GitOpenParams::decode(params)
            .is_some_and(|p| !self.objects.contains_key(&p.object))
    }
    #[cfg(feature = "local")]
    fn clock(&mut self, _now: u64) -> Option<u64> { None }
    fn id(&self) -> u16 {
        PART
    }

    #[cfg(feature = "local")]
    fn reduce(&mut self, _call: u64, removed: &[String], _phase: super::Reduction, _now: u64, out: &mut Out) -> std::io::Result<bool> {
        if removed.iter().any(|c| c == api::permission_capability_names::GIT_READ) {
            let ids: Vec<u32> = self.objects.keys().copied().collect();
            for id in ids {
                self.close(id);
                discard(id, out);
            }
        }
        Ok(true)
    }

    #[cfg(feature = "local")]
    fn call(&mut self, call: u64, command: u16, params: &[u8], now: u64, out: &mut Out) {
        let outcome = self.command(command, params, now, out).map_or_else(Outcome::Error, |()| Outcome::Ok(Vec::new()));
        out.result(0, call, outcome);
    }

    /// Observe remote opens before the host transport takes them (git is registered first): even the first push may
    /// be lost whole. Closing drops its replica.
    fn relay(&mut self, envelope: Envelope, _now: u64, _out: &mut Out) -> Option<Envelope> {
        if let Envelope::Call(c) = &envelope && c.route != 0 && c.part == PART {
            let change = match api::Command::read(PART, c.command, &c.params) {
                Some(api::Command::Git(api::command::Git::Open(p))) => Some((p.object, Some(p.key))),
                Some(api::Command::Git(api::command::Git::Close(p))) => Some((p.object, None)),
                Some(api::Command::Git(command)) => {
                    if let Ok(command) = git::requested(command) {
                        let id = (c.route, command.object());
                        if let Some(h) = self.hosts.get_mut(&id) {
                            if matches!(command, state::Command::Cancel(_)) {
                                h.paused = true;
                                (h.pending, h.queued) = (0, None);
                                self.requests.retain(|_, target| *target != id);
                            } else {
                                h.paused = false;
                            }
                        }
                    }
                    None
                }
                _ => None,
            };
            if let Some((object, key)) = change {
                let id = (c.route, object);
                self.hosts.remove(&id);
                self.requests.retain(|_, target| *target != id);
                if let Some(key) = key {
                    self.hosts.insert(id, Host { key, replica: Replica::default(), paused: false, pending: 0, queued: None });
                }
            }
        }
        Some(envelope)
    }

    fn heard(&mut self, route: u64, envelope: Envelope, _now: u64, out: &mut Out) -> Vec<Envelope> {
        if let Envelope::Result(r) = &envelope {
            if let Some(id) = self.requests.remove(&r.call) {
                assert_eq!(route, id.0, "a git recovery result came on its host's route");
                if !matches!(r.outcome, Outcome::Ok(_)) {
                    self.hosts.remove(&id);
                    self.requests.retain(|_, target| *target != id);
                } else if let Some(h) = self.hosts.get_mut(&id) {
                    h.pending = h.pending.saturating_sub(1);
                    if let Some(command) = h.queued.take() {
                        let command = git::request(command);
                        let call = out.call(route, PART, command.id().1, command.encoded());
                        h.pending += 1;
                        self.requests.insert(call, id);
                    }
                }
            }
            return Vec::new();
        }
        let Envelope::Notify(n) = &envelope else { return vec![envelope] };
        let Some(api::Notify::Git(value)) = api::Notify::read(n.part, n.notify, &n.data) else { return vec![envelope] };
        let piece = match git::carried(value) {
            Ok(piece) => piece,
            Err(notify::Git::State(value)) => {
                if let Some(h) = self.hosts.get_mut(&(route, value.object)) {
                    if h.paused { return Vec::new() }
                }
                return vec![envelope];
            }
            Err(_) => return vec![envelope],
        };
        let object = piece.object();
        let Some(h) = self.hosts.get_mut(&(route, object)) else { return Vec::new() };
        if h.paused { return Vec::new() }
        let complete = h.replica.apply(piece);
        if let Some(command) = h.replica.reply(object) {
            if h.pending >= crate::relay::RECOVERIES { h.queued = Some(command); } else {
                let command = git::request(command);
                let call = out.call(route, PART, command.id().1, command.encoded());
                h.pending += 1;
                self.requests.insert(call, (route, object));
            }
        }
        if !complete { return Vec::new() }
        // A host's word: bytes its root vouches for that are no value of this part are shown to nobody (never a panic
        // of this helper: its local panes and its other hosts are on it).
        let Some(value) = git::GitValue::decode(&h.replica.state().expect("a completed git replica has its value").bytes()) else { return Vec::new() };
        if value.update.object != object { return Vec::new() }
        if value.key != h.key { return Vec::new() }
        if let Err(why) = hosted_update(&value.update) { out.fault(route, format!("the host's git state: {why}")); return Vec::new() }
        let value = api::Notify::Git(notify::Git::State(value.update));
        let (part, notify) = value.id();
        vec![Envelope::Notify(EnvelopeNotify { route, part, notify, data: value.encoded() })]
    }

    #[cfg(feature = "local")]
    fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)>{ self.native.descriptor().into_iter().map(|(fd,write)|(fd,true,write)).collect() }

    #[cfg(feature = "local")]
    fn deadline(&self, now: u64) -> Option<u64> {
        if self.closing{return None}
        self.objects.values().filter(|o| o.waiting.is_empty()).filter_map(|o| o.next.map(|next| self.helper.timing().after(next)))
            .chain(self.native.pending().then_some(now)).chain(self.objects.values().filter(|o| !o.paused).filter_map(|o| o.resend.deadline())).min()
    }

    /// The instance's answers, then the reads that are due.
    #[cfg(feature = "local")]
    fn step(&mut self, now: u64, _ready: &[(bool, bool)], out: &mut Out) -> std::io::Result<()> {
        if self.closing{return Ok(())}
        for o in self.objects.values_mut() { self.helper.timing().resend(&mut o.resend) }
        for event in self.native.drain()? {
            self.answered(event, now, out)?;
        }
        let due: Vec<u32> = self.objects.iter().filter(|(_, o)| o.waiting.is_empty() && o.next.is_some_and(|next| self.helper.timing().after(next) <= now)).map(|(id, _)| *id).collect();
        for id in due {
            self.objects.get_mut(&id).expect("an object just listed").next = None;
            self.advance(id, now, out)?;
        }
        for (&id, o) in &mut self.objects {
            if !o.paused && o.resend.poll(now) { o.send(o.pieces.announce(id), now, out) }
        }
        Ok(())
    }

    #[cfg(feature="local")]
    fn close(&mut self,_reason:crate::parts::Close,_now:u64,_out:&mut Out)->std::io::Result<bool>{
        self.closing=true;self.calls.clear();let result=self.native.close();self.closed=!matches!(&result,Ok(false));result
    }

    /// A host's replicas and the calls asked on its route end with it.
    fn route_ended(&mut self, route: u64) {
        self.hosts.retain(|(r, _), _| *r != route);
        self.requests.retain(|_, (r, _)| *r != route);
    }

    /// The link ended after the worker's accepted effects and destructors finished.
    fn end(&mut self, _now: u64) {
        #[cfg(feature = "local")]
        for call in std::mem::take(&mut self.calls).into_keys() {
            self.native.cancel(call);
        }
        #[cfg(feature = "local")]
        self.objects.clear();
        self.hosts.clear();
        self.requests.clear();
    }
}

#[cfg(all(test, feature = "local"))]
#[path = "git.test.rs"]
mod tests;
