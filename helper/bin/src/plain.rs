//! An ordinary SSH host's stand-in for its helper: its consent chose ordinary SSH, so nothing runs there, and this side
//! serves the host's route itself (spec "Protocol": the local helper's "start ssh" acts as `dispatch-helper ssh` without
//! a process of its own). It runs on a thread of its own at the far end of a socket pair, the route's near end an
//! ordinary channel (recorded and replayed as every host's), and serves what a helper's native backend serves: one
//! backend, one session, each of the host's terminals a window of its own on the connection, its PTY's bytes drawn by
//! the pty part's view code (parts/pty/view.rs). The app's commands and notifications are the same as for every host.
use crate::parts::pty::view::{self, Input, Reflow, Shown};
use crate::ssh::{Connection, Exit, Future, Shell};
use crate::surface::{Link, Pipe};
use messages::api::{self, Call, Envelope, EnvelopeNotify, EnvelopeResult, Notify, Outcome, commands, notify};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read, Write};
use std::os::{fd::{AsRawFd, RawFd}, unix::net::UnixStream};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

const BACKEND: u16 = 1;
const SESSION: u16 = 2;
/// What its terminals say they are, as the app's own plain shells did.
const TERM: &str = "xterm-256color";
/// A terminal's size until the app sizes it (the pty part's default).
const SIZE: (u16, u16) = (80, 24);

/// A terminal on the host (pane `id`, its window `id - 1`): its shell, what it shows, the bytes for its program not yet
/// written, when each event it holds was read, its name if renamed, its alerts, whether its output is open, its end
/// (its program's status when known).
struct Pane {
    /// None once it ended (let go: its channel closed, its ssh told to end).
    shell: Option<Shell>,
    term: term::Term,
    reflow: Reflow,
    queue: VecDeque<u8>,
    read: BTreeMap<u64, u64>,
    name: Option<String>,
    alerts: u8,
    /// Typed into, or its program rang or notified, since the last pass (`Shown::follow`).
    raised: bool,
    open: bool,
    ended: Option<Option<i32>>,
}

/// A pty object the app opened: as the pty part's (its key, sealed history or live view, position, keyboard, the
/// version and bytes of its newest value, when it went, what it was made of).
struct View {
    key: api::PtyOpenParams,
    history: Option<api::PtyHistoryRange>,
    top: Option<u64>,
    events: u64,
    keyboard: term::Keyboard,
    version: u64,
    value: Vec<u8>,
    sent: Option<u64>,
    made: Option<(u64, Option<u64>)>,
    ended: bool,
    /// Its history rows pushed after its states (view::unsent): the end of those sent, its newest state's history end.
    pushed: u64,
    listed: u64,
}

/// A future's waker: makes its socket readable.
struct Woken(UnixStream);
impl Wake for Woken {
    fn wake(self: Arc<Self>) { let _ = (&self.0).write(&[1]); }
}

struct Plain {
    connection: Connection,
    destination: String,
    link: Pipe,
    next: u16,
    panes: BTreeMap<u16, Pane>,
    /// mux.create's terminals while they open: its call, its future.
    opening: Vec<(u64, Future<Shell>)>,
    woken: UnixStream,
    waker: Waker,
    /// The mux objects open: their key, version, value sent last.
    trees: BTreeMap<u32, (api::MuxKey, u64, Vec<u8>)>,
    views: BTreeMap<u32, View>,
    /// Views' versions go past every one made before (a reopened object's too).
    version: u64,
    shown: Shown,
    focus: Option<u16>,
    out: Vec<Envelope>,
}

/// Serves the route on `stream` until its near end closes (or the connection ends): then its terminals end with it.
/// The remote command that starts `command` (none: the login shell, as a login) in `directory`. The host's login shell
/// parses it, whichever shell that is (POSIX, fish, csh, nushell...), and the directory is the host's own report (OSC 7
/// from what the pane showed): so no directory byte is ever shell text. The line is `exec /bin/sh -c '<constant>' sh
/// <digits> [<digits>]`, quoted only with characters every shell reads literally in single quotes (no `'`, no `\\`
/// pair, no `\\'`), the directory and the command each passed as the octal digits of its bytes, turned back into bytes by
/// that constant POSIX script with printf, and the command then given to the login shell (`$SHELL -c`) as before.
fn in_directory(directory: &[u8], command: Option<&str>) -> String {
    const SCRIPT: &str = concat!(
        "b=$(printf \"\\134\");",
        "u(){ o=$1;f=;while [ -n \"$o\" ];do r=${o#???};f=$f$b${o%\"$r\"};o=$r;done;printf \"$f/\"; };",
        "d=$(u \"$1\") && cd \"$d\" || exit;",
        "if [ $# -gt 1 ];then c=$(u \"$2\");exec \"${SHELL:-/bin/sh}\" -c \"${c%/}\";fi;",
        "exec \"${SHELL:-/bin/sh}\" -l",
    );
    let octal = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:03o}")).collect::<String>();
    let mut line = format!("exec /bin/sh -c '{SCRIPT}' sh {}", octal(directory));
    if let Some(command) = command { line += &format!(" {}", octal(command.as_bytes())); }
    line
}

pub fn serve(connection: Connection, destination: String, stream: UnixStream) -> io::Result<()> {
    let (wake, woken) = UnixStream::pair()?;
    for s in [&wake, &woken] { s.set_nonblocking(true)?; }
    let mut plain = Plain { connection, destination, link: crate::surface::pipe(stream)?, next: SESSION + 1, panes: BTreeMap::new(), opening: Vec::new(), woken,
        waker: Waker::from(Arc::new(Woken(wake))), trees: BTreeMap::new(), views: BTreeMap::new(), version: 0, shown: Shown::default(), focus: None, out: Vec::new() };
    let start = std::time::Instant::now();
    for _ in 0.. {
        let fds = plain.descriptors()?;
        let now = crate::io::ms(start);
        let ready = crate::io::wait_on(&fds, plain.deadline(now).map(|at| at.saturating_sub(now)));
        if !plain.step(crate::io::ms(start), &ready)? { return Ok(()) }
    }
    unreachable!("ordinary host loop ended")
}

impl Plain {
    /// What it waits on: the link's, its wake, the connection's end, each terminal's end, output and input (while
    /// some waits); its terminals are read and written whenever it steps.
    fn descriptors(&self)->io::Result<Vec<(RawFd,bool,bool)>>{
        let mut fds=self.link.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<io::Result<Vec<_>>>()?;
        fds.extend([(self.woken.as_raw_fd(),true,false),(self.connection.lease.fd(),true,false)]);
        for (p, shell) in self.panes.values().filter_map(|p| Some((p, p.shell.as_ref()?))) {
            fds.push((shell.channel.lease.fd(),true,false));
            if p.open { fds.push((shell.channel.input.as_raw_fd(),true,false)); }
            if !p.queue.is_empty() { fds.push((shell.channel.output.as_raw_fd(),true,true)); }
        }
        Ok(fds)
    }

    /// When a hidden pane's next state may go (one changed since its last).
    fn deadline(&self, now: u64) -> Option<u64> {
        self.views.values().filter(|v| v.history.is_none() && !v.ended).filter_map(|v| {
            let p = self.panes.get(&v.key.pane)?;
            (Some((p.term.version(), v.top)) != v.made).then(|| v.sent.unwrap_or(0) + self.shown.wait(v.key.pane, now))
        }).min()
    }

    fn step(&mut self, now: u64, ready: &[(bool, bool)]) -> io::Result<bool> {
        let link = self.link.descriptors().len();
        let Some(got) = self.link.receive(now, &ready[..link])? else { return Ok(false) };
        for envelope in got {
            match envelope {
                Envelope::Call(c) => self.call(c.call, c.part, c.command, &c.params, now),
                Envelope::Cancel(c) => if let Some(at) = self.opening.iter().position(|(call, _)| *call == c.call) {
                    drop(self.opening.remove(at));
                    self.result(c.call, Outcome::Error("cancelled".into()));
                },
                _ => {}
            }
        }
        if ready[link].0 { let _ = (&self.woken).read(&mut [0; 64]); }
        self.opened();
        if ready[link + 1].0 && self.connection.lease.state()?.exit.is_some() { return Ok(false) }
        for (id, pane) in &mut self.panes {
            pane.pass(now)?;
            if std::mem::take(&mut pane.raised) { self.shown.follow(*id, now); }
        }
        self.panes.retain(|id, p| p.ended.is_none() || self.views.values().any(|v| v.key.pane == *id && !v.ended));
        self.trees();
        self.views(now);
        self.link.send(now, std::mem::take(&mut self.out))?;
        Ok(true)
    }

    fn result(&mut self, call: u64, outcome: Outcome) {
        self.out.push(Envelope::Result(EnvelopeResult { route: 0, call, outcome }));
    }

    fn notify(&mut self, notify: Notify) {
        let (part, id) = notify.id();
        self.out.push(Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }));
    }

    /// A call from the app: answered now, or (a terminal that opens) once it did. One it does not know is not supported.
    fn call(&mut self, call: u64, part: u16, command: u16, params: &[u8], now: u64) {
        let outcome = match api::Command::read(part, command, params) {
            Some(api::Command::Mux(value)) => self.mux(call, command, value, now),
            Some(api::Command::Pty(_)) => self.pty(command, params).map(|()| Some(Vec::new())),
            // No helper on the host: it says nothing of what host it is.
            Some(api::Command::Ssh(api::command::Ssh::Host(_))) => {
                let mut bytes = Vec::new();
                commands::SshHost::write_result(&api::SshHost::default(), &mut bytes);
                Ok(Some(bytes))
            }
            Some(api::Command::Local(api::command::Local::Power(_))) => Ok(Some(Vec::new())),
            _ => return self.result(call, Outcome::Unsupported),
        };
        match outcome {
            Ok(Some(bytes)) => self.result(call, Outcome::Ok(bytes)),
            Ok(None) => {}
            Err(why) => self.result(call, Outcome::Error(why)),
        }
    }

    /// A mux command: its result (none yet: a terminal that opens answers when it did).
    fn mux(&mut self, call: u64, command: u16, value: api::command::Mux, now: u64) -> Result<Option<Vec<u8>>, String> {
        use api::command::Mux;
        match value {
            Mux::Open(p) => {
                if let api::MuxKey::Backend(b) = &p.key && b.id != BACKEND { return Err(format!("backend {} is not known", b.id)) }
                self.trees.insert(p.object, (p.key, 0, Vec::new()));
            }
            Mux::Close(p) => drop(self.trees.remove(&p.object)),
            // A view's transfer: whole values here, sent again.
            Mux::Have(p) => if let Some(tree) = self.trees.get_mut(&p.object) { tree.2.clear() },
            Mux::GetHashes(p) => if let Some(tree) = self.trees.get_mut(&p.object) { tree.2.clear() },
            Mux::Cancel(_) => {}
            Mux::Create(p) => {
                if ![BACKEND, SESSION].contains(&p.parent) { return Err("a terminal of an ordinary SSH host is a window of its own".into()) }
                let command = match (p.directory, p.command) {
                    (None, command) => command,
                    (Some(directory), command) => Some(in_directory(&directory, command.as_deref())),
                };
                self.opening.push((call, (self.connection.open)(TERM, SIZE.0, SIZE.1, command)));
                self.opened();
                return Ok(None);
            }
            Mux::Kill(p) => self.pane(p.node)?.end(None),
            Mux::Dismiss(p) => {
                // Nothing on the host keeps a terminal of an ordinary session: it closes, as the app's plain shells did.
                let pane = self.pane(p.node)?;
                if !p.check { pane.end(None); }
                return Ok(Some(api::MuxDismissed { closed: !p.check, confirmation: false, detached: false }.encoded()));
            }
            Mux::Resize(p) => {
                let pane = self.pane(p.node)?;
                (pane.shell.as_ref().expect("a live terminal has its shell").resize)(p.cols, p.rows).map_err(|e| e.to_string())?;
                let reply = pane.reflow.resize(&mut pane.term, p.cols, p.rows);
                pane.queue.extend(reply);
            }
            Mux::Rename(p) => self.pane(p.node)?.name = (!p.name.is_empty()).then_some(p.name),
            Mux::Show(p) => {
                let pane = self.pane(p.pane)?;
                if p.shown { pane.alerts = 0; }
                let reply = pane.term.set_visible(p.shown);
                pane.queue.extend(reply);
                self.shown.show(p.pane, p.shown, p.at);
            }
            // Not mux.show: only how soon its states go, on this side's clock.
            Mux::Read(p) => { self.pane(p.pane)?; self.shown.follow(p.pane, now); }
            Mux::Focus(p) => {
                for (pane, on) in [(self.focus, false), (p.pane, true)] {
                    if let Some(pane) = pane.and_then(|id| self.panes.get_mut(&id)) {
                        let reply = term::focus(on, &pane.term.frame().display.modes);
                        pane.queue.extend(reply);
                    }
                }
                self.focus = p.pane;
            }
            _ => return Err(format!("mux command {command} is not served by an ordinary SSH host")),
        }
        Ok(Some(Vec::new()))
    }

    /// The terminal a window or pane node names.
    fn pane(&mut self, node: u16) -> Result<&mut Pane, String> {
        let id = if self.panes.contains_key(&node) { node } else { node.wrapping_add(1) };
        self.panes.get_mut(&id).filter(|p| p.ended.is_none()).ok_or_else(|| format!("node {node} is not known"))
    }

    /// The terminals that opened since: in the tree first, then their mux.create answered.
    fn opened(&mut self) {
        let mut context = Context::from_waker(&self.waker);
        let mut done = Vec::new();
        self.opening.retain_mut(|(call, future)| match future.as_mut().poll(&mut context) {
            Poll::Ready(shell) => { done.push((*call, shell)); false }
            Poll::Pending => true,
        });
        for (call, shell) in done {
            let outcome = shell.and_then(|shell| {
                let (window, pane) = (self.next, self.next.checked_add(1).ok_or_else(|| io::Error::other("the host's node ids are exhausted"))?);
                self.next = pane.checked_add(1).ok_or_else(|| io::Error::other("the host's node ids are exhausted"))?;
                let term = term::Term::new(term::Config { cols: SIZE.0, rows: SIZE.1, events: 4096, ..term::Config::default() });
                self.panes.insert(pane, Pane { shell: Some(shell), term, reflow: Reflow::default(), queue: VecDeque::new(), read: BTreeMap::new(), name: None, alerts: 0, raised: false, open: true, ended: None });
                Ok(api::MuxCreated { node: window, pane }.encoded())
            });
            // The tree that names it goes before the answer.
            self.trees();
            self.result(call, outcome.map_or_else(|e| Outcome::Error(e.to_string()), Outcome::Ok));
        }
    }

    fn pty(&mut self, command: u16, params: &[u8]) -> Result<(), String> {
        let unread = || format!("pty command {command}: its params do not read");
        match command {
            commands::PtyOpen::ID | commands::PtyHistory::ID => {
                let (key, history) = if command == commands::PtyOpen::ID { (api::PtyOpenParams::decode(params).ok_or_else(unread)?, None) } else {
                    let p = api::PtyHistoryParams::decode(params).ok_or_else(unread)?;
                    (api::PtyOpenParams { object: p.object, pane: p.pane, grid: None, above: None }, Some(p.range))
                };
                let pane = self.panes.get(&key.pane).ok_or_else(|| format!("pane {} is not known", key.pane))?;
                let value = history.as_ref().map_or(Ok(Vec::new()), |range| view::history(&pane.term, range).map(|h| h.encoded()))?;
                let events = pane.term.frame().events.1;
                self.views.insert(key.object, View { key, history, top: None, events, keyboard: term::Keyboard::default(), version: self.version, value, sent: None, made: None, ended: false, pushed: 0, listed: 0 });
            }
            commands::PtyClose::ID => drop(self.views.remove(&api::PtyCloseParams::decode(params).ok_or_else(unread)?.object)),
            commands::PtyHave::ID | commands::PtyGetHashes::ID => {
                let object = match api::Command::read(commands::PtyOpen::PART, command, params) {
                    Some(api::Command::Pty(api::command::Pty::Have(p))) => p.object,
                    Some(api::Command::Pty(api::command::Pty::GetHashes(p))) => p.object,
                    _ => return Err(unread()),
                };
                // Whole values here: the newest goes again.
                if let Some(v) = self.views.get_mut(&object) { (v.made, v.sent, v.pushed) = (None, None, 0); }
            }
            commands::PtyCancel::ID => {}
            _ => {
                let (views, panes) = (&mut self.views, &mut self.panes);
                let open = move |object| {
                    // Moved in (the closure runs once): what it gives borrows the part's maps, not the closure.
                    let (views, panes) = (views, panes);
                    let v = views.get_mut(&object).ok_or_else(|| format!("pty object {object} is not open"))?;
                    if v.history.is_some() { return Err(format!("pty object {object} is read-only history")); }
                    let p = panes.get_mut(&v.key.pane).filter(|p| p.ended.is_none() && !v.ended).ok_or_else(|| format!("pty object {object}'s terminal ended"))?;
                    Ok((&mut p.term, &mut v.keyboard, &mut v.top, None))
                };
                let (object, input) = view::apply(command, params, open).ok_or_else(|| format!("pty command {command} is not served"))??;
                let pane = self.panes.get_mut(&self.views[&object].key.pane).expect("an applied view's terminal");
                pane.raised |= matches!(input, Input::Typed(_));
                let (Input::Typed(bytes) | Input::Bytes(bytes)) = input;
                pane.queue.extend(bytes);
            }
        }
        Ok(())
    }

    /// The open mux values that changed since sent.
    fn trees(&mut self) {
        let (backends, tree) = (self.backends(), self.tree());
        let mut changed = Vec::new();
        for (object, (key, version, sent)) in &mut self.trees {
            let value = match key { api::MuxKey::Backends => backends.encoded(), _ => tree.encoded() };
            if &value == sent { continue }
            (*version, *sent) = (*version + 1, value);
            changed.push(match key {
                api::MuxKey::Backends => notify::Mux::Backends(api::MuxBackendsState { object: *object, version: *version, backends: backends.clone() }),
                _ => notify::Mux::Tree(api::MuxTreeState { object: *object, version: *version, tree: tree.clone() }),
            });
        }
        changed.into_iter().for_each(|n| self.notify(Notify::Mux(n)));
    }

    /// Each view's events and newest state (a hidden pane's at its rate), a terminal's end once; history once.
    fn views(&mut self, now: u64) {
        let (mut sent, busy) = (Vec::new(), self.link.busy());
        for (id, v) in self.views.iter_mut().filter(|(_, v)| !v.ended) {
            let Some(p) = self.panes.get(&v.key.pane) else { continue };
            if v.history.is_some() {
                if v.sent.is_none() {
                    (v.version, v.sent) = (v.version + 1, Some(now));
                    let history = api::PtyHistory::decode(&v.value).expect("a history object holds its sealed rows");
                    sent.push(notify::Pty::History(api::PtyHistoryUpdate { object: *id, version: v.version, history }));
                }
                continue;
            }
            for unit in p.term.events(v.events) {
                let term::Unit::Event { position, event, .. } = unit else { unreachable!("a terminal's events are events") };
                let fresh = |limit: u64| now.saturating_sub(p.read.get(&position).copied().unwrap_or(now)) <= limit;
                if let Some(what) = view::happened(event, &p.term).filter(|what| fresh(view::limit(what))) {
                    sent.push(notify::Pty::Event(api::PtyEvent { object: Some(*id), position, what }));
                }
            }
            v.events = p.term.frame().events.1;
            // Its history after its states, one batch on the link at a time (`surface::open`, like its states), and only
            // while its newest state is taken: a batch sent while one flies takes the link's pace before the next state
            // (spec mosh.md:47-48: the main view first, scrollback after).
            if v.pushed < v.listed && crate::surface::open(&busy, 0, &Notify::Pty(notify::Pty::History(api::PtyHistoryUpdate { object: *id, ..Default::default() })))
                && crate::surface::open(&busy, 0, &Notify::Pty(notify::Pty::State(api::PtyUpdate { object: *id, ..Default::default() })))
                && let Some(history) = view::unsent(&p.term, v.pushed, v.listed) {
                v.pushed = history.range.end;
                sent.push(notify::Pty::History(api::PtyHistoryUpdate { object: *id, version: v.version, history }));
            }
            // Its last state not taken yet: none made now (`surface::open`).
            if !crate::surface::open(&busy, 0, &Notify::Pty(notify::Pty::State(api::PtyUpdate { object: *id, ..Default::default() }))) { continue }
            let (state, final_state, status) = match p.ended {
                None => {
                    let made = Some((p.term.version(), v.top));
                    if made == v.made || now < v.sent.unwrap_or(0) + self.shown.wait(v.key.pane, now) { continue }
                    v.made = made;
                    (Some(p.reflow.state(&p.term, v.top, false, None)), None, None)
                }
                // Its last state, kept until the view closes.
                Some(status) => { v.ended = true; (None, Some(p.reflow.state(&p.term, v.top, true, None)), status) }
            };
            let value = state.as_ref().or(final_state.as_ref()).map_or_else(Vec::new, api::PtyState::encoded);
            if !v.ended && value == v.value { continue }
            (v.version, v.value, v.sent) = (v.version.max(self.version) + 1, value, Some(now));
            v.listed = state.as_ref().and_then(|s| s.history_blocks.last()).map_or(v.listed, |b| b.end);
            self.version = v.version;
            sent.push(notify::Pty::State(api::PtyUpdate { object: *id, version: v.version, state, final_state, status }));
        }
        sent.into_iter().for_each(|n| self.notify(Notify::Pty(n)));
    }

    /// Its one backend, listed with its multiplexer as a helper lists native's (multiplexers.list: no version, no
    /// program): the app takes backends with no multiplexers as not listed yet.
    fn backends(&self) -> api::MuxBackends {
        let native = api::MuxBackend { id: BACKEND, kind: api::MuxKind::NATIVE, name: "native".into(), external: false, target: None, default: true, policy: api::MuxPolicy::PROMPT };
        let listed = api::MuxMultiplexer { kind: api::MuxKind::NATIVE, version: None, external: false, program: None };
        api::MuxBackends { multiplexers: vec![listed], backends: vec![native], ..Default::default() }
    }

    /// Its terminals in the order they opened, each a window of its own (collapsed: the session shows the pane).
    fn tree(&self) -> api::MuxTree {
        let windows: Vec<api::MuxWindow> = self.panes.iter().filter(|(_, p)| p.ended.is_none()).map(|(id, p)| {
            let d = p.term.frame().display;
            let meta = p.term.meta();
            let directory = meta.directory().map(String::into_bytes);
            let layout = api::MuxLayout { x: 0, y: 0, cols: d.cols, rows: d.rows, cell: api::MuxCell::Pane(api::MuxCellPane { id: *id }), divider: None };
            let alerts = api::MuxAlerts { activity: p.alerts & mux::ACTIVITY != 0, bell: p.alerts & mux::BELL != 0, attention: p.alerts & mux::ATTENTION != 0, unknown: 0 };
            let pane = api::MuxPane { id: *id, title: p.name.clone().unwrap_or_else(|| meta.title.clone()), directory, cols: d.cols, rows: d.rows,
                alerts: alerts.clone(), agent: None, chat: None, activity: None, detached: false, client: None, target: None, ssh: None, hidden: false, foreground: Vec::new(), busy: None, chat_process: None };
            api::MuxWindow { id: id - 1, name: String::new(), renamed: false, active: Some(*id), zoomed: false, alerts, detached: false, layout: Some(layout.clone()), panes: vec![pane],
                target: None, collapsed: true, numbered: false, visible: Some(layout) }
        }).collect();
        let active = windows.last().map(|w| w.id);
        let session = api::MuxSession { id: SESSION, name: self.destination.clone(), active, detached: false, windows, target: None };
        api::MuxTree { active: Some(SESSION), sessions: vec![session], focus: self.focus.filter(|f| self.panes.get(f).is_some_and(|p| p.ended.is_none())), detached: Vec::new(), key: None }
    }
}

impl Pane {
    /// Ended (`status`): its shell let go, which closes its channel and tells its ssh to end.
    fn end(&mut self, status: Option<i32>) {
        self.shell = None;
        self.ended = Some(status);
    }

    /// Its output read into its terminal, what waits for its program written, its end (its lease's word once its
    /// output ended: a channel closed, a PTY whose last program left).
    fn pass(&mut self, now: u64) -> io::Result<()> {
        let Some(shell) = &mut self.shell else { return Ok(()) };
        let mut chunk = [0; 1 << 16];
        for _ in 0..16 {
            if !self.open { break }
            match shell.channel.input.read(&mut chunk) {
                Ok(0) => self.open = false,
                Ok(n) => {
                    let reply = self.term.feed(&chunk[..n]);
                    self.queue.extend(reply);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // A PTY whose program side closed reads EIO.
                Err(_) => self.open = false,
            }
        }
        let (floor, end) = self.term.frame().events;
        let from = self.read.last_key_value().map_or(floor, |(p, _)| p + 1);
        let alerts = self.term.events(from).fold(0, |flags, unit| match unit {
            term::Unit::Event { event: term::Event::Bell, .. } => flags | mux::BELL,
            term::Unit::Event { event: term::Event::Notify { .. }, .. } => flags | mux::ATTENTION,
            _ => flags,
        });
        self.alerts |= alerts;
        // Every event a program makes raises its pane (spec mosh.md:29): a bell, a notification, a copy, a step.
        self.raised |= from < end;
        self.read.extend((from..end).map(|position| (position, now)));
        self.read.retain(|position, _| *position >= floor);
        for _ in 0..self.queue.len() {
            match shell.channel.output.write(self.queue.make_contiguous()) {
                Ok(n) => drop(self.queue.drain(..n)),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => self.queue.clear(),
            }
            if self.queue.is_empty() { break }
        }
        if let Some(exit) = shell.channel.lease.state()?.exit.filter(|_| !self.open) {
            self.end(match exit { Exit::Status(status) => i32::try_from(status).ok(), _ => None });
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "plain.test.rs"]
mod tests;
