//! Current generated mux commands over the shared native model; remote state recovery stays transport independent.
use crate::{parts::Part,surface::{Out,Peer}};
use messages::api::{self,Call,Envelope,EnvelopeNotify,MuxKey,Outcome,commands,notify};
use state::{Answer,Object as _,Recovery,Replica,Resend};
use std::collections::{BTreeMap,BTreeSet};
#[cfg(feature="local")]
use crate::parts::helper::Helper;
const PART:u16=commands::MuxOpen::PART;
pub const SAMPLE:u64=350;

/// The largest pane or layout a host's tree may describe, columns and rows (tmux's own bound).
const PANE: u16 = 10_000;
/// The longest working directory a pane is told with, bytes (the wire's `MuxPane.directory` bound, which a reader of
/// the tree refuses past); a longer one is told as unknown, never cut.
pub(crate) const DIRECTORY: usize = 4096;

/// What a host says of its multiplexers, checked once where it enters (parts/ssh.rs `hosted_notify`; the receiver,
/// which knows the backend a tree is of, for every tree): versions below pty's `POSITION`, backend ids unique; in a
/// tree, every session, window and pane id unique and none the backend's own, sizes within `PANE`, and a window's
/// layouts naming only its own panes. The Mac app relies on it (Mux.swift, HelperWorkspace.swift: a repeated id
/// crashes it, a window under its own backend's id hangs it). Err: why the host's route ends.
pub(crate) fn hosted(notify: &notify::Mux) -> Result<(), String> {
    let version = |version: u64| if version < super::pty::POSITION { Ok(()) } else { Err(format!("version {version} is out of range")) };
    match notify {
        notify::Mux::Tree(v) => { version(v.version)?; hosted_tree(&v.tree, None) }
        notify::Mux::Backends(v) => {
            version(v.version)?;
            let mut ids = BTreeSet::new();
            if v.backends.backends.iter().any(|backend| !ids.insert(backend.id)) { return Err("a backend id repeats".into()) }
            Ok(())
        }
        notify::Mux::Root(r) => {
            version(r.version)?;
            if r.count > <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64 { return Err("chunk count is out of range".into()) }
            Ok(())
        }
        notify::Mux::Gone(g) => version(g.version),
        notify::Mux::Chunk(c) => {
            if c.data.len() > state::CHUNK || c.index >= <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64 {
                return Err("chunk is out of range".into());
            }
            Ok(())
        }
        notify::Mux::Hashes(_) => Ok(()),
    }
}

/// A tree's ids and sizes (`hosted`), the tree of `backend` when known.
fn hosted_tree(tree: &api::MuxTree, backend: Option<u16>) -> Result<(), String> {
    let mut ids: BTreeSet<u16> = backend.into_iter().collect();
    let windows: Vec<&api::MuxWindow> = tree.sessions.iter().flat_map(|session| &session.windows).chain(&tree.detached).collect();
    let nodes = tree.sessions.iter().map(|session| session.id).chain(windows.iter().map(|window| window.id))
        .chain(windows.iter().flat_map(|window| window.panes.iter().map(|pane| pane.id)));
    for id in nodes { if !ids.insert(id) { return Err(format!("node id {id} repeats")) } }
    for window in windows {
        if window.panes.iter().any(|pane| pane.cols > PANE || pane.rows > PANE) { return Err("a pane is larger than any terminal".into()) }
        let panes: BTreeSet<u16> = window.panes.iter().map(|pane| pane.id).collect();
        for layout in [&window.layout, &window.visible].into_iter().flatten() { arrangement(layout, &panes)? }
    }
    Ok(())
}

/// A layout within `PANE` that names only `panes` (its window's), each split with children.
fn arrangement(layout: &api::MuxLayout, panes: &BTreeSet<u16>) -> Result<(), String> {
    if layout.cols > PANE || layout.rows > PANE || layout.x > PANE || layout.y > PANE { return Err("a layout is larger than any terminal".into()) }
    match &layout.cell {
        api::MuxCell::Pane(pane) if !panes.contains(&pane.id) => Err(format!("a layout names pane {} of another window", pane.id)),
        api::MuxCell::Split(split) if split.children.is_empty() => Err("a layout split has no children".into()),
        api::MuxCell::Split(split) => split.children.iter().try_for_each(|child| arrangement(child, panes)),
        _ => Ok(()),
    }
}
#[cfg(feature="local")]
pub(crate) struct Client { pub source:u64,pub login:std::cell::Cell<Option<u16>>, viewer:Option<u16> }
#[cfg(feature="local")]
impl Client {
    pub fn new(helper:&Helper)->std::rc::Rc<Self>{
        let owner=helper.native();let mut native=owner.borrow_mut();let source=native.source();
        // Spec "Server over server": clients use the helper at once, each with its own login. A new one takes only a login
        // whose client ended (a reconnect; `Mux::end` leaves it), never one still in use.
        let login=native.adopt(source);
        std::rc::Rc::new(Self{source,login:std::cell::Cell::new(login),viewer:None})
    }
    /// A stock-mosh view borrows one login without taking its lifecycle or another client's controllers.
    pub(crate) fn viewing(helper:&Helper,pane:u16)->std::rc::Rc<Self>{
        std::rc::Rc::new(Self{source:helper.native().borrow_mut().source(),login:std::cell::Cell::new(None),viewer:Some(pane)})
    }
    pub fn terminal(&self,native:&crate::native::Native)->Option<u16>{
        if let Some(pane)=self.viewer{return native.panes.contains_key(&pane).then_some(pane)}
        let pane=native.login(self.source)?;
        (self.login.get()==Some(pane)&&native.panes.get(&pane).is_some_and(|p|p.owned()&&p.ended.is_none())).then_some(pane)
    }
    pub(crate) fn permits(&self,helper:&Helper,kind:api::MuxKind)->bool{
        let capability=match kind{api::MuxKind::TMUX=>api::permission_capability_names::TMUX_PANE,api::MuxKind::HERDR=>api::permission_capability_names::HERDR_RPC,_=>return false};
        crate::parts::permission::permits(&helper.policy(),capability)
    }
    pub fn allows(&self,helper:&Helper,native:&crate::native::Native,node:u16)->bool{
        if helper.policy().borrow().is_none(){return true}
        let login=self.terminal(native);
        if login==Some(node){return true}
        if native.tmux.backend(node,&native.model).is_some(){return self.permits(helper,api::MuxKind::TMUX)||login.is_some_and(|pane|native.tmux.owns(pane,node,&native.model))}
        if native.herdr.as_ref().is_some_and(|h|h.backend(node,&native.model).is_some()){return self.permits(helper,api::MuxKind::HERDR)}
        crate::parts::permission::permits(&helper.policy(),api::permission_capability_names::SHELL_LIFECYCLE)&&native.model.node(node).is_some()
    }
    pub fn find(&self,native:&crate::native::Native,key:&str)->Option<u16>{
        let pane=self.terminal(native)?;let client=native.tmux.client(pane)?;
        (native.tmux.owns(pane,client.backend,&native.model)&&native.tmux.key(client.backend).as_deref()==Some(key)).then_some(client.backend)
    }
    pub fn owns(&self,helper:&Helper,pane:u16)->bool{self.viewer==Some(pane)&&helper.native().borrow().panes.contains_key(&pane)||self.login.get()==Some(pane)&&helper.native().borrow().login(self.source)==Some(pane)}
}
/// What the app opened under an object id: the backend it is the tree of (none: the backends), its version and the
/// value sent last.
#[cfg(feature = "local")]
struct State {
    terminal:bool,
    backend: Option<u16>,
    pane: Option<u16>,
    version: u64,
    value: Option<Value>,
    pieces: state::State,
    resend: Resend,
    paused: bool,
    /// Its backend is lost (a tmux backend whose control clients were cut off, or ended with nothing left): the receiver
    /// was told it is gone after the last tree it showed, until a client runs again and its tree is sent anew.
    gone: bool,
    retired: bool,
    /// `busy.omitted` in its open: its panes' `busy` is left out (`quiet`).
    unjudged: bool,
}

#[cfg(feature = "local")]
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Backends(api::MuxBackends),
    Tree(api::MuxTree),
}

struct Host {
    key: MuxKey,
    replica: Replica,
    paused: bool,
    /// Its recovery calls open on the link, and the newest reply waiting for one to be answered.
    pending: usize,
    queued: Option<state::Command>,
    #[cfg(feature="local")]
    value:Option<(u64,Value)>,
}

/// Remote mux values and their recovery, also for the CLI's direct host route.
#[derive(Default)]
pub(crate) struct Receiver {
    hosts: BTreeMap<(u64, u32), Host>,
    requests: BTreeMap<u64, (u64, u32)>,
    /// Routes whose host sent a tree no correct helper sends (`hosted`), with why: the part ends them.
    pub(crate) faults: Vec<(u64, String)>,
}

impl Receiver {
    #[cfg(feature="local")]
    fn tmux(&self,route:u64,backend:u16,key:&str)->bool{
        self.hosts.iter().any(|((r,_),host)|*r==route&&!host.paused&&matches!((&host.key,&host.value),(MuxKey::Backends,Some((_,Value::Backends(value)))) if value.backends.iter().any(|b|b.id==backend&&b.kind==api::MuxKind::TMUX&&b.target.as_deref()==Some(key))))
    }
    /// Track remote opens before the host transport takes them; even the first push may be lost whole.
    pub(crate) fn relay(&mut self, envelope: Envelope) -> Option<Envelope> {
        if let Envelope::Call(c) = &envelope && c.part == PART {
            // Recovery queued before close/cancel/reopen is no longer this receiver's call.
            if c.call >= crate::relay::RESERVED && !self.requests.contains_key(&c.call) { return None; }
            let route = c.route;
            let change = match api::Command::read(PART, c.command, &c.params) {
                Some(api::Command::Mux(api::command::Mux::Open(p))) => Some((p.object, Some(p.key))),
                Some(api::Command::Mux(api::command::Mux::Close(p))) => Some((p.object, None)),
                Some(api::Command::Mux(c)) => {
                    if let Ok(c) = requested(c) {
                        let id = (route, c.object());
                        if let Some(h) = self.hosts.get_mut(&id) {
                            h.paused = matches!(c, state::Command::Cancel(_));
                            if h.paused { self.requests.retain(|_, target| *target != id); (h.pending, h.queued) = (0, None); }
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
                if let Some(key) = key { self.hosts.insert(id, Host { key, replica: Replica::default(), paused: false, pending: 0, queued: None, #[cfg(feature="local")] value:None }); }
            }
        }
        Some(envelope)
    }

    pub(crate) fn heard(&mut self, route: u64, envelope: Envelope, mut call: impl FnMut(u64, u16, Vec<u8>) -> u64) -> Vec<Envelope> {
        if let Envelope::Result(r) = &envelope {
            if let Some(id) = self.requests.remove(&r.call) {
                assert_eq!(route, id.0, "a mux recovery result came on its host's route");
                if !matches!(r.outcome, Outcome::Ok(_)) {
                    self.hosts.remove(&id);
                    self.requests.retain(|_, target| *target != id);
                } else if let Some(h) = self.hosts.get_mut(&id) {
                    // Answered: the newest reply that waited goes now.
                    h.pending = h.pending.saturating_sub(1);
                    if let Some(command) = h.queued.take() {
                        let command = request(command);
                        let call = call(route, command.id().1, command.encoded());
                        h.pending += 1;
                        self.requests.insert(call, id);
                    }
                }
                return Vec::new();
            }
            return vec![envelope];
        }
        let Envelope::Notify(n) = &envelope else { return vec![envelope] };
        let Some(api::Notify::Mux(value)) = api::Notify::read(n.part, n.notify, &n.data) else { return vec![envelope] };
        let piece = match carried(value) {
            Ok(piece) => piece,
            Err(notify::Mux::Backends(v)) => {
                if self.hosts.get(&(route, v.object)).is_some_and(|h| h.paused) { return Vec::new(); }
                return vec![envelope];
            }
            Err(notify::Mux::Tree(v)) => {
                if self.hosts.get(&(route, v.object)).is_some_and(|h| h.paused) { return Vec::new(); }
                if let Some(MuxKey::Backend(b)) = self.hosts.get(&(route, v.object)).map(|h| &h.key) && let Err(why) = hosted_tree(&v.tree, Some(b.id)) {
                    self.faults.push((route, format!("the host's mux tree: {why}")));
                    return Vec::new();
                }
                return vec![envelope];
            }
            Err(_) => return vec![envelope],
        };
        let (object, gone) = (piece.object(), matches!(piece, state::Notify::Gone(_)));
        let Some(h) = self.hosts.get_mut(&(route, object)) else { return Vec::new() };
        if h.paused { return Vec::new(); }
        let was = h.replica.gone();
        let complete = h.replica.apply(piece);
        if let Some(command) = h.replica.reply(object) {
            // At most `RECOVERIES` open: past them a newer reply waits for an answer, replacing one waiting.
            if h.pending >= crate::relay::RECOVERIES { h.queued = Some(command); } else {
                let command = request(command);
                let call = call(route, command.id().1, command.encoded());
                h.pending += 1;
                self.requests.insert(call, (route, object));
            }
        }
        if gone && !was && h.replica.gone() { return vec![envelope]; }
        if !complete { return Vec::new(); }
        // A host's word: bytes its root vouches for that are no value of this part are shown to nobody (never a panic
        // of this helper: its local panes and its other hosts are on it).
        let Some(value) = api::MuxValue::decode(&h.replica.state().expect("a completed mux replica has its value").bytes()) else { return Vec::new() };
        if value.key != h.key { return Vec::new(); }
        let Some(value) = whole(value.update) else { return Vec::new() };
        let id = match &value { notify::Mux::Backends(v) => v.object, notify::Mux::Tree(v) => v.object, _ => unreachable!() };
        if id != object { return Vec::new() }
        let backend = match &h.key { MuxKey::Backend(b) => Some(b.id), _ => None };
        let checked = hosted(&value).and_then(|()| match &value { notify::Mux::Tree(v) => hosted_tree(&v.tree, backend), _ => Ok(()) });
        if let Err(why) = checked {
            self.faults.push((route, format!("the host's mux value: {why}")));
            return Vec::new();
        }
        let value = api::Notify::Mux(value);
        let (part, notify) = value.id();
        vec![Envelope::Notify(EnvelopeNotify { route, part, notify, data: value.encoded() })]
    }

}

/// The app's whole value, unchanged by its host's transport. Unknown future updates are skipped.
fn whole(update: api::MuxUpdate) -> Option<notify::Mux> {
    match update {
        api::MuxUpdate::Backends(v) => Some(notify::Mux::Backends(v.value)),
        api::MuxUpdate::Tree(v) => Some(notify::Mux::Tree(v.value)),
        api::MuxUpdate::Unknown(..) => None,
    }
}

#[cfg(any(feature = "local", test))]
fn carry(value: state::Notify) -> notify::Mux {
    match value {
        state::Notify::Root(v) => notify::Mux::Root(v), state::Notify::Chunk(v) => notify::Mux::Chunk(v),
        state::Notify::Gone(v) => notify::Mux::Gone(v), state::Notify::Hashes(v) => notify::Mux::Hashes(v),
    }
}

fn carried(value: notify::Mux) -> Result<state::Notify, notify::Mux> {
    Ok(match value {
        notify::Mux::Root(v) => state::Notify::Root(v), notify::Mux::Chunk(v) => state::Notify::Chunk(v),
        notify::Mux::Gone(v) => state::Notify::Gone(v), notify::Mux::Hashes(v) => state::Notify::Hashes(v),
        other => return Err(other),
    })
}

fn request(value: state::Command) -> api::Command {
    api::Command::Mux(match value {
        state::Command::Have(v) => api::command::Mux::Have(v), state::Command::GetHashes(v) => api::command::Mux::GetHashes(v),
        state::Command::Cancel(v) => api::command::Mux::Cancel(v),
    })
}

fn requested(value: api::command::Mux) -> Result<state::Command, api::command::Mux> {
    Ok(match value {
        api::command::Mux::Have(v) => state::Command::Have(v), api::command::Mux::GetHashes(v) => state::Command::GetHashes(v),
        api::command::Mux::Cancel(v) => state::Command::Cancel(v),
        other => return Err(other),
    })
}

#[cfg(feature = "local")]
fn discard(object: u32, out: &mut Out) {
    out.envelopes.retain(|e| {
        let Envelope::Notify(n) = e else { return true };
        if n.part != PART { return true; }
        let Some(api::Notify::Mux(n)) = api::Notify::read(n.part, n.notify, &n.data) else { return true };
        !carried(n).is_ok_and(|n| n.object() == object)
    });
}

#[cfg(feature = "local")]
impl State {
    fn new(backend: Option<u16>, version: u64) -> State {
        State { terminal:false,backend, pane: None, version: 0, value: None, pieces: state::State::new(version, &[]), resend: Resend::default(), paused: false, gone: false, retired:false, unjudged:false }
    }

    fn update(&self, object: u32) -> api::MuxValue {
        let version = self.version;
        let update = match self.value.as_ref().expect("a published mux state has its value").clone() {
            Value::Backends(backends) => api::MuxUpdate::Backends(api::MuxUpdateBackends { value: api::MuxBackendsState { object, version, backends } }),
            Value::Tree(tree) => api::MuxUpdate::Tree(api::MuxUpdateTree { value: api::MuxTreeState { object, version, tree } }),
        };
        let key = self.pane.map_or_else(||self.backend.map_or(MuxKey::Backends, |id| MuxKey::Backend(api::MuxKeyBackend { id })),|id|MuxKey::Pane(api::MuxKeyPane{id}));
        api::MuxValue { key, update }
    }

    fn publish(&mut self, object: u32, value: Value, now: u64, out: &mut Out) {
        self.version += 1;
        (self.value, self.gone) = (Some(value), false);
        let value = self.update(object);
        if out.peer == Peer::Udp {
            let pieces = self.pieces.send(object, &value.encoded(), Recovery::Ask);
            if !self.paused {
                discard(object, out);
                for piece in pieces { self.send(piece, now, out); }
            }
        } else if !self.paused {
            self.tell(&api::Notify::Mux(whole(value.update).expect("a local mux update is known")), out);
        }
    }

    fn observe(&mut self, object:u32, value:Value, gone:bool, retired:bool, now:u64, out:&mut Out) {
        if gone&&self.gone&&(!retired||self.retired){return}
        if self.value.as_ref()!=Some(&value){self.publish(object,value,now,out);}
        if gone{self.vanish(object,now,out);}
        self.retired=retired;
    }

    /// Its backend went offline: gone (StateGone), past every version sent, so its next value is newer than the gone. It
    /// follows what was already queued (the last tree, published in the same pass), never takes it back.
    fn vanish(&mut self, object: u32, now: u64, out: &mut Out) {
        self.version = self.version.max(self.pieces.version()) + 1;
        (self.value, self.gone, self.pieces) = (None, true, state::State::new(self.version, &[]));
        if self.paused { return }
        let gone = self.head(object);
        if out.peer == Peer::Udp { self.send(gone, now, out) } else { self.tell(&api::Notify::Mux(carry(gone)), out) }
    }

    /// What it is at, without its value: its root, or that it is gone.
    fn head(&self, object: u32) -> state::Notify {
        if self.gone { state::Notify::Gone(api::StateGone { object, version: self.version }) } else { self.pieces.announce(object) }
    }

    /// Answers what the receiver sent about it (a recovery request; the ack, over UDP).
    fn sync(&mut self, id: u32, c: state::Command, now: u64, out: &mut Out) {
        if matches!(c,state::Command::Cancel(_)){self.paused=true;discard(id,out);return}
        self.paused=false;
        if out.peer!=Peer::Udp {if self.value.is_some(){out.notify(0,&api::Notify::Mux(whole(self.update(id).update).expect("known mux value")));}else if self.gone{out.notify(0,&api::Notify::Mux(carry(self.head(id))));}return}
        out.timing.resend(&mut self.resend);if !self.resend.heard(&c,now){return}
        // Gone: a have-set holding no root is its ack (nothing goes back); any other request gets the gone again.
        if self.gone{if !matches!(&c,state::Command::Have(h) if h.root.is_empty()){let piece=self.head(id);self.send(piece,now,out)}return}
        match self.pieces.answer(&c){Answer::Reply(piece)=>self.send(piece,now,out),Answer::Stream(runs)=>{discard(id,out);if !runs.is_empty(){for piece in self.pieces.push(id,&runs){self.send(piece,now,out)}}}}
    }

    /// Sends its head (root or gone) again once its resend is due, a wait later each time until acknowledged.
    fn poll(&mut self, id: u32, now: u64, out: &mut Out) {
        if out.timing.poll(&mut self.resend,now){let piece=self.head(id);self.send(piece,now,out);}
    }

    fn tell(&self, notify: &api::Notify, out: &mut Out) { if self.terminal { out.terminal(0, notify) } else { out.notify(0, notify) } }

    fn send(&mut self, piece: state::Notify, now: u64, out: &mut Out) {
        out.timing.resend(&mut self.resend);
        self.resend.sent(&piece, now);
        self.tell(&api::Notify::Mux(carry(piece)), out);
    }
}


#[cfg_attr(not(feature="local"),derive(Default))]
pub struct Mux {
    #[cfg(feature="local")] client:std::rc::Rc<Client>,
    receiver:Receiver,
    #[cfg(feature="local")] helper:Helper,
    #[cfg(feature="local")] states:BTreeMap<u32,State>,
    #[cfg(feature="local")] version:u64,
    #[cfg(feature="local")] source:u64,
    #[cfg(feature="local")] inspecting:BTreeMap<u64,(u64,api::MuxDismissParams,u16,api::SshProcess)>,
    #[cfg(feature="local")] links:crate::ssh::Panes,
    #[cfg(feature="local")] terminals:BTreeMap<u16,u64>,
    #[cfg(feature="local")] scan:(u64,u64),
    #[cfg(feature="local")] scopes:BTreeMap<u16,(api::SshProcess,api::SshDestination)>,
    #[cfg(feature="local")] resolving:BTreeMap<u16,(api::SshProcess,api::SshDestination,Option<crate::ssh::Configuration>)>,
    #[cfg(feature="local")] closing:bool,
    #[cfg(feature="local")] configured:BTreeMap<u16,(api::SshProcess,Vec<String>)>,
    /// Each tmux or herdr pane as last checked: what named it (its server's and shell's pids, herdr's pair, its tty) and
    /// the shell it verified (the shell a descendant of that server), or when the check failed. While the same names
    /// stand, a verified pane's sample reads the shell alone and a refused one is checked again only after `RECHECK`
    /// (upstream identifies a pane once): every pane's walk to its server every sample read a herdr server hundreds of
    /// times a second.
    #[cfg(feature="local")] verified:BTreeMap<u16,(Checked,Result<api::SshProcess,u64>)>,
    /// What the last read of the processes on the panes' terminals was read by (`discover`), and what it read.
    #[cfg(feature="local")] walked:Option<(Walked,Vec<crate::process::Snapshot>)>,
    /// When that read was, and when output that came since is looked at (native::PACE).
    #[cfg(feature="local")] walked_at:u64,
    #[cfg(feature="local")] printed:Option<u64>,
    #[cfg(feature="local")] finding:BTreeMap<u64,String>,
    #[cfg(feature="local")] starting:BTreeMap<u64,api::MuxCreateParams>,
    #[cfg(feature="local")] found:BTreeMap<u16,String>,
    #[cfg(feature="local")] handoff:BTreeMap<u16,Gateway>,
    /// Tests drive the sender with values of their own: no live value replaces them.
    #[cfg(all(test,feature="local"))] held:bool,
}
#[cfg(feature="local")]
struct Target {backend:u16,seen:bool,owner:Option<api::SshProcess>}
#[cfg(feature="local")]
struct Gateway {identity:api::SshProcess,targets:BTreeMap<(u64,String),Target>}
#[cfg(feature="local")]
impl Mux {
    pub fn new(helper:Helper,links:crate::ssh::Panes,client:std::rc::Rc<Client>)->std::io::Result<Self>{let owner=helper.native();let mut native=owner.borrow_mut();native.hooks.resume();let startup=native.startup.clone();native.tmux.initialize(&helper.tape(),startup.search_path())?;native.initialize(helper.tape(),helper.home(),helper.storage());let source=client.source;drop(native);Ok(Self{helper,client,receiver:Receiver::default(),states:BTreeMap::new(),version:0,source,inspecting:BTreeMap::new(),links,terminals:BTreeMap::new(),scan:(0,0),scopes:BTreeMap::new(),resolving:BTreeMap::new(),closing:false,configured:BTreeMap::new(),verified:BTreeMap::new(),walked:None,walked_at:0,printed:None,finding:BTreeMap::new(),starting:BTreeMap::new(),found:BTreeMap::new(),handoff:BTreeMap::new(),#[cfg(test)] held:false})}
    fn authority(&self,command:&api::command::Mux)->bool{
        if self.helper.policy().borrow().is_none(){return true}
        use api::command::Mux as C;
        let owner=self.helper.native();let native=owner.borrow();
        let owned=|node|self.client.allows(&self.helper,&native,node);
        match command{
            C::Open(p)=>match &p.key{MuxKey::Backends=>true,MuxKey::Backend(b)=>owned(b.id)||(b.id==native.backend&&self.client.terminal(&native).is_some()),MuxKey::Pane(p)=>owned(p.id),_=>false},
            C::Close(_)=>true,
            C::Have(p)=>self.states.get(&p.object).is_some_and(|s|s.backend.is_none_or(|id|owned(id)||(id==native.backend&&self.client.terminal(&native).is_some_and(|pane|s.pane.is_none_or(|id|id==pane))))),
            C::GetHashes(p)=>self.states.get(&p.object).is_some_and(|s|s.backend.is_none_or(|id|owned(id)||(id==native.backend&&self.client.terminal(&native).is_some_and(|pane|s.pane.is_none_or(|id|id==pane))))),
            C::Cancel(p)=>self.states.get(&p.object).is_some_and(|s|s.backend.is_none_or(|id|owned(id)||(id==native.backend&&self.client.terminal(&native).is_some_and(|pane|s.pane.is_none_or(|id|id==pane))))),
            C::Claim(p)=>!p.enabled||self.client.permits(&self.helper,p.kind),C::Find(p)=>self.client.permits(&self.helper,p.kind)||(!self.closing&&p.kind==api::MuxKind::TMUX&&self.client.find(&native,&p.key).is_some()),C::Release(p)=>self.client.permits(&self.helper,p.kind),
            C::Create(p)if p.login==Some(true)&&p.parent==0&&p.axis.is_none()&&!p.detached=>self.client.login.get().is_none(),
            C::Startup(_)|C::Claimed(_)=>true,
            // A node that ended meanwhile is no one's: the command is gone (below), not refused.
            _=>{let (_,nodes)=targets(command);!nodes.is_empty()&&nodes.into_iter().all(|node|owned(node)||native.model.node(node).is_none())},
        }
    }
    fn values(&mut self,now:u64,out:&mut Out){
        #[cfg(test)] if self.held{return}
        let owner=self.helper.native();let mut native=owner.borrow_mut();
        let bindings=self.helper.chat().borrow().bindings(&native);
        {let crate::native::Native{tmux,model,..}=&mut *native;tmux.factory(model);}
        let hidden=self.handoff.iter().filter(|(pane,gateway)|native.tmux.hiding(self.source)&&native.panes.get(pane).is_some_and(|p|(p.creator==Some(self.source)||native.login(self.source)==Some(**pane))&&p.identity.as_ref()==Some(&gateway.identity))&&gateway.targets.values().any(|target|target.seen)).map(|(pane,_)|*pane).collect::<BTreeSet<_>>();
        let listed:Vec<_>=native.model.nodes().iter().filter_map(|(&id,n)|{let mux::Body::Backend(b)=&n.body else{return None};if !native.tmux.visible(id)||(!self.client.allows(&self.helper,&native,id)&&!(id==native.backend&&self.client.terminal(&native).is_some())){return None}Some(api::MuxBackend{id,kind:match b.kind.as_str(){"tmux"=>api::MuxKind::TMUX,"herdr"=>api::MuxKind::HERDR,_=>api::MuxKind::NATIVE},name:b.label.clone(),external:b.external,default:id==native.backend,policy:if b.external{api::MuxPolicy::DETACH}else{api::MuxPolicy::PROMPT},target:native.tmux.key(id).or_else(||native.herdr.as_ref().and_then(|h|h.key(id))),..Default::default()})}).collect();
        let mut multiplexers=vec![api::MuxMultiplexer{kind:api::MuxKind::NATIVE,..Default::default()}];
        multiplexers.extend(native.tmux.advertised(listed.iter().any(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some())));
        multiplexers.extend(native.herdr.iter().filter_map(|h|h.advertised()));
        let backends=api::MuxBackends{failure:native.startup_failure.clone(),multiplexers,backends:listed};
        let catalog_ready=native.tmux.catalog_ready()&&native.herdr.as_ref().is_none_or(|h|h.catalog_ready());
        for (object,state) in &mut self.states {
            if state.backend.is_none()&&state.pane.is_none()&&!catalog_ready{continue}
            if state.backend.is_none()&&native.startup.searching(){continue}
            if state.backend.is_some_and(|backend|native.herdr.as_ref().is_some_and(|herdr|herdr.relocating(backend))){continue}
            let mut empty=false;
            let value=if let Some(backend)=state.backend{
                let pane=if backend==native.backend&&!self.client.permits(&self.helper,api::MuxKind::TMUX){self.client.terminal(&native)}else{state.pane};let mut value=tree(&native,backend,self.source,pane,&self.terminals,&self.links.borrow().origins,&self.scopes,&hidden);
                empty=value.sessions.is_empty()&&value.detached.is_empty();
                if backend==native.backend&&!self.client.permits(&self.helper,api::MuxKind::TMUX){value.focus=value.focus.filter(|id|self.client.allows(&self.helper,&native,*id));}
                if native.tmux.backend(backend,&native.model).is_some()&&!self.client.permits(&self.helper,api::MuxKind::TMUX){
                    let login=self.client.terminal(&native);
                    for session in &mut value.sessions{session.windows.retain(|w|login.is_some_and(|pane|native.tmux.owns(pane,w.id,&native.model)));if session.active.is_some_and(|id|!session.windows.iter().any(|w|w.id==id)){session.active=session.windows.first().map(|w|w.id);}}
                    value.sessions.retain(|session|!session.windows.is_empty());value.detached.retain(|w|login.is_some_and(|pane|native.tmux.owns(pane,w.id,&native.model)));
                    if value.active.is_some_and(|id|!value.sessions.iter().any(|s|s.id==id)){value.active=value.sessions.first().map(|s|s.id);}
                    value.focus=value.focus.filter(|id|login.is_some_and(|pane|native.tmux.owns(pane,*id,&native.model)));
                }
                if state.unjudged{quiet(&mut value);}
                if !self.client.allows(&self.helper,&native,backend)&&!(backend==native.backend&&self.client.terminal(&native).is_some()){value=api::MuxTree{key:state.value.as_ref().and_then(|v|if let Value::Tree(t)=v{t.key.clone()}else{None}),..Default::default()};}
                for pane in value.sessions.iter_mut().filter(|s|!s.detached).flat_map(|s|&mut s.windows).flat_map(|w|&mut w.panes).filter(|p|!p.detached){
                    if let Some((chat,key))=bindings.get(&pane.id){pane.chat=Some(*chat);pane.chat_process=self.helper.chat().borrow().binding_process(*chat);if pane.agent.is_none(){pane.agent=Some(api::MuxAgent{app:key.clone(),..Default::default()});}}
                }
                if native.tmux.backend(backend,&native.model).is_some(){
                    let populated=value.sessions.iter().filter(|s|!s.detached).flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|!p.detached);
                    if populated{
                        let waiting=native.tmux.awaiting_topology(backend)&&{let chat=self.helper.chat();let chat=chat.borrow();value.sessions.iter().filter(|s|!s.detached).flat_map(|s|&s.windows).flat_map(|w|&w.panes).filter(|p|!p.detached).any(|pane|!chat.scanned(&native,pane.id))};
                        if native.tmux.holds_topology(backend,now,waiting){continue}
                    }
                }
                Value::Tree(value)
            }else{Value::Backends(backends.clone())};
            // A tmux or herdr backend whose control clients (herdr: sources) ended is gone (after the tree it shows now) until a client runs again
            // once nothing more is known of it (a client cut off) or nothing is left (a clean end, its server has no
            // session or retained window); after a clean end with something left it stays available, its tree followed.
            // A tmux client detached on purpose (its %exit: a typed `tmux detach`) took its sessions with it, as upstream's
            // control route ended with its client: they are shown no more (the server keeps them for the next attach; the
            // terminal and its login go on). A client cut off (a lost connection) keeps the tree it showed, offline. A session
            // the app detached (mux.detach) stays, detached, for its restore.
            let value=match value{
                Value::Tree(mut tree) if state.backend.and_then(|backend|native.tmux.offline(backend))==Some(true)&&tree.sessions.iter().any(|s|!s.detached)=>{
                    tree.sessions.retain(|s|s.detached);tree.active=None;tree.focus=None;
                    empty=tree.sessions.is_empty()&&tree.detached.is_empty();Value::Tree(tree)
                },
                value=>value,
            };
            let gone=state.backend.and_then(|backend|native.tmux.offline(backend).or_else(||native.herdr.as_ref()?.offline(backend))).is_some_and(|clean|!clean||empty);
            let retired=empty&&state.backend.is_some_and(|backend|native.herdr.as_ref().is_some_and(|h|h.replaced(backend)));
            state.observe(*object,value,gone,retired,now,out);
            self.version=self.version.max(state.pieces.version()).max(state.version);
        }
    }
    /// One recorded process sample joins native and external panes to the same SSH discovery owner.
    fn discover(&mut self,now:u64)->std::io::Result<()> {
        if self.closing||!self.helper.native().borrow().attended||self.helper.native().borrow().startup.searching(){return Ok(())}
        use crate::value::{self,View};
        use std::os::unix::fs::MetadataExt;
        let owner=self.helper.native();let native=owner.borrow();
        let epoch=(native.observation(),native.tmux.revision);if self.scan==epoch&&self.printed.is_none_or(|at|now<at){return Ok(())}self.scan=epoch;self.printed=None;
        let panes=native.model.nodes().iter().filter(|(id,_)|native.detached.get(id).is_none_or(|owner|*owner==self.source)).filter_map(|(id,node)|{
            let mux::Body::Pane(pane)=&node.body else{return None};Some((*id,pane.tty.clone()))
        }).collect::<Vec<_>>();
        let shells=panes.iter().filter_map(|(id,_)|native.herdr.as_ref()?.process(*id).map(|process|(*id,process))).collect::<BTreeMap<_,_>>();
        drop(native);
        let args=value::list(panes.iter().map(|(id,path)|value::list(vec![value::unsigned((*id).into()),value::text(path)])).collect()).encoded();
        // The panes' terminals (cheap: one metadata read each); the processes on them only when a job may have changed.
        let bytes=self.helper.tape().call(&format!("mux/{}/ssh",self.source),"terminals",args,||{
            let files=panes.iter().filter_map(|(id,path)|std::fs::metadata(path).ok().map(|meta|(*id,(path,meta)))).collect::<BTreeMap<_,_>>();
            let mut terminals=files.iter().map(|(id,(_,meta))|(*id,meta.rdev() as u32 as u64)).filter(|(_,tty)|*tty!=0).collect::<BTreeMap<_,_>>();
            terminals.extend(shells.iter().filter(|(_,(_,shell))|shell.tty!=0).map(|(id,(_,shell))|(*id,shell.tty)));
            terminals.retain(|id,_|shells.contains_key(id)||files.get(id).is_some_and(|(path,before)|std::fs::metadata(path).is_ok_and(|after|(before.dev(),before.ino(),before.rdev())==(after.dev(),after.ino(),after.rdev()))));
            Ok(value::list(terminals.iter().map(|(id,tty)|value::list(vec![value::unsigned((*id).into()),value::unsigned(*tty)])).collect()).encoded())
        })?;
        let owned=value::read(&bytes)?;
        self.terminals=value::view(&owned).array().ok_or(std::io::ErrorKind::InvalidData)?.map(|row|{
            let mut row=row.array().ok_or(std::io::ErrorKind::InvalidData)?;
            let id=row.next().and_then(View::unsigned).and_then(|id|u16::try_from(id).ok()).ok_or(std::io::ErrorKind::InvalidData)?;
            let tty=row.next().and_then(View::unsigned).ok_or(std::io::ErrorKind::InvalidData)?;Ok((id,tty))
        }).collect::<std::io::Result<_>>()?;
        // Each tmux or herdr pane's foreground job as its check samples it: the group and that group's leader.
        let mut jobs=BTreeMap::new();
        // A control response's pane PID becomes local only through its physical owner and actual tty.
        // Remote and unprovable process tuples remain observations of that backend, never local child owners.
        enum Authority { Terminal(api::SshProcess,String), Process(api::SshProcess,crate::process::Snapshot) }
        for (&id,tty) in &self.terminals{
            let owner=self.helper.native();let mut native=owner.borrow_mut();
            let tmux=native.tmux.backend(id,&native.model).is_some();
            let herdr=native.herdr.as_ref().is_some_and(|h|h.backend(id,&native.model).is_some());
            if !tmux&&!herdr{continue}
            let tuple=if tmux{
                native.tmux.owned(id).and_then(|(server,pid)|native.panes.get(&id).map(|pane|(server.pid,pid,Some(Authority::Terminal(server,pane.tty.clone())),None)))
                    .or_else(||native.tmux.process(id).and_then(|(origin,tuple)|native.panes.get(&origin).filter(|p|p.owned()).and_then(|p|p.pid()).map(|carrier|(tuple.server,tuple.pid,None,Some((carrier,tuple.client))))))
            }else{
                shells.get(&id).map(|(server,shell)|(server.pid,shell.process.pid,Some(Authority::Process(server.clone(),shell.clone())),None))
            };
            let Some((server,pid,authenticated,carrier))=tuple else{if let Some(pane)=native.panes.get_mut(&id){pane.unobserve();}continue};
            // What names the pane now (herdr's pair too), and what its check under the same names found before.
            let named=if herdr{shells.get(&id).map(|(server,shell)|(server.clone(),shell.process.clone()))}else{None};
            let checked=(server,pid,named.clone(),*tty);
            let before=self.verified.get(&id).filter(|(names,_)|*names==checked).map(|(_,shell)|shell.clone());
            if let Some(Err(at))=before&&now<at.saturating_add(RECHECK){if let Some(pane)=native.panes.get_mut(&id){pane.unobserve();}continue}
            let known=before.and_then(Result::ok);
            let observed=crate::process::observed::Observed::new(self.helper.tape(),format!("mux/{}/physical/{id}",self.source));
            let sample=(||->std::io::Result<_>{
                let uid=observed.uid()?;
                if let Some(shell)=&known{
                    // Verified before: the shell, still the same process on this tty, is all a sample reads (its
                    // foreground job is the agent observation).
                    let pane=observed.sample(pid)?;
                    if pane.uid!=uid||pane.tty!=*tty||pane.process!=*shell{return Err(std::io::ErrorKind::NotFound.into())}
                    return Ok((pane,uid))
                }
                let server=observed.sample(server)?;let pane=observed.sample(pid)?;
                if server.uid!=uid||pane.uid!=uid||pane.tty!=*tty||pane.process.pid==server.process.pid{return Err(std::io::ErrorKind::PermissionDenied.into())}
                if let Some(authority)=&authenticated{
                    let expected=match authority{
                        Authority::Terminal(server,path)=>{if native.panes.get(&id).is_none_or(|p|p.tty!=*path){return Err(std::io::ErrorKind::PermissionDenied.into())}server},
                        Authority::Process(server,shell)=>{if pane.process!=shell.process||pane.uid!=shell.uid||pane.tty!=shell.tty{return Err(std::io::ErrorKind::PermissionDenied.into())}server},
                    };
                    if server.process!=*expected||!crate::process::descendant_with(&pane.process,&server.process,uid,|pid|observed.sample(pid))?{return Err(std::io::ErrorKind::PermissionDenied.into())}
                }
                if let Some((carrier,client))=carrier{
                    observed.controller(uid,&server,carrier,client,Some(pane.parent))?;
                }
                // The server is the same while its parent changes (the client that started it ended: herdr Endpoint::verify).
                if observed.sample(server.process.pid).map(|again|(again.process,again.uid))?!=(server.process.clone(),server.uid)||observed.sample(pane.process.pid)?!=pane{return Err(std::io::ErrorKind::NotFound.into())}
                Ok((pane,uid))
            })();
            let shell=sample.as_ref().ok().map(|(sample,_)|sample.process.clone());
            if let Ok((sample,_))=&sample{jobs.insert(id,(sample.tty,sample.foreground,u32::try_from(sample.foreground).ok().and_then(|leader|observed.identity(leader).ok())));}
            let observing=native.panes.get_mut(&id).is_some_and(|pane|match sample{
                Ok((sample,uid))=>{let ok=pane.observe(&sample,uid,*tty).is_ok();if !ok{pane.unobserve();}ok},
                Err(_)=>{pane.unobserve();false},
            });
            // A verified shell gone from a known pane (its process changed) is checked in full again next time.
            if known.is_some()&&!observing{self.verified.remove(&id);}else{self.verified.insert(id,(checked,shell.filter(|_|observing).ok_or(now)));}
        }
        self.verified.retain(|pane,_|self.terminals.contains_key(pane));
        // The processes on the panes' terminals, read again only when what could have changed them did: the terminals,
        // a tmux or herdr pane's foreground job, an owned pane's programs, or a borrowed pane's output. A launcher
        // can start a child in its own foreground group; that child's first output must invalidate the old membership.
        let (looked,paced)={let owner=self.helper.native();let mut native=owner.borrow_mut();let paced=native.paced()?;
            let (owned,borrowed):(Vec<_>,Vec<_>)=self.terminals.keys().filter_map(|id|native.panes.get(id).map(|p|(*id,p))).partition(|(_,p)|p.owned());
            (((self.terminals.clone(),jobs,owned.into_iter().map(|(id,p)|(id,p.generation)).collect::<Vec<_>>()),borrowed.into_iter().map(|(id,p)|(id,p.term.version())).collect::<Vec<_>>()),paced)};
        // Output alone waits for its pace (native::PACE), then is looked at even if nothing more changes.
        let due=self.walked_at.saturating_add(crate::native::PACE);
        if paced&&now<due&&self.walked.as_ref().is_some_and(|(last,_)|last.0==looked.0&&last.1!=looked.1){self.printed=Some(due);}
        let processes=if self.printed.is_some()||self.walked.as_ref().is_some_and(|(last,_)|*last==looked){self.walked.as_ref().map(|(_,processes)|processes.clone()).unwrap_or_default()}else{
            let ttys=self.terminals.values().copied().collect::<BTreeSet<_>>();
            let args=value::list(ttys.iter().map(|tty|value::unsigned(*tty)).collect()).encoded();
            let read=self.helper.tape().call(&format!("mux/{}/ssh",self.source),"processes",args,||{
                // Only the processes the shared table puts on these terminals are sampled in full (process::table).
                let processes=if ttys.is_empty(){Vec::new()}else{crate::process::table()?.iter().filter(|row|ttys.contains(&row.tty)).map(|row|row.pid).collect()}.into_iter().filter_map(|pid|crate::process::snapshot(pid).ok())
                    .filter(|p|ttys.contains(&p.tty)).map(|p|value::bytes(&crate::process::encode(&p))).collect();
                Ok(value::list(processes).encoded())
            });
            // The process table could not be read this pass (processes came and went as it was listed, descriptors
            // ran out): the panes keep what was read last, and the next pass reads again; never this helper's end. A
            // replay's error is its recording's, and ends it.
            let bytes=match read{Ok(bytes)=>bytes,Err(error) if !self.helper.tape().replaying()=>{
                crate::hooks::noted(&PROCESSES,&format!("dispatch-helper: the process table was not read: {error}"));
                self.scan=(u64::MAX,u64::MAX);return Ok(())
            },Err(error)=>return Err(error)};
            let owned=value::read(&bytes)?;
            let processes=value::view(&owned).array().ok_or(std::io::ErrorKind::InvalidData)?.map(|row|crate::process::decode(row.bytes().ok_or(std::io::ErrorKind::InvalidData)?)).collect::<std::io::Result<Vec<_>>>()?;
            self.walked=Some((looked,processes.clone()));self.walked_at=now;processes
        };
        // Empty foreground membership still identifies a pane: its launcher socket may appear between samples.
        let mut foreground=self.terminals.values().map(|tty|(*tty,Vec::new())).collect::<BTreeMap<_,_>>();
        for process in &processes {
            if process.group==process.foreground && let Some(members)=foreground.get_mut(&process.tty){members.push(process.clone());}
        }
        self.scopes.retain(|pane,_|self.terminals.contains_key(pane));
        self.configured.retain(|pane,_|self.terminals.contains_key(pane));
        for (pane,(_,_,job)) in &mut self.resolving {if !self.terminals.contains_key(pane)&&let Some(job)=job{job.cancel();}}
        for (&pane,tty) in &self.terminals {
            let ssh=processes.iter().filter(|p|p.tty==*tty&&p.group==p.foreground&&std::path::Path::new(&p.process.executable).file_name().is_some_and(|name|name=="ssh")).collect::<Vec<_>>();
            let mut candidates=Vec::new();
            for process in ssh.iter().filter(|p|!ssh.iter().any(|parent|parent.process.pid==p.parent)) {
                let bytes=self.helper.tape().call(&format!("mux/{}/ssh",self.source),"arguments",process.process.encoded(),|| {
                    Ok(value::list(crate::process::arguments(&process.process)?.into_iter().map(|arg|value::text(&arg)).collect()).encoded())
                });
                let Ok(bytes)=bytes else{continue};let owned=value::read(&bytes)?;
                let arguments=value::view(&owned).array().ok_or(std::io::ErrorKind::InvalidData)?.map(|arg|arg.string().map(str::to_owned).ok_or(std::io::ErrorKind::InvalidData)).collect::<Result<Vec<_>,_>>()?;
                if let Some(scope)=crate::ssh::invocation(&process.process.executable,&arguments){candidates.push((process.process.clone(),scope,arguments));}
            }
            let selected=match candidates.as_slice(){[candidate]=>Some(candidate),_=>None};
            if self.scopes.get(&pane).map(|(process,scope)|(process,&scope.options,&scope.destination))!=selected.map(|(process,scope,_)|(process,&scope.options,&scope.destination)){
                self.scopes.remove(&pane);
                if let Some((process,scope,_))=selected{self.scopes.insert(pane,(process.clone(),scope.clone()));}
            }
            if let Some((process,scope,job))=self.resolving.get_mut(&pane) && selected.map(|(p,s,_)|(p,s))!=Some((process,scope)){if let Some(job)=job{job.cancel();}}
            if !self.resolving.contains_key(&pane) && let Some((process,scope,arguments))=selected {
                // A configuration is started only when the observed identity changes. Its enriched scope stays cached.
                if self.configured.get(&pane)!=Some(&(process.clone(),arguments.clone())){
                    self.configured.insert(pane,(process.clone(),arguments.clone()));
                    let mut job=None;
                    let bytes=self.helper.tape().call(&format!("mux/{}/ssh/{pane}",self.source),"configure",scope.encoded(),|| {job=crate::ssh::Configuration::new(&process.executable,arguments,now);Ok(value::boolean(job.is_some()).encoded())})?;
                    let owned=value::read(&bytes)?;
                    if value::view(&owned).boolean()==Some(true){self.resolving.insert(pane,(process.clone(),scope.clone(),job));}
                }
            }
        }
        {
            let owner=self.helper.native();let mut native=owner.borrow_mut();
            for (&id,tty) in &self.terminals{
                if let Some(pane)=native.panes.get_mut(&id).filter(|p|p.pid().is_some()&&p.ended.is_none()){
                    if !pane.owned(){
                        let programs=processes.iter().filter(|p|p.tty==*tty&&p.group==p.foreground).map(|p|api::MuxProgram{pid:p.process.pid,name:std::path::Path::new(&p.process.executable).file_name().unwrap_or_default().to_string_lossy().into_owned()}).collect::<Vec<_>>();
                        pane.programs_observed(programs);
                    }
                    let identity=pane.pid().and_then(|pid|processes.iter().find(|p|p.process.pid==pid)).map(|p|p.process.clone());
                    if let Some(identity)=identity{native.inspect(id,identity)?;}
                }
            }
        }
        let mut shared=self.links.borrow_mut();if shared.foreground!=foreground{shared.revision=shared.revision.wrapping_add(1);}shared.foreground=foreground;shared.sampled=processes;
        Ok(())
    }
    fn configurations(&mut self,now:u64)->std::io::Result<()> {
        let tape=self.helper.tape();
        let mut done=Vec::new();
        for (&pane,(process,initial,job)) in &mut self.resolving {
            let result=tape.ready(&format!("mux/{}/ssh/{pane}",self.source),"configured",||job.as_mut()?.read(now).map(|bytes|(Vec::new(),Ok(bytes.as_ref().map_or_else(crate::value::null,|bytes|crate::value::bytes(bytes)).encoded()))))?;
            if let Some((_,result))=result{
                done.push(pane);
                let owned=crate::value::read(&result?)?;let value=crate::value::view(&owned);
                if !self.closing && let Some((current,scope))=self.scopes.get_mut(&pane) && current==process && scope.options==initial.options && scope.destination==initial.destination {
                    if let Some(bytes)=value.bytes(){*scope=crate::ssh::configuration(initial.clone(),&String::from_utf8_lossy(bytes));}
                    else if !value.is_null(){return Err(std::io::ErrorKind::InvalidData.into())}
                }
            }
        }
        for pane in done{self.resolving.remove(&pane);}
        Ok(())
    }
    fn sync(&mut self,c:state::Command,now:u64,out:&mut Out){
        let id=c.object();let Some(s)=self.states.get_mut(&id) else {self.version+=1;out.notify(0,&api::Notify::Mux(notify::Mux::Gone(api::StateGone{object:id,version:self.version})));return};
        s.sync(id,c,now,out)
    }
}
#[cfg(feature="local")]
fn targets(command:&api::command::Mux)->(Option<u16>,Vec<u16>){
    use api::command::Mux as C;
    match command{
        C::Create(p)=>(Some(p.parent),vec![p.parent]),C::Rename(p)=>(Some(p.node),vec![p.node]),C::Resize(p)=>(Some(p.node),vec![p.node]),C::Kill(p)=>(Some(p.node),vec![p.node]),C::Detach(p)=>(Some(p.node),vec![p.node]),C::Focus(p)=>(p.pane,p.pane.into_iter().collect()),
        C::Move(p)=>(Some(p.node),[Some(p.node),Some(p.parent),p.before].into_iter().flatten().collect()),C::Zoom(p)=>(Some(p.window),[Some(p.window),p.pane].into_iter().flatten().collect()),C::ResizeSplit(p)=>(Some(p.window),vec![p.window]),C::Command(p)=>(Some(p.node),vec![p.node]),C::Prefix(p)=>(Some(p.node),vec![p.node]),C::Dismiss(p)=>(Some(p.node),vec![p.node]),
        C::Show(p)=>(None,vec![p.pane]),C::Read(p)=>(None,vec![p.pane]),C::Process(p)=>(None,vec![p.pane]),C::Disconnect(p)=>(None,vec![p.pane]),_=>(None,Vec::new()),
    }
}

/// What names a tmux or herdr pane for its check (parts/mux.rs `discover`): its server's pid, its shell's, herdr's pair
/// (server, shell), its tty.
#[cfg(feature="local")]
type Checked=(u32,u32,Option<(api::SshProcess,api::SshProcess)>,u64);
/// What reads the processes on the panes' terminals again (`discover`): the terminals, each tmux or herdr pane's
/// foreground job (its terminal, group and the group's leader), each owned pane's programs generation; and, at most once
/// in native::PACE, each borrowed pane's output.
#[cfg(feature="local")]
type Walked=((BTreeMap<u16,u64>,BTreeMap<u16,(u64,i32,Option<api::SshProcess>)>,Vec<(u16,u64)>),Vec<(u16,u64)>);
/// How long a pane whose check failed waits for another (its names unchanged), ms.
#[cfg(feature="local")]
const RECHECK:u64=5000;

/// A layout as the app gets it: each split names its divider, the last common one of its panes' paths in the full layout (`paths`).
#[cfg(feature="local")]
fn layout(value:&mux::Layout,paths:&BTreeMap<u16,Vec<u32>>)->api::MuxLayout{
    let divider=if matches!(value.cell,mux::Cell::Split(..)){
        let mut common=None::<Vec<u32>>;
        for path in value.panes().iter().filter_map(|id|paths.get(id)){match &mut common{None=>common=Some(path.clone()),Some(prefix)=>{let count=prefix.iter().zip(path).take_while(|(a,b)|a==b).count();prefix.truncate(count);}}}
        common.and_then(|path|path.last().copied())
    }else{None};
    api::MuxLayout{x:value.x,y:value.y,cols:value.cols,rows:value.rows,cell:match &value.cell{mux::Cell::Pane(id)=>api::MuxCell::Pane(api::MuxCellPane{id:*id}),mux::Cell::Split(axis,children)=>api::MuxCell::Split(api::MuxCellSplit{axis:if *axis==mux::Axis::Columns{api::MuxAxis::COLUMNS}else{api::MuxAxis::ROWS},children:children.iter().map(|child|layout(child,paths)).collect()})},divider}
}

/// The tree for a client that shows no pane's `busy` (`busy.omitted`): a change of it alone sends nothing.
#[cfg(feature="local")]
fn quiet(tree:&mut api::MuxTree){for pane in tree.sessions.iter_mut().flat_map(|s|&mut s.windows).chain(&mut tree.detached).flat_map(|w|&mut w.panes){pane.busy=None;}}
#[cfg(feature="local")]
fn tree(native:&crate::native::Native,backend:u16,source:u64,pane:Option<u16>,terminals:&BTreeMap<u16,u64>,origins:&BTreeMap<u64,crate::ssh::Origin>,scopes:&BTreeMap<u16,(api::SshProcess,api::SshDestination)>,hidden:&BTreeSet<u16>)->api::MuxTree {
    use mux::Body;let model=&native.model;
    let retained=native.tmux.retained(backend,model);
    let key=native.tmux.key(backend).or_else(||native.herdr.as_ref().and_then(|h|h.key(backend)));
    let Some(Body::Backend(backend))=model.node(backend).map(|n|&n.body) else{return Default::default()};
    let alerts=|flags|api::MuxAlerts{activity:flags&mux::ACTIVITY!=0,bell:flags&mux::BELL!=0,attention:flags&mux::ATTENTION!=0,..Default::default()};
    // A native terminal's key as upstream 2dc162c9 native mux.rs names it: native/N, its number among the terminals.
    let target=|id|native.tmux.key(id).or_else(||native.herdr.as_ref().and_then(|h|h.key(id))).or_else(||native.panes.get(&id).and_then(|p|p.number).map(|n|format!("native/{n}")));
    let sessions=backend.sessions.iter().filter_map(|sid|{
        let Body::Session(session)=&model.node(*sid)?.body else{return None};
        let windows=session.windows.iter().filter_map(|wid|{
            let Body::Window(window)=&model.node(*wid)?.body else{return None};
            let shown=window.layout.as_ref().and_then(|layout|layout.retain(&mut |id|native.tmux.visible(id)));
            let ids=shown.as_ref().map_or_else(Vec::new,|layout|layout.panes());
            if backend.kind=="tmux"&&ids.is_empty(){return None}
            if pane.map_or_else(||ids.iter().any(|id|native.detached.contains_key(id)),|id|!ids.contains(&id)){return None}
            let panes=ids.iter().copied().filter_map(|id|{
                let Body::Pane(value)=&model.node(id)?.body else{return None};
                let ssh=terminals.get(&id).and_then(|tty|origins.get(tty));
                Some(api::MuxPane{id,ssh:ssh.map(|origin|api::MuxSsh{destination:origin.destination.clone(),route:origin.route,process:origin.route.is_none().then(||origin.owner.clone()).flatten()}).or_else(||scopes.get(&id).map(|(process,destination)|api::MuxSsh{destination:destination.clone(),route:None,process:Some(process.clone())})),title:value.title.clone(),directory:(!value.directory.is_empty()&&value.directory.len()<=DIRECTORY).then(||value.directory.as_bytes().to_vec()),cols:value.cols,rows:value.rows,alerts:alerts(value.flags),chat:value.chat.and_then(|c|c.try_into().ok()),detached:value.detached,client:native.tmux.client(id).or_else(||native.herdr.as_ref().and_then(|h|h.client(id))),target:target(id),busy:native.panes.get(&id).and_then(|p|p.busy),hidden:hidden.contains(&id)||native.tmux.hidden(source,id)||ssh.is_some_and(|origin|origin.hidden),foreground:native.panes.get(&id).map_or_else(Vec::new,|p|p.programs.clone()),..Default::default()})
            }).collect();
            let paths=window.layout.as_ref().map(mux::Layout::paths).unwrap_or_default();
            let active=window.active.filter(|id|ids.contains(id)).or_else(||ids.first().copied());
            let visible=window.visible().and_then(|layout|layout.retain(&mut |id|native.tmux.visible(id))).or_else(||shown.clone());
            Some(api::MuxWindow{id:*wid,name:window.name.clone(),renamed:window.renamed,active,zoomed:window.zoomed,alerts:alerts(window.flags),layout:shown.as_ref().map(|l|layout(l,&paths)),visible:visible.as_ref().map(|l|layout(l,&paths)),collapsed:backend.kind=="native",detached:window.detached,panes,target:target(*wid),..Default::default()})
        }).collect::<Vec<_>>();
        if (pane.is_some()||backend.kind=="tmux")&&windows.is_empty(){return None}
        let active=session.active.filter(|id|windows.iter().any(|window|window.id==*id)).or_else(||windows.first().map(|window|window.id));
        Some(api::MuxSession{id:*sid,name:session.name.clone(),active,windows,detached:session.detached,target:target(*sid)})
    }).chain(retained.sessions).collect();
    api::MuxTree{active:backend.active,sessions,detached:retained.detached,key,focus:if backend.kind=="native"{native.focus.filter(|id|!native.detached.contains_key(id))}else{backend.active.and_then(|id|model.resolve(id))},..Default::default()}
}

impl Part for Mux {
    #[cfg(feature="local")]
    fn ready(&self,id:u16,params:&[u8])->bool{
        if !self.helper.native().borrow().startup.searching(){return true}
        !matches!(api::Command::read(PART,id,params),Some(api::Command::Mux(api::command::Mux::Create(_)|api::command::Mux::Find(_)|api::command::Mux::Open(api::MuxOpenParams{key:MuxKey::Backends,..}))))
    }
    #[cfg(feature = "local")]
    fn objects(&self) -> usize { self.states.len() }
    #[cfg(feature = "local")]
    fn new_object(&self, command: u16, params: &[u8]) -> bool {
        command == commands::MuxOpen::ID && api::MuxOpenParams::decode(params)
            .is_some_and(|p| !self.states.contains_key(&p.object))
    }
    fn id(&self)->u16{PART}
    #[cfg(feature="local")]
    fn owns_terminal(&self,id:u16,params:&[u8])->bool{
        use api::command::Mux as C;
        match api::Command::read(PART,id,params){
            Some(api::Command::Mux(C::Create(p)))=>p.login==Some(true)&&p.parent==0&&p.axis.is_none()&&!p.detached&&self.client.login.get().is_none(),
            Some(api::Command::Mux(C::Open(_)))=>api::Command::read(PART,id,params).is_some_and(|c|matches!(c,api::Command::Mux(c)if self.authority(&c))),
            Some(api::Command::Mux(C::Process(p)))=>self.client.owns(&self.helper,p.pane),
            Some(api::Command::Mux(C::Disconnect(p)))=>self.client.owns(&self.helper,p.pane),
            Some(api::Command::Mux(C::Kill(p)))=>self.client.owns(&self.helper,p.node),
            Some(api::Command::Mux(C::Resize(p)))=>self.client.owns(&self.helper,p.node),
            Some(api::Command::Mux(C::Focus(p)))=>p.pane.is_some_and(|pane|self.client.owns(&self.helper,pane)),
            Some(api::Command::Mux(C::Show(p)))=>self.client.owns(&self.helper,p.pane),
            Some(api::Command::Mux(C::Read(p)))=>self.client.owns(&self.helper,p.pane),
            Some(api::Command::Mux(C::Have(p)))=>self.states.get(&p.object).is_some_and(|s|s.terminal)&&self.authority(&api::command::Mux::Have(p)),
            Some(api::Command::Mux(C::GetHashes(p)))=>self.states.get(&p.object).is_some_and(|s|s.terminal)&&self.authority(&api::command::Mux::GetHashes(p)),
            Some(api::Command::Mux(C::Cancel(p)))=>self.states.get(&p.object).is_some_and(|s|s.terminal)&&self.authority(&api::command::Mux::Cancel(p)),
            _=>false,
        }
    }
    #[cfg(feature="local")]
    fn owns_release(&self,id:u16,p:&[u8])->bool{id==commands::MuxClose::ID && api::MuxCloseParams::decode(p).is_some_and(|p|self.states.contains_key(&p.object))}
    #[cfg(feature="local")]
    fn call(&mut self,call:u64,id:u16,p:&[u8],now:u64,out:&mut Out){
        let Some(api::Command::Mux(command))=api::Command::read(PART,id,p) else{return out.error(0,call,"mux params do not read")};
        if matches!(&command,api::command::Mux::Create(p) if p.environment.is_some()&&(!self.helper.remote()||p.login!=Some(true)||p.parent!=0||p.axis.is_some()||p.detached)){
            return out.error(0,call,"invalid_request: only the SSH viewer's own login accepts its session environment")
        }
        if !self.authority(&command){return out.error(0,call,"permission_denied: this mux request is outside the owned login")};
        if matches!(command,api::command::Mux::Startup(_)|api::command::Mux::Claimed(_)){return out.error(0,call,"a native launcher's call requires its authenticated pane endpoint")}
        if let api::command::Mux::Find(p)=&command&&p.kind==api::MuxKind::TMUX{
            let owner=self.helper.native();let mut native=owner.borrow_mut();
            if !self.client.permits(&self.helper,p.kind){if let Some(id)=self.client.find(&native,&p.key){return out.result(0,call,Outcome::Ok(api::MuxFound{id}.encoded()))}return out.error(0,call,"permission_denied: the owned tmux source ended")}
            if let Err(error)=native.tmux.find(self.source,call,&p.key){out.error(0,call,error)}else{self.finding.insert(call,p.key.clone());}return
        }
        if let api::command::Mux::Find(p)=&command&&p.kind==api::MuxKind::HERDR{
            let owner=self.helper.native();let mut native=owner.borrow_mut();
            let result=native.herdr.as_mut().ok_or_else(||"the Herdr controller is not available".to_owned()).and_then(|h|h.find(self.source,call,&p.key,now));
            if let Err(error)=result{out.error(0,call,error)}return
        }
        if let api::command::Mux::Release(p)=&command{
            if p.kind!=api::MuxKind::HERDR{return out.error(0,call,"this multiplexer has no retained launcher release")}
            let owner=self.helper.native();let mut native=owner.borrow_mut();
            let result=native.herdr.as_mut().ok_or_else(||"the Herdr controller is not available".to_owned()).and_then(|h|h.release_launcher(self.source,call,p.origin));
            if let Err(error)=result{out.error(0,call,error)}return
        }
        if let api::command::Mux::Create(p)=&command{
            let owner=self.helper.native();let mut native=owner.borrow_mut();
            if native.tmux.is_factory(p.parent){
                if p.detached{return out.error(0,call,"a detached terminal requires the native backend")}
                match native.tmux.start(self.source,call){Ok(())=>{self.starting.insert(call,p.clone());},Err(error)=>out.error(0,call,error)}return
            }
        }
        let (node,nodes)=targets(&command);
        let checked=node.or_else(||nodes.first().copied());
        if let Some(node)=checked{
            let owner=self.helper.native();let native=owner.borrow();
            // A new sibling in a shared container does not mutate another client's detached terminal.
            let sibling=matches!(&command,api::command::Mux::Create(_))&&native.model.node(node).is_some_and(|n|matches!(n.body,mux::Body::Backend(_)|mux::Body::Session(_)));
            if !sibling&&native.detached.iter().any(|(id,source)|{if *source==self.source{return false}let mut at=Some(*id);for _ in 0..4{if at==Some(node){return true}at=at.and_then(|id|native.model.node(id)).and_then(|n|n.parent);}false}){return out.error(0,call,"the detached terminal belongs to another client")}
        }
        // A command on a node that ended meanwhile (a pane the server closed while the app still showed it) names nothing:
        // gone (the app's "expired", not shown), as a focus on an ended pane is; never another backend's refusal. A pane's
        // own commands (show, read, process, disconnect) name it as well.
        if let Some(node)=checked&&self.helper.native().borrow().model.node(node).is_none(){return out.result(0,call,Outcome::Gone)}
        if let api::command::Mux::Kill(p)=&command{let owner=self.helper.native();let mut native=owner.borrow_mut();if let Some(id)=native.pane(p.node).filter(|id|native.detached.contains_key(id)||native.login(self.source)==Some(*id)){match native.hangup(id){Ok(())=>out.result(0,call,Outcome::Ok(Vec::new())),Err(error)=>out.error(0,call,error)}return}}
        if let Some(node)=node{let owner=self.helper.native();let mut native=owner.borrow_mut();if native.tmux.backend(node,&native.model).is_some(){if matches!(&command,api::command::Mux::Create(p) if p.detached){return out.error(0,call,"a detached terminal requires the native backend")}let prepared=if let api::command::Mux::Create(p)=&command{match native.prepare(p.command.as_deref(),&self.helper.integration()){Ok(command)=>Some(command),Err(error)=>return out.error(0,call,error.to_string())}}else{None};let carrier=(!self.client.permits(&self.helper,api::MuxKind::TMUX)).then(||self.client.terminal(&native)).flatten();let crate::native::Native{tmux,model,..}=&mut *native;let result=tmux.submit(self.source,call,command,node,model,prepared,carrier);if let Err(error)=result{out.error(0,call,error);}return}}
        if let Some(node)=node{let owner=self.helper.native();let mut native=owner.borrow_mut();if native.herdr.as_ref().is_some_and(|h|h.backend(node,&native.model).is_some()){// Only a created pane names an environment (command.rs plan): no other command prepares a shell.
let environment=if matches!(&command,api::command::Mux::Create(_)){match native.herdr(){Ok(environment)=>environment,Err(error)=>return out.error(0,call,error.to_string())}}else{Vec::new()};
// An ordinary terminal (no command of the app's) starts the helper's login shell, as a tmux one does (command.rs plan).
let shell=if let api::command::Mux::Create(p)=&command&&p.command.is_none(){match native.herdr_shell(&self.helper.integration()){Ok(shell)=>Some(shell),Err(error)=>return out.error(0,call,error.to_string())}}else{None};
let mut herdr=native.herdr.take().expect("known herdr controller");let result=herdr.submit(self.source,call,&command,node,&mut native.model,&environment,shell.as_ref());native.herdr=Some(herdr);if let Err(error)=result{out.error(0,call,error)}return}}
        if let api::command::Mux::Focus(p)=&command&&let Some(node)=p.pane{
            let owner=self.helper.native();let native=owner.borrow();
            // A pane without its owned native terminal is gone; a container without panes yet is still focused.
            let gone=native.pane(node).map_or_else(||native.model.node(node).is_none_or(|n|matches!(n.body,mux::Body::Pane(_))),|id|native.panes.get(&id).is_none_or(|pane|!pane.owned()||pane.ended.is_some()));
            if gone{out.result(0,call,Outcome::Gone);return}
        }
        if let api::command::Mux::Dismiss(params)=&command{
            if !(params.force&&!params.check){
                let result=(||->Result<(),String>{let owner=self.helper.native();let mut native=owner.borrow_mut();
                    let pane=native.pane(params.node).ok_or("the native node is not known")?;
                    let identity=native.current(pane).map_err(|e|e.to_string())?;
                    let idle=native.idle.as_mut().ok_or("the native inspector is not available")?;let token=idle.id();idle.submit(token,identity.clone()).map_err(|e|e.to_string())?;
                    self.inspecting.insert(token,(call,params.clone(),pane,identity));Ok(())})();
                if let Err(error)=result{out.error(0,call,error)}return
            }
        }
        let result=(||->Result<Vec<u8>,String>{match command {
            api::command::Mux::Disconnect(p)=>{
                let tape=self.helper.tape();let section=format!("mux/{}/disconnect",self.source);
                let verified=(||->std::io::Result<bool>{
                    use std::io::ErrorKind;
                    if self.scopes.get(&p.pane).map(|(process,_)|process)!=Some(&p.process){return Ok(false)}
                    let tty=*self.terminals.get(&p.pane).ok_or(ErrorKind::NotFound)?;
                    let owner=self.helper.native();let native=owner.borrow();
                    let pane=native.panes.get(&p.pane).ok_or(ErrorKind::NotFound)?;
                    let pid=pane.pid().ok_or(ErrorKind::NotFound)?;drop(native);
                    let observed=crate::process::observed::Observed::new(tape.clone(),section.clone());
                    let uid=observed.uid()?;let shell=observed.sample(pid)?;let process=observed.sample(p.process.pid)?;
                    if process.process!=p.process||process.uid!=uid||shell.uid!=uid||process.tty!=tty||shell.tty!=tty
                        ||process.group!=process.foreground||std::path::Path::new(&process.process.executable).file_name().is_none_or(|name|name!="ssh")
                        ||!crate::process::descendant_with(&process.process,&shell.process,uid,|pid|observed.sample(pid))?{return Ok(false)}
                    Ok(observed.sample(pid)?==shell&&observed.sample(p.process.pid)?==process)
                })();
                match verified {
                    Ok(false)=>Ok(Vec::new()),
                    Err(error) if error.kind()==std::io::ErrorKind::NotFound=>Ok(Vec::new()),
                    Err(_)=>Err("the ordinary SSH process could not be verified".into()),
                    // Match upstream's verified-instance SIGTERM. This portable check/kill pair is not an atomic kernel handle.
                    Ok(true)=>tape.value(&section,"signal",p.encoded(),||crate::ssh::signal(p.process.pid,15))
                        .map(|()|Vec::new()).map_err(|_|"the ordinary SSH process could not be disconnected".into()),
                }
            },
            api::command::Mux::Open(p)=>{
                if let Some(features)=&p.features{self.helper.native().borrow_mut().tmux.features(features);}
                let mut pane=None;
                let backend=match p.key{
                    MuxKey::Backends=>{if let Some(herdr)=self.helper.native().borrow_mut().herdr.as_mut(){herdr.request();}None},
                    MuxKey::Backend(b)=>{if !self.helper.native().borrow().model.node(b.id).is_some_and(|n|matches!(n.body,mux::Body::Backend(_))){return Err("the backend is not known".into())}Some(b.id)},
                    MuxKey::Pane(p)=>{let owner=self.helper.native();let native=owner.borrow();if !native.model.node(p.id).is_some_and(|n|matches!(n.body,mux::Body::Pane(_))){return Err("the pane is not known".into())}if native.detached.get(&p.id).is_some_and(|source|*source!=self.source){return Err("the detached terminal belongs to another client".into())}pane=Some(p.id);Some(native.tmux.backend(p.id,&native.model).or_else(||native.herdr.as_ref().and_then(|h|h.backend(p.id,&native.model))).unwrap_or(native.backend))},
                    _=>return Err("the mux key is not supported".into()),
                };
                discard(p.object,out);let mut state=State::new(backend,self.version);state.pane=pane;state.unjudged=p.features.iter().flatten().any(|f|f=="busy.omitted");state.terminal=pane.is_some_and(|pane|self.client.owns(&self.helper,pane))||backend.is_some_and(|id|{let owner=self.helper.native();let native=owner.borrow();self.client.allows(&self.helper,&native,id)||(id==native.backend&&self.client.terminal(&native).is_some())});self.states.insert(p.object,state);Ok(Vec::new())
            },
            api::command::Mux::Close(p)=>{self.states.remove(&p.object);discard(p.object,out);Ok(Vec::new())},
            api::command::Mux::Have(p)=>{self.sync(state::Command::Have(p),now,out);Ok(Vec::new())},
            api::command::Mux::GetHashes(p)=>{self.sync(state::Command::GetHashes(p),now,out);Ok(Vec::new())},
            api::command::Mux::Cancel(p)=>{self.sync(state::Command::Cancel(p),now,out);Ok(Vec::new())},
            api::command::Mux::Claim(p) if p.kind==api::MuxKind::TMUX=>{self.helper.native().borrow_mut().tmux.claim(self.source,p.enabled,p.close_launching);Ok(Vec::new())},
            api::command::Mux::Claim(p) if p.kind==api::MuxKind::HERDR=>{if let Some(herdr)=self.helper.native().borrow_mut().herdr.as_mut(){herdr.claim(self.source,p.enabled,p.close_launching);}Ok(Vec::new())},
            // Not mux.show: only how soon its states go (pty part), on this helper's clock.
            api::command::Mux::Read(p)=>{let owner=self.helper.native();let mut native=owner.borrow_mut();if !native.panes.contains_key(&p.pane){return Err("the native pane is not known".into())}native.shown.follow(p.pane,now);Ok(Vec::new())},
            api::command::Mux::Create(p)=>{
                let created=self.helper.native().borrow_mut().create(&p,self.source,&self.helper.integration())?;
                if p.login==Some(true){self.client.login.set(Some(created.pane));}
                Ok(created.encoded())
            },
            command=>{
                let owner=self.helper.native();let mut native=owner.borrow_mut();
                let closing=match &command{api::command::Mux::Kill(p)=>Some(p.node),api::command::Mux::Dismiss(p) if !p.check=>Some(p.node),_=>None};
                let closing=closing.and_then(|node|self.handoff.get(&node).filter(|gateway|native.tmux.enabled(self.source)&&native.panes.get(&node).is_some_and(|p|p.owned()&&(p.creator==Some(self.source)||native.login(self.source)==Some(node))&&p.identity.as_ref()==Some(&gateway.identity))).map(|gateway|(node,gateway.targets.iter().filter(|((route,_),target)|*route==0&&target.seen).map(|((_,key),target)|(target.backend,key.clone())).collect::<Vec<_>>())));
                let dismiss=matches!(command,api::command::Mux::Dismiss(_));let result=native.action(command,Some(false))?;
                if (!dismiss||api::MuxDismissed::decode(&result).is_some_and(|value|value.closed))&&let Some((origin,targets))=closing{
                    let crate::native::Native{tmux,model,..}=&mut *native;
                    for (backend,key) in targets{tmux.disconnect(origin,backend,&key,model);}
                }
                Ok(result)
            },
        }})();
        self.values(now,out);out.result(0,call,result.map_or_else(Outcome::Error,Outcome::Ok));
    }
    fn relay(&mut self,e:Envelope,_now:u64,out:&mut Out)->Option<Envelope>{
        if crate::surface::route(&e)==Some(0){Some(e)}else{self.receiver.relay(e)}
    }
    fn heard(&mut self,route:u64,e:Envelope,_now:u64,out:&mut Out)->Vec<Envelope>{
        let result=matches!(e,Envelope::Result(_));let got=self.receiver.heard(route,e,|r,c,p|out.call(r,PART,c,p));
        for (route,why) in std::mem::take(&mut self.receiver.faults){out.fault(route,why);}
        #[cfg(feature="local")]
        for envelope in &got {
            let Envelope::Notify(note)=envelope else{continue};
            let (object,version,value)=match api::Notify::read(note.part,note.notify,&note.data){
                Some(api::Notify::Mux(notify::Mux::Backends(v)))=>(v.object,v.version,Value::Backends(v.backends)),
                Some(api::Notify::Mux(notify::Mux::Tree(v)))=>(v.object,v.version,Value::Tree(v.tree)),_=>continue,
            };
            if let Some(host)=self.receiver.hosts.get_mut(&(route,object))
                && matches!((&host.key,&value),(MuxKey::Backends,Value::Backends(_))|(MuxKey::Backend(_),Value::Tree(_)))
                && host.value.as_ref().is_none_or(|(old,_)|*old<version){host.value=Some((version,value));}
        }
        if result{Vec::new()}else{got}
    }
    #[cfg(feature="local")]
    // A configuration being resolved holds its place in replay too, where its job is the tape's (never started again).
    fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)>{self.helper.native().borrow().descriptors().into_iter().chain(self.resolving.iter().flat_map(|(pane,(_,_,job))|match job {
        Some(job)=>job.fds().into_iter().map(|(fd,write)|(crate::io::Descriptor::Live(fd),write)).collect(),
        None=>vec![(crate::io::Descriptor::Recorded{section:format!("mux/{}/ssh/{pane}",self.source),id:i32::from(*pane)},false)],
    }).map(|(fd,write)|(fd,true,write))).collect()}
    #[cfg(feature="local")]
    fn deadline(&self,now:u64)->Option<u64>{self.helper.native().borrow().deadline(now).into_iter().chain(self.resolving.values().filter_map(|(_,_,job)|job.as_ref().map(|job|job.deadline))).chain(self.states.values().filter(|s|!s.paused).filter_map(|s|s.resend.deadline())).min()}
    #[cfg(feature="local")]
    fn begin(&mut self){self.helper.native().borrow_mut().begin();}
    #[cfg(feature="local")]
    fn step(&mut self,now:u64,_ready:&[(bool,bool)],out:&mut Out)->std::io::Result<()>{
        self.helper.native().borrow_mut().step(now)?;
        {
        let owner=self.helper.native();let mut native=owner.borrow_mut();
        if !native.tmux.enabled(self.source){self.handoff.clear();}
        else {
            let origins=native.panes.iter().filter_map(|(&pane,p)|{
                ((p.creator==Some(self.source)||native.login(self.source)==Some(pane))&&p.owned()&&native.model.node(pane).is_some()).then(||p.identity.clone().map(|identity|(pane,identity))).flatten()
            }).collect::<BTreeMap<_,_>>();
            self.handoff.retain(|pane,gateway|origins.get(pane)==Some(&gateway.identity));
            for (pane,identity) in origins {
                let targets=&mut self.handoff.entry(pane).or_insert_with(||Gateway{identity,targets:BTreeMap::new()}).targets;
                if let Some(client)=native.tmux.client(pane)
                    && let Some(key)=native.tmux.key(client.backend){targets.entry((0,key)).or_insert(Target{backend:client.backend,seen:false,owner:None});}
                if native.login(self.source)==Some(pane) {
                    for (&backend,key) in &self.found {
                        if self.states.values().any(|s|s.backend==Some(backend)&&s.pane.is_none())&&native.tmux.key(backend).as_ref()==Some(key){targets.entry((0,key.clone())).or_insert(Target{backend,seen:false,owner:None});}
                    }
                }
                let shared=self.links.borrow();
                if let Some(tty)=self.terminals.get(&pane) {
                    for origin in shared.origins.get(tty) {
                        let Some(route)=origin.route else{continue};
                        let Some(owner)=origin.owner.as_ref().filter(|_|origin.hidden)else{continue};
                        for ((host_route,_),host) in &self.receiver.hosts {
                            if *host_route!=route||host.paused{continue}
                            let (MuxKey::Backend(key),Some((_,Value::Tree(value))))=(&host.key,&host.value)else{continue};
                            let Some(server)=value.key.as_ref()else{continue};
                            let valid=self.receiver.tmux(route,key.id,server);
                            if !valid||!value.sessions.iter().any(|s|!s.detached&&!s.windows.is_empty()){continue}
                            // An actually verified replacement launcher takes over this origin's remote targets.
                            targets.retain(|(r,_),target|*r==0||target.owner.as_ref()==Some(owner));
                            targets.entry((route,server.clone())).or_insert(Target{backend:key.id,seen:false,owner:Some(owner.clone())});
                        }
                    }
                }
                let mut ended=!targets.is_empty();
                for ((route,key),target) in targets {
                    let value=if *route==0 {
                        (native.tmux.key(target.backend).as_ref()==Some(key)).then(||tree(&native,target.backend,self.source,None,&self.terminals,&shared.origins,&self.scopes,&BTreeSet::new()))
                    }else{
                        let owner=target.owner.as_ref().expect("remote gateway has its accepted launcher");
                        let current=self.terminals.get(&pane).and_then(|tty|shared.origins.get(tty));
                        let allowed=current.is_some_and(|origin|origin.route==Some(*route)&&origin.owner.as_ref()==Some(owner))||current.is_none()&&self.terminals.get(&pane).and_then(|tty|shared.foreground.get(tty)).is_some_and(|members|!members.is_empty()&&members.iter().all(|p|Some(&p.process)==native.panes.get(&pane).and_then(|p|p.identity.as_ref())));
                        if !allowed||!self.receiver.tmux(*route,target.backend,key){ended=false;continue}
                        self.receiver.hosts.iter().find_map(|((r,_),host)|{
                            if *r!=*route||host.paused||!matches!(&host.key,MuxKey::Backend(id) if id.id==target.backend){return None}
                            let Some((_,Value::Tree(value)))=&host.value else{return None};
                            (value.key.as_ref()==Some(key)).then(||value.clone())
                        })
                    };
                    let Some(value)=value else{ended=false;continue};
                    let visible=value.sessions.iter().any(|s|!s.detached&&!s.windows.is_empty());
                    target.seen|=visible;
                    let residual=value.sessions.iter().any(|s|s.detached)||!value.detached.is_empty();
                    if visible||!target.seen||(*route!=0&&!residual){ended=false;}
                }
                drop(shared);
                if ended&&native.tmux.hiding(self.source) {
                    // Only this client's created child or transferred login; borrowed carriers never enter origins.
                    native.retire(pane,None)?;
                }
            }
        }
        }
        let incoming=self.helper.native().borrow_mut().hooks.take(PART);
        for request in incoming {
            if matches!(request.envelope,api::Envelope::Cancel(_)){continue}
            let outcome=(||->std::io::Result<Outcome>{
                if self.closing{return Err(std::io::ErrorKind::BrokenPipe.into())}
                let api::Envelope::Call(call)=request.envelope else{return Ok(Outcome::Unsupported)};
                // A launcher's startup failure, or its ask whether the claims have its multiplexer on (upstream's launch).
                let (capability,kind,failure)=match api::Command::read(call.part,call.command,&call.params){
                    Some(api::Command::Mux(api::command::Mux::Startup(p)))=>(p.capability,p.kind,Some(p.failure)),
                    Some(api::Command::Mux(api::command::Mux::Claimed(p)))=>(p.capability,p.kind,None),
                    _=>return Ok(Outcome::Unsupported),
                };
                let key=match kind{api::MuxKind::HERDR=>"herdr",api::MuxKind::TMUX=>"tmux",_=>return Ok(Outcome::Unsupported)};
                if capability.len()!=request.capability.len()||capability.iter().zip(&request.capability).fold(0u8,|difference,(a,b)|difference|(a^b))!=0{return Err(std::io::ErrorKind::PermissionDenied.into())}
                let owner=self.helper.native();let mut native=owner.borrow_mut();let context=native.startup.context()?;
                let observed=crate::process::observed::Observed::new(self.helper.tape(),format!("mux/{}/startup/{}",self.source,request.connection));
                let sample=observed.sample(request.source.pid)?;
                if sample.uid!=context.uid||sample.process!=request.source||std::path::Path::new(&request.source.executable)!=context.image{return Err(std::io::ErrorKind::PermissionDenied.into())}
                let args=observed.arguments(&request.source)?;
                if args.get(1).map(String::as_str)!=Some("launch")||args.get(2).map(String::as_str)!=Some(key)||!observed.sample(request.source.pid)?.same(&sample){return Err(std::io::ErrorKind::PermissionDenied.into())}
                // Upstream 2dc162c9 helper.rs launch: an unclaimed or unpermitted (login::permits) multiplexer runs as typed.
                let Some(failure)=failure else{
                    let enabled=if kind==api::MuxKind::HERDR{native.herdr.as_ref().is_none_or(|herdr|herdr.taking())}else{native.tmux.taking()};
                    return Ok(Outcome::Ok(api::MuxClaimed{enabled:enabled&&self.client.permits(&self.helper,kind)}.encoded()))
                };
                let position=native.startup_failure.as_ref().map_or(Some(1),|old|old.position.checked_add(1)).ok_or(std::io::ErrorKind::InvalidData)?;
                native.startup_failure=Some(api::MuxStartupFailure{position,kind,origin:request.source,message:format!("Could not start the {}{key} server: {}",if self.helper.remote(){"remote "}else{""},failure)});
                Ok(Outcome::Ok(Vec::new()))
            })().unwrap_or_else(|error|Outcome::Error(error.to_string()));
            match self.helper.native().borrow_mut().hooks.reply(request.connection,outcome){
                Ok(())=>{},
                // reply's NotFound is its in-memory peer lookup after disconnect, never a filesystem error.
                Err(error)if error.kind()==std::io::ErrorKind::NotFound=>{},Err(error)=>return Err(error),
            }
        }
        self.helper.native().borrow_mut().hooks.delivered(PART);
        self.helper.native().borrow_mut().attended=out.timing.attended();
        self.configurations(now)?;self.discover(now)?;
        let mut inspected=Vec::new();
        for (&token,(call,params,pane,identity)) in &self.inspecting{
            let owner=self.helper.native();let mut native=owner.borrow_mut();
            if let Some(result)=native.idle.as_mut().and_then(|idle|idle.take(token)){
                let result=result.map_err(|e|e.to_string()).and_then(|(sample,idle)|{
                    if sample.process!=*identity||native.pane(params.node)!=Some(*pane)||native.panes.get(pane).and_then(|p|p.identity.as_ref())!=Some(identity){return Err("the terminal changed during its idle inspection".into())}
                    if let Some(pane)=native.panes.get_mut(pane){pane.busy=Some(!idle);}
                    native.action(api::command::Mux::Dismiss(params.clone()),Some(idle))
                });out.result(0,*call,result.map_or_else(Outcome::Error,Outcome::Ok));inspected.push(token);
            }
        }
        for token in inspected{self.inspecting.remove(&token);}
        self.values(now,out);let completed={let owner=self.helper.native();let mut native=owner.borrow_mut();let mut completed=native.tmux.take(self.source);if let Some(herdr)=native.herdr.as_mut(){completed.extend(herdr.take(self.source).into_iter().map(|(call,result)|(call,result.map_or_else(Outcome::Error,Outcome::Ok))));}completed};for (call,result) in completed{
            if let Some(mut params)=self.starting.remove(&call)&&let Outcome::Ok(bytes)=&result&&let Some(found)=api::MuxFound::decode(bytes){
                let owner=self.helper.native();let mut native=owner.borrow_mut();params.parent=found.id;
                let result=(||{let prepared=native.prepare(params.command.as_deref(),&self.helper.integration()).map_err(|e|e.to_string())?;
                    let crate::native::Native{tmux,model,..}=&mut *native;tmux.submit(self.source,call,api::command::Mux::Create(params),found.id,model,Some(prepared),None)})();
                if let Err(error)=result{out.error(0,call,error)}continue
            }
            if let Some(key)=self.finding.remove(&call)&&let Outcome::Ok(bytes)=&result&&let Some(found)=api::MuxFound::decode(bytes){let key=if key.is_empty(){self.helper.native().borrow().tmux.key(found.id).unwrap_or(key)}else{key};self.found.insert(found.id,key);}out.result(0,call,result);}for (id,s) in self.states.iter_mut().filter(|(_,s)|!s.paused){s.poll(*id,now,out)}Ok(())}
    #[cfg(feature="local")]
    fn cancel(&mut self,call:u64,_now:u64,out:&mut Out)->bool{
        let owner=self.helper.native();let mut native=owner.borrow_mut();
        if native.herdr.as_mut().is_some_and(|herdr|herdr.cancel(self.source,call))||native.tmux.cancel(self.source,call){self.finding.remove(&call);self.starting.remove(&call);out.error(0,call,"cancelled");return true}
        self.finding.remove(&call).is_some()
    }
    #[cfg(feature="local")]
    fn close(&mut self,reason:crate::parts::Close,_now:u64,_out:&mut Out)->std::io::Result<bool>{self.closing=true;for (_,_,job) in self.resolving.values_mut(){if let Some(job)=job{job.cancel();}}let owner=self.helper.native();let mut native=owner.borrow_mut();
        // A view (stock mosh's) shares the helper's hook endpoint, tmux clients and owners with the helper's own client:
        // its close is always a reset, and leaves the endpoint accepting.
        let reason=if self.client.viewer.is_some(){crate::parts::Close::Reset}else{native.hooks.pause();reason};
        // An app that leaves for good ends every tmux client; a reset keeps them for the app that comes back.
        if reason==crate::parts::Close::End{native.tmux.leave();}Ok(self.resolving.is_empty()&&self.inspecting.is_empty()&&!native.tmux.closing(self.source)&&!native.herdr.as_ref().is_some_and(|h|h.closing(self.source)))}
    #[cfg(feature="local")]
    fn release(&mut self,reason:crate::parts::Close,now:u64,_out:&mut Out)->std::io::Result<bool>{
        let owner=self.helper.native();let mut native=owner.borrow_mut();
        let ids=native.detached.iter().filter_map(|(id,source)|(*source==self.source).then_some(*id)).collect::<Vec<_>>();
        let mut done=true;for id in ids{done&=native.retire(id,Some(now))?;}
        if !done{return Ok(false)}
        // Only the helper's own client's end releases the shared owners; a view's never does.
        match reason{crate::parts::Close::End if self.client.viewer.is_none()=>native.release(now),_=>Ok(true)}
    }
    #[cfg(feature="local")]
    fn end(&mut self,_now:u64){let owner=self.helper.native();let mut native=owner.borrow_mut();native.orphan(self.source);native.tmux.release(self.source);if let Some(herdr)=native.herdr.as_mut(){herdr.release(self.source);}self.states.clear();self.receiver=Receiver::default();}
}

#[cfg(all(test, feature = "local"))]
#[path = "mux.gone.test.rs"]
mod gone_tests;

#[cfg(test)]
#[path = "mux.udp.test.rs"]
mod udp_tests;

#[cfg(all(test, feature = "local"))]
#[path = "mux.program.test.rs"]
mod program_tests;

#[cfg(all(test, feature = "local"))]
#[path = "mux.test.rs"]
mod tests;

/// The process table could not be read (said once a helper: hooks::noted).
#[cfg(feature="local")]
static PROCESSES:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
