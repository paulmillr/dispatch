//! tmux control mode (`tmux -C`/`-CC`): one control client is one session. Notifications that carry state are
//! applied as they come; replies are read through the format of the command that asked (ours, or another
//! client's we were told about with `sent`); a driving adapter subscribes and asks for a snapshot when a
//! notification leaves something unknown, one snapshot at a time.
mod command;
pub mod drive;
mod format;
pub use format::quote;
mod layout;
mod notify;
mod reply;
pub mod affinity;

use crate::{
    ACTIVITY, Adapter, BELL, Body, Cell, Channel, Command, Error, Id, Keys, Layout, Model, Out,
    Pane, Session, Window, simd,
};
use format::Field;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;

/// Our own queries. Free text goes last (a `|` in it stays its own); other text loses `|` and control bytes.
const SUBSCRIBE: [&str; 3] = [
    "refresh-client -f active-pane",
    r##"refresh-client -B "mux-panes:%*:#{pane_id}|#{pane_width}|#{pane_height}|#{s/[\001-\037\177|]/ /:pane_current_command}|#{s/[\001-\037\177|]/ /:pane_current_path}|#{pane_pid}|#{pid}|#{s/[\001-\037\177|]/ /:pane_tty}|#{s/[\001-\037\177]/ /:pane_title}""##,
    r##"refresh-client -B "mux-windows:@*:#{window_id}|#{window_raw_flags}|#{automatic-rename}|#{@dispatch-window}""##,
];
const SNAPSHOT: [&str; 5] = [
    r##"list-windows -F "#{window_id}|#{window_active}|#{pane_id}|#{window_raw_flags}|#{automatic-rename}|#{window_layout}|#{window_visible_layout}|#{s/[\001-\037\177]/ /:window_name}""##,
    r##"list-panes -s -F "#{pane_id}|#{pane_width}|#{pane_height}|#{pane_active}|#{pane_pid}|#{pid}|#{s/[\001-\037\177|]/ /:pane_tty}|#{s/[\001-\037\177|]/ /:pane_current_command}|#{s/[\001-\037\177|]/ /:pane_current_path}|#{s/[\001-\037\177]/ /:pane_title}""##,
    r##"display-message -p "#{session_id}|#{window_id}|#{pane_id}|#{pid}|#{client_pid}|#{s/[\001-\037\177]/ /:session_name}""##,
    r##"list-clients -F "#{client_width}|#{client_height}|#{session_id}|#{s/[\001-\037\177]/ /:client_name}""##,
    r##"list-windows -F "#{window_id}|#{window_active}|#{@dispatch-window}""##,
];

// A newly spawned pane's auto-name can still be tmux or the shell doing the final exec.
// For an explicitly started shell, don't expose those two placeholders as the initial label.
const NATIVE_WINDOWS: &str = r##"list-windows -F "#{window_id}|#{window_active}|#{pane_id}|#{window_raw_flags}|#{automatic-rename}|#{window_layout}|#{window_visible_layout}|#{s/[\001-\037\177]/ /:#{?#{&&:#{automatic-rename},#{&&:#{m/r:^/(usr/)?bin/(bash|dash|sh|zsh|fish|ksh|tcsh|csh)$,#{pane_start_command}},#{||:#{==:#{window_name},tmux},#{==:#{window_name},#{b:default-shell}}}}},#{b:pane_start_command},#{window_name}}}""##;

/// What one control stream may make the host hold: nodes (sessions, windows, panes, spaces), the lines read before its
/// session is known, and one reply block's bytes. A stream is another program's output: past these it is malformed.
pub(crate) const NODES: usize = 4096;
const EARLY: usize = 4096;
const REPLY: usize = 64 << 20;
const REUSE: usize = 256 << 10;
const SNAPSHOT_BYTES: usize = 8 << 20;
/// tmux's largest window, cells a side (WINDOW_MAXIMUM): a larger size from a stream is not tmux's.
pub(crate) const SIDE: u16 = 10000;

/// A tmux object id as tmux writes it: `sigil` (`$` session, `@` window, `%` pane) and a decimal number. Nothing else
/// from a stream becomes a key, so no key put into a command line can carry other text.
pub(crate) fn identity(key: &str, sigil: char) -> bool {
    key.strip_prefix(sigil).is_some_and(|number| (1..=10).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()))
}

/// What a reply's lines are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// Every window of the session (`list-windows`).
    Windows,
    /// Every pane of the session (`list-panes -s`).
    Panes,
    /// Some panes or windows (one window's panes, a subscription's value, `display-message -t`).
    Some,
    /// The client's session, window and pane (`display-message -p`).
    Current,
    /// Every client (`list-clients`).
    Clients,
    /// Nothing we read.
    Other,
}

#[derive(Clone, Debug)]
struct Query {
    scope: Scope,
    /// An unfiltered list with object IDs: only this can remove objects absent from its reply.
    complete: bool,
    fields: Vec<Option<Field>>,
    /// The field the command's target gives (`-t %3`).
    target: Option<(Field, Vec<u8>)>,
    /// The line it came in: tmux skips the rest of a line after a command fails.
    line: u64,
    /// The last query of our snapshot.
    last: bool,
    snapshot: bool,
}

#[derive(Debug, Default)]
pub struct Tmux {
    drive: bool,
    /// Where its session goes.
    backend: Id,
    keys: Keys,
    session: Option<Id>,
    /// Notifications can precede the initial session identity.
    early: Vec<Vec<u8>>,
    /// Terminal dimensions reported independently of outer layout rectangles.
    sized: BTreeSet<Id>,
    /// Replies to come, in order: each command gets one `%begin`..`%end` block.
    pending: VecDeque<Query>,
    /// The reply block being read: whether one is open and answers a client command, its `%begin` stamp, its lines
    /// (each after a `\n`). The buffers stay for the next block.
    reply: (Option<bool>, Vec<u8>, Vec<u8>),
    subscriptions: BTreeMap<String, Query>,
    /// Lines sent so far.
    lines: u64,
    /// Driving: a snapshot is on its way; something changed since it was asked for.
    asking: bool,
    stale: bool,
    /// The first line of the newest snapshot read into the model: what was written before it shows there.
    read: u64,
    snapshot: Option<Vec<(Query, Vec<u8>)>>,
    changing: Option<(String, String)>,
    groups: affinity::Groups,
    processes:BTreeMap<Id,(u32,u32)>,
    client:Option<(u32,u32)>,
    retained:bool,
    /// tmux 3.8 shares active panes across clients; each client keeps the panes it explicitly chose.
    chosen:BTreeMap<Id,Id>,
    steering:bool,
    native_window_labels: bool,
}

/// Native tmux identifiers from the control reply, before any local-kernel ownership policy.
#[derive(Clone,Copy,Debug)]
pub struct Process {pub pid:u32,pub server:u32,pub client:u32}

impl Tmux {
    /// Own mutations/creations/read waiters may update the chosen pane from their confirming snapshot.
    pub fn steering(&mut self, own:bool) { self.steering = own; }
    /// `drive`: send our own subscriptions and snapshot queries; otherwise only follow (someone else drives). Its
    /// session goes into `backend` (the host made it; the session clients of one server share one).
    pub fn new(drive: bool, backend: Id) -> Self {
        Self {
            drive,
            backend,
            ..Self::default()
        }
    }
    /// The native host correlates whole command replies, never a successful transport write.
    pub fn sequence(&self)->u64 {self.lines}
    /// A host retaining native work keeps its ids while the transport is replaced.
    pub fn retain(&mut self){self.retained=true;}
    pub fn native_window_labels(&mut self){self.native_window_labels=true;}
    pub fn process(&self,pane:Id)->Option<Process>{let (pid,server)=*self.processes.get(&pane)?;let (owner,client)=self.client?;(server==owner).then_some(Process{pid,server,client})}
    /// A line inside a command reply is pane text, even if it spells a control notification.
    pub fn replying(&self)->bool{self.reply.0.is_some()}
    pub fn starts(&self,data:&[u8])->bool{self.reply.0.is_none()&&data.starts_with(b"\x1bP")}
    pub fn ready(&self)->bool {self.session.is_some()&&!self.asking&&self.pending.is_empty()&&self.reply.0.is_none()}
    pub fn completed(&self,line:u64)->bool {!self.pending.iter().any(|query|query.line<=line)}
    /// A snapshot written after `line` is in the model: what `line` changed has been read back.
    pub fn fresh(&self,line:u64)->bool {self.read>line}
    pub fn refresh(&mut self,out:&mut Vec<Out>){self.snapshot(out);}
    pub fn request(&mut self,line:String,out:&mut Vec<Out>){self.write(line,out);}
    pub fn observed(&mut self,model:&mut Model,data:&[u8],out:&mut Vec<Out>)->Result<Vec<(u64,Result<Vec<u8>,Vec<u8>>)>,Error>{
        let mut receipts=Vec::new();
        self.receive_with(model,Channel::Control,data,out,&mut |receipt|{
            receipts.push((receipt.line,if receipt.status==drive::Status::Success{Ok(receipt.bytes.to_vec())}else{Err(receipt.bytes.to_vec())}));
        },&mut None)?;
        self.group(model);
        Ok(receipts)
    }
    fn write(&mut self, line: String, out: &mut Vec<Out>) {
        self.sent(Channel::Control, line.as_bytes());
        out.push(Out::Write(Channel::Control, line.into_bytes()));
    }
    /// Driving: ask for the whole session, or note that another snapshot is needed once this one arrives.
    fn snapshot(&mut self, out: &mut Vec<Out>) {
        if !self.drive || self.asking {
            self.stale = self.asking;
            return;
        }
        (self.asking, self.stale) = (true, false);
        self.snapshot = Some(Vec::new());
        let first = self.pending.len();
        for (index,line) in SNAPSHOT.into_iter().enumerate() {
            self.write(if index==0&&self.native_window_labels { NATIVE_WINDOWS } else { line }.into(), out);
        }
        for query in self.pending.iter_mut().skip(first) { query.snapshot = true; }
        self.pending.back_mut().unwrap().last = true;
    }
    /// Remove a window without deciding whether its panes closed or moved elsewhere.
    fn forget(&mut self, model: &mut Model, window: Id) {
        model.set(window, |w: &mut Window| &mut w.layout, None);
        model.remove(window);
        self.prune(model);
    }
    fn prune(&mut self, model: &Model) {
        self.keys.prune(model);
        self.sized.retain(|id| model.node(*id).is_some());
        self.processes.retain(|id,_|model.node(*id).is_some());
        self.chosen.retain(|window,pane| model.node(*window).is_some() && model.node(*pane).is_some_and(|node|node.parent == Some(*window)));
    }
    /// Keep this client's explicit pane unless its own mutation, or the pane leaving, changes it.
    fn active(&mut self, model:&mut Model, window:Id, pane:Id) {
        let pane = if let Some(chosen) = self.chosen.get_mut(&window) {
            if self.steering || model.node(*chosen).is_none_or(|node|node.parent != Some(window)) { *chosen = pane; }
            *chosen
        } else { pane };
        model.set(window, |w:&mut Window| &mut w.active, Some(pane));
    }
    /// The control client ended: all its nodes, including panes between windows, leave the model.
    fn end(&mut self, model: &mut Model) {
        self.snapshot = None;self.changing=None;self.early.clear();
        if self.retained{
            self.pending.clear();self.reply=(None,Vec::new(),Vec::new());self.asking=false;self.stale=false;self.subscriptions.clear();return
        }
        let ids: Vec<_> = self.keys.ids().map(|(_, id)| id).collect();
        for id in ids {
            model.remove(id);
        }
        self.prune(model);
        *self = Self {
            drive: self.drive,
            backend: self.backend,
            keys: std::mem::take(&mut self.keys),
            ..Self::default()
        };
    }
    /// Its physical owner ended, or an unpublished provisional client was replaced.
    pub fn clear(&mut self,model:&mut Model){let retained=self.retained;self.retained=false;self.end(model);self.retained=retained;}
    /// Control mode began (again): a driving adapter subscribes and asks for the session.
    fn restart(&mut self, model: &mut Model, out: &mut Vec<Out>) {
        self.end(model);
        if self.drive {
            for line in SUBSCRIBE {
                self.write(line.into(), out);
            }
            self.snapshot(out);
        }
    }
    /// The window for `key` (`@N`); a new one joins the session. None: not a window id, or past this client's nodes.
    fn window(&mut self, model: &mut Model, key: &str) -> Option<Id> {
        if !identity(key, '@') {
            return None;
        }
        if let Some(id) = self.keys.id(key).filter(|id| model.node(*id).is_some()) {
            return Some(id);
        }
        let name = self.scoped(key);
        let id = (self.keys).bounded(model, key, NODES, || (name, Body::Window(Window::default())))?;
        if let Some(session) = self.session {
            model.edit(session, |s: &mut Session| s.windows.push(id));
        }
        Some(id)
    }
    /// The pane for `key` (`%N`). None: not a pane id, or past this client's nodes.
    fn pane(&mut self, model: &mut Model, key: &str) -> Option<Id> {
        if !identity(key, '%') {
            return None;
        }
        if let Some(id) = self.keys.id(key).filter(|id| model.node(*id).is_some()) {
            return Some(id);
        }
        let name = self.scoped(key);
        (self.keys).bounded(model, key, NODES, || (name, Body::Pane(Pane::default())))
    }
    /// A window's or pane's key in the model: within its session (`$1:@2`, `$1:%3`), as a window linked into two
    /// sessions is in each.
    fn scoped(&self, key: &str) -> String {
        match self.session.and_then(|session| self.keys.key(session)) {
            Some(session) => format!("{session}:{key}"),
            None => key.to_owned(),
        }
    }
    /// A window's layouts (full, and visible when zoomed) and flags: its panes, their sizes, zoom, bell, activity.
    fn layout(
        &mut self,
        model: &mut Model,
        window: Id,
        full: &[u8],
        visible: &[u8],
    ) -> Result<bool, Error> {
        let mut key = String::new();
        let mut read = |text: &[u8]| {
            layout::parse(text, &mut |number| {
                key.clear();
                let _ = write!(key, "%{number}");
                self.pane(model, &key)
            })
        };
        // Unzoomed, the visible layout is the full one.
        let (full, visible) = (
            read(full)?,
            (visible != full).then(|| read(visible)).transpose()?,
        );
        let zoomed = visible.as_ref().is_some_and(|visible| {
            matches!(visible.cell, Cell::Pane(_)) && matches!(full.cell, Cell::Split(..))
        });
        // The zoomed pane has the window's size; the others keep theirs.
        let zoom = visible.as_ref().map(Layout::sizes).unwrap_or_default();
        let sizes = full.sizes().into_iter();
        let sizes = sizes.filter(|(pane, ..)| zoom.iter().all(|(zoomed, ..)| zoomed != pane));
        let sizes: Vec<_> = sizes.chain(zoom.iter().copied()).collect();
        let changed = model.node(window).is_none_or(|node| {
            !matches!(&node.body, Body::Window(w) if w.layout.as_ref() == Some(&full) && w.zoomed == zoomed)
        });
        model.set(window, |w: &mut Window| &mut w.layout, Some(full));
        model.set(window, |w: &mut Window| &mut w.zoomed, zoomed);
        for (pane, cols, rows) in sizes {
            if !self.sized.contains(&pane) {
                model.resize(pane, cols, rows);
            }
        }
        Ok(changed)
    }
    /// tmux's window flags (`#{window_raw_flags}`): `!` bell, `#` activity.
    fn flags(model: &mut Model, window: Id, flags: &[u8]) {
        model.flag(window, BELL, flags.contains(&b'!'));
        model.flag(window, ACTIVITY, flags.contains(&b'#'));
    }
    fn receive_with(
        &mut self,
        model: &mut Model,
        channel: Channel,
        data: &[u8],
        out: &mut Vec<Out>,
        receipt: &mut impl FnMut(drive::Receipt<'_>),
        boundary: &mut Option<drive::Boundary>,
    ) -> Result<(), Error> {
        if channel != Channel::Control {
            return Err(Error::Unknown);
        }
        // Over a pty a line ends in `\r\n`, sometimes `\r\r\n`: control mode escapes every `\r` it sends.
        let mut line = &data[..data
            .iter()
            .rposition(|b| *b != b'\r')
            .map_or(0, |at| at + 1)];
        // DCS `ESC P <digits> p`: control mode starts on this transport.
        if self.starts(line) {
            let rest=&line[2..];
            let start = rest
                .iter()
                .position(|b| *b == b'p')
                .ok_or(Error::Malformed)?;
            line = &rest[start + 1..];
            *boundary = Some(drive::Boundary::Start);
            self.restart(model, out);
        }
        if let (Some(ours), stamp, lines) = &mut self.reply {
            let end = [&b"%end "[..], b"%error "]
                .iter()
                .find_map(|end| line.strip_prefix(*end));
            if end != Some(stamp.as_slice()) {
                let limit = if *ours && self.pending.front().is_some_and(|q| q.snapshot) {
                    let held = self.snapshot.iter().flatten().map(|(_, bytes)| bytes.len()).sum::<usize>();
                    SNAPSHOT_BYTES.saturating_sub(held)
                } else { REPLY };
                if lines.len() + line.len() >= limit {
                    self.snapshot = None;
                    self.reply.2 = Vec::new();
                    return Err(Error::Malformed);
                }
                lines.push(b'\n');
                lines.extend_from_slice(line);
                return Ok(());
            }
            let ours = *ours;
            self.reply.0 = None;
            let lines = std::mem::take(&mut self.reply.2);
            if ours && let Some(query) = self.pending.pop_front() {
                if line.starts_with(b"%end ") {
                    let serial = query.line;
                    self.reply(model, query, &lines, out)?;
                    receipt(drive::Receipt {
                        line: serial,
                        status: drive::Status::Success,
                        bytes: lines.strip_prefix(b"\n").unwrap_or(&lines),
                    });
                    if lines.capacity() <= REUSE { self.reply.2 = lines; }
                    return Ok(());
                }
                if query.snapshot { self.snapshot = None; }
                let skipped = self
                    .pending
                    .iter()
                    .take_while(|next| next.line == query.line)
                    .count();
                receipt(drive::Receipt {
                    line: query.line,
                    status: drive::Status::Error,
                    bytes: lines.strip_prefix(b"\n").unwrap_or(&lines),
                });
                let skipped: Vec<_> = self.pending.drain(..skipped).collect();
                if query.last || skipped.iter().any(|query| query.last) {
                    self.asking = false;
                    if query.snapshot { self.snapshot(out); }
                }
                for query in skipped {
                    receipt(drive::Receipt {
                        line: query.line,
                        status: drive::Status::Skipped,
                        bytes: &[],
                    });
                }
            }
            if lines.capacity() <= REUSE { self.reply.2 = lines; }
            return Ok(());
        }
        // No source-owned node can be named correctly until its session is known.
        if (self.session.is_none() || self.changing.is_some())
            && !line.starts_with(b"%session-changed ")
            && !line.starts_with(b"%begin ")
            && !line.starts_with(b"%exit")
        {
            if self.early.len() >= EARLY || self.early.iter().map(Vec::len).sum::<usize>() + line.len() >= REPLY {
                return Err(Error::Malformed);
            }
            self.early.push(line.to_vec());
            return Ok(());
        }
        // Pane output is most of a control stream: straight to the pane.
        if let Some(rest) = line.strip_prefix(b"%output ") {
            let (pane, data) = rest.split_at(
                rest.iter()
                    .position(|b| *b == b' ')
                    .ok_or(Error::Malformed)?,
            );
            let pane = self
                .pane(model, std::str::from_utf8(pane).map_err(|_| Error::Malformed)?)
                .ok_or(Error::Malformed)?;
            return simd::unescape(&data[1..], model.output(pane));
        }
        if let Some(stamp) = line.strip_prefix(b"%begin ") {
            let ours = stamp
                .rsplit(|b| *b == b' ')
                .next()
                .and_then(|flags| flags.last())
                .filter(|f| f.is_ascii_digit())
                .ok_or(Error::Malformed)? & 1 == 1;
            let (open, begun, lines) = &mut self.reply;
            begun.clear();
            begun.extend_from_slice(stamp);
            lines.clear();
            *open = Some(ours);
            return Ok(());
        }
        self.notification(model, line, out, boundary)
    }
}

impl Adapter for Tmux {
    /// Start an already launched -C client. For -CC the opening DCS starts the adapter instead.
    fn start(&mut self, model: &mut Model, out: &mut Vec<Out>) {
        self.restart(model, out);
    }
    fn receive(
        &mut self,
        model: &mut Model,
        channel: Channel,
        data: &[u8],
        out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        if channel!=Channel::Control{return Err(Error::Unknown)}
        self.observed(model,data,out).map(|_|())
    }
    fn sent(&mut self, channel: Channel, line: &[u8]) {
        if channel == Channel::Control {
            self.ask(line);
        }
    }
    fn command(
        &mut self,
        model: &mut Model,
        command: Command,
        out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        let chosen = match &command {
            Command::Focus(pane) if matches!(model.node(*pane).map(|node|&node.body), Some(Body::Pane(_))) => {
                model.node(*pane).and_then(|node|node.parent).map(|window|(window,*pane))
            },
            _ => None,
        };
        let lines = command::lines(&self.keys, model, command)?;
        if let Some((window,pane)) = chosen { self.chosen.insert(window,pane); }
        for line in lines {
            self.write(line, out);
        }
        Ok(())
    }
    fn key(&self, id: Id) -> Option<&str> {
        self.keys.key(id)
    }
    fn id(&self, key: &str) -> Option<Id> {
        self.keys.id(key)
    }
}

#[cfg(test)]
#[path = "tmux.test.rs"]
mod tests;

#[cfg(test)]
#[path = "tmux/groups.test.rs"]
mod groups_tests;

#[cfg(test)]
#[path = "tmux/repair.test.rs"]
mod repair_tests;

#[cfg(test)]
#[path = "tmux/prefix.test.rs"]
mod prefix_tests;

#[cfg(test)]
#[path = "tmux/hostile.test.rs"]
mod hostile_tests;

#[cfg(test)]
#[path = "tmux/fuzz.test.rs"]
mod fuzz_tests;
