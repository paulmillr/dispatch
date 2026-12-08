//! herdr's API: JSON lines. Every request is its own connection; replies and events say what they are, so all come
//! back on the control channel. A `session_snapshot` is the whole state; a driving adapter asks for one after
//! events, one at a time. An `events.subscribe` connection stays open for events and replaces the previous one.
//! Terminal output comes on each attached pane's own stream as `terminal.frame` lines.
use crate::json::{self, Items, Value};
use crate::{
    Adapter, Agent, Axis, Backend, Body, Cell, Channel, Command, Error, Id, Keys, Layout, Model,
    History, Out, Pane, Scroll, Session, State, Window, simd,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn split_path(key:&str)->Option<Vec<bool>> {
    let mut parts=key.split('_');if parts.next()? != "split"||parts.next()?.parse::<i64>().is_err(){return None}let path=parts.next()?;if parts.next().is_some(){return None}if path=="root"{return Some(Vec::new())}if path.is_empty(){return None}path.bytes().map(|b|match b{b'0'=>Some(false),b'1'=>Some(true),_=>None}).collect()
}
pub mod binary;
pub mod observer;
pub mod watch;
pub mod drive;

/// Events after which the state is asked for again (agent states come per pane, see `subscribe`), as upstream 
/// rpc.rs observe() asks a modern herdr: `pane.updated` is how a pane's new directory and title arrive (a `cd`).
const EVENTS: [&str; 21] = [
    "workspace.created",
    "workspace.updated",
    "workspace.metadata_updated",
    "workspace.renamed",
    "workspace.closed",
    "workspace.moved",
    "workspace.reordered",
    "workspace.focused",
    "tab.created",
    "tab.renamed",
    "tab.closed",
    "tab.moved",
    "tab.focused",
    "pane.created",
    "pane.closed",
    "pane.moved",
    "pane.focused",
    "pane.updated",
    "pane.exited",
    "pane.agent_detected",
    "layout.updated",
];

#[derive(Debug, Default)]
pub struct Herdr {
    drive: bool,
    detached: BTreeSet<Id>,
    /// A verified relocated window follows its original first terminal through native tab changes.
    pin: Option<(Id,String)>,
    /// Where its workspaces go.
    backend: Id,
    keys: Keys,
    /// Request ids so far.
    requests: u64,
    /// The newest frame of each attached pane.
    frames: BTreeMap<Id, u64>,
    /// Panes whose terminal herdr said ended (its program exited, or it is gone): not an attach another client took.
    ended: BTreeSet<Id>,
    grids: BTreeMap<Id,(u16,u16)>,
    full: BTreeSet<Id>,
    protocol: u32,
    /// herdr's current pane id of each pane (it changes when the pane moves; the terminal id, our key, stays).
    names: BTreeMap<Id, String>,
    /// Each pane's history as herdr last said (its snapshot's `scroll`).
    histories: BTreeMap<Id, History>,
    /// herdr pane ids the open subscription watches for agent states and scrolls.
    watched: Vec<String>,
    /// Driving: a snapshot is on its way; something changed since it was asked for.
    asking: bool,
    /// Panes whose seek herdr has not answered yet (`seeking`), and those answered while that snapshot was on its way
    /// (`seeked`): a snapshot's position for them is from before the seek, so theirs stays the asked one.
    seeking: BTreeSet<Id>,
    seeked: BTreeSet<Id>,
    stale: bool,
}

impl Herdr {
    /// The server pane id is distinct from its stable terminal identity.
    pub fn name(&self,id:Id)->Option<&str>{self.names.get(&id).map(String::as_str)}
    pub fn attached(&self,id:Id)->bool{self.frames.contains_key(&id)}
    pub fn ended(&self,id:Id)->bool{self.ended.contains(&id)}
    /// Where its history is, as herdr last said; none until it said.
    pub fn history(&self,id:Id)->Option<History>{self.histories.get(&id).copied()}
    /// A seek asked of herdr (`offset` rows back from the bottom) is the pane's position from now, within its history,
    /// until herdr says otherwise (its scroll_changed, a snapshot): the last scroll wins (mosh.md "Small things").
    pub fn seek(&mut self,id:Id,offset:u64){
        if let Some(history)=self.histories.get_mut(&id){history.offset=offset.min(history.max);}
        self.seeking.insert(id);
    }
    /// herdr answered `id`'s seek (its pane.scroll ended, however): a snapshot asked from now says what herdr says; one
    /// already on its way was asked before, so the seek holds through it.
    pub fn sought(&mut self,id:Id){if self.seeking.remove(&id)&&self.asking{self.seeked.insert(id);}}
    /// `drive`: subscribe and ask for snapshots; otherwise only follow (someone else drives). Its workspaces go into
    /// `backend` (the host made it).
    pub fn new(drive: bool, backend: Id) -> Self {
        Self {
            drive,
            backend,
            ..Self::default()
        }
    }
    /// Retain daemon nodes while releasing only this helper's terminal controllers (upstream close::Detach).
    pub fn detach(&mut self, model: &mut Model, id: Id, detached: bool) -> Result<(), Error> {
        if id != self.backend && self.keys.key(id).is_none() { return Err(Error::Unknown); }
        if detached { self.detached.insert(id); }
        else {
            let mut at = Some(id);
            for _ in 0..model.nodes().len() {
                let Some(id) = at else { break };
                self.detached.remove(&id);
                at = model.node(id).and_then(|node| node.parent);
            }
        }
        self.retained(model);
        Ok(())
    }
    fn retained(&mut self, model: &mut Model) {
        self.detached.retain(|id| model.node(*id).is_some());
        let nodes = model.nodes().iter().filter_map(|(&id, _)| {
            if self.keys.key(id).is_none() { return None; }
            let mut at = Some(id);
            for _ in 0..model.nodes().len() {
                let Some(current) = at else { break };
                if self.detached.contains(&current) { return Some((id, true)); }
                at = model.node(current).and_then(|node| node.parent);
            }
            Some((id, false))
        }).collect::<Vec<_>>();
        for (id, detached) in nodes {
            match model.node(id).map(|node| &node.body) {
                Some(Body::Session(_)) => { model.set(id, |value: &mut Session| &mut value.detached, detached); },
                Some(Body::Window(_)) => { model.set(id, |value: &mut Window| &mut value.detached, detached); },
                Some(Body::Pane(_)) => { model.set(id, |value: &mut Pane| &mut value.detached, detached); },
                _ => {},
            }
        }
    }
    fn pane(&self, _model: &Model, id: Id) -> Result<String, Error> {
        self.names.get(&id).cloned().ok_or(Error::Unknown)
    }
    /// Every known pane, including hidden panes. The caller supplies public-read policy; shown is the model union.
    pub fn observations(&self, model: &Model, source: u64, interval: u64) -> Vec<watch::Spec> {
        self.names
            .iter()
            .filter_map(|(id, target)| {
                let Body::Pane(pane) = &model.node(*id)?.body else {
                    return None;
                };
                Some(watch::Spec {
                    source,
                    pane: *id,
                    terminal: self.keys.key(*id)?.to_owned(),
                    target: target.clone(),
                    protocol: self.protocol,
                    cols: pane.cols,
                    rows: pane.rows,
                    shown: model.hint(*id)?.shown,
                    interval,
                })
            })
            .collect()
    }
    fn request(&mut self, method: &str, params: &str, out: &mut Vec<Out>) {
        self.requests = self.requests.checked_add(1).expect("Herdr request counter exhausted");
        let line = format!(
            r#"{{"id":"{}","method":"{method}","params":{{{params}}}}}"#,
            self.requests
        );
        out.push(Out::Write(Channel::Control, line.into_bytes()));
    }
    fn snapshot(&mut self, out: &mut Vec<Out>) {
        if !self.drive || self.asking {
            self.stale = self.asking;
            return;
        }
        (self.asking, self.stale) = (true, false);
        self.request("session.snapshot", "", out);
    }
    /// The events, and each pane's agent state and scroll (herdr reports those per pane only).
    fn subscribe(&mut self, panes: Vec<String>, out: &mut Vec<Out>) {
        let mut items: Vec<String> = EVENTS
            .iter()
            .map(|name| format!(r#"{{"type":"{name}"}}"#))
            .collect();
        for pane in &panes {
            for kind in ["agent_status_changed", "scroll_changed"] {
                items.push(format!(r#"{{"type":"pane.{kind}","pane_id":{}}}"#, quote(pane)));
            }
        }
        self.watched = panes;
        self.request(
            "events.subscribe",
            &format!(r#""subscriptions":[{}]"#, items.join(",")),
            out,
        );
    }
    /// The whole state: every workspace, tab and pane herdr has, nothing else of ours.
    fn apply(
        &mut self,
        model: &mut Model,
        snapshot: Value,
        out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        self.protocol = snapshot
            .get("protocol")
            .and_then(Value::u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        fn text<'a>(value: Value<'a>, key: &str) -> Option<&'a str> {
            value.get(key).and_then(Value::str)
        }
        let list = |key: &str| snapshot.get(key).map(Value::array).unwrap_or_default();
        if let Some((id,terminal))=&self.pin {
            if let Some(key)=list("panes").find(|pane|text(*pane,"terminal_id")==Some(terminal)).and_then(|pane|text(pane,"tab_id")) {
                if self.keys.id(key).is_some_and(|other|other!=*id){return Err(Error::Malformed)}
                if self.keys.key(*id)!=Some(key){
                    if let Some(old)=self.keys.keys.insert(*id,key.into()){self.keys.ids.remove(&old);}
                    self.keys.ids.insert(key.into(),*id);
                }
            }
        }
        let mut present = BTreeSet::new();
        let mut terminals = BTreeMap::new();
        for pane in list("panes") {
            let (Some(key), Some(terminal)) = (text(pane, "pane_id"), text(pane, "terminal_id"))
            else {
                continue;
            };
            let node = || (terminal.to_owned(), Body::Pane(Pane::default()));
            // herdr describes it: never the model's last ids (`Keys::described`); past them it is not shown.
            let Some(id) = self.keys.described(model, terminal, node) else { continue };
            let title = text(pane, "label")
                .or_else(|| text(pane, "title"))
                .unwrap_or_default();
            let directory = text(pane, "cwd").unwrap_or_default();
            let agent = agent(pane);
            model.set(id, |p: &mut Pane| &mut p.title, title);
            model.set(id, |p: &mut Pane| &mut p.directory, directory);
            model.set(id, |p: &mut Pane| &mut p.agent, agent);
            let number = |key| pane.get("scroll")?.get(key).and_then(Value::u64);
            if let (Some(offset), Some(max)) = (number("offset_from_bottom"), number("max_offset_from_bottom")) {
                // A snapshot asked before herdr answered a seek of this pane says where it was then: the seek stays.
                let offset = if self.seeking.contains(&id) || self.seeked.contains(&id) { self.histories.get(&id).map_or(offset, |h| h.offset).min(max) } else { offset };
                self.histories.insert(id, History { offset, max });
            }
            if self.names.get(&id).map(String::as_str) != Some(key) {
                self.names.insert(id, key.to_owned());
            }
            terminals.insert(key, id);
            present.insert(terminal);
        }
        let layouts: BTreeMap<&str, Value> = list("layouts")
            .filter_map(|layout| Some((text(layout, "tab_id")?, layout)))
            .collect();
        let mut tabs: BTreeMap<&str, Vec<Id>> = BTreeMap::new();
        for tab in list("tabs") {
            let (Some(key), Some(workspace)) = (text(tab, "tab_id"), text(tab, "workspace_id"))
            else {
                continue;
            };
            let id = (self.keys).node(model, key, || {
                (key.to_owned(), Body::Window(Window::default()))
            });
            let siblings = tabs.entry(workspace).or_default();
            siblings.push(id);
            // herdr labels a tab with its number until someone names it.
            let number = siblings.len().to_string();
            let layout = layouts.get(key).copied();
            let tree = layout.and_then(|layout| {
                let mut leaves = layout.get("panes").map(Value::array).unwrap_or_default();
                tree(layout, &mut Vec::new(), &mut leaves, &terminals)
            });
            let active =
                layout.and_then(|layout| terminals.get(text(layout, "focused_pane_id")?).copied());
            let zoomed = layout
                .and_then(|layout| layout.get("zoomed")?.bool())
                .unwrap_or(false);
            let name = text(tab, "label").unwrap_or_default();
            // An attached pane is drawn at its stream's size; the others at their place's.
            let sizes = tree.as_ref().map(Layout::sizes).unwrap_or_default();
            // The layout first: the active pane must be one of its panes by then.
            model.set(id, |w: &mut Window| &mut w.layout, tree);
            model.set(id, |w: &mut Window| &mut w.active, active);
            model.set(id, |w: &mut Window| &mut w.zoomed, zoomed);
            model.set(id, |w: &mut Window| &mut w.name, name);
            model.set(id, |w: &mut Window| &mut w.renamed, name != number);
            for (pane, cols, rows) in sizes
                .into_iter()
                .filter(|(pane, ..)| !self.frames.contains_key(pane))
            {
                model.resize(pane, cols, rows);
            }
            present.insert(key);
        }
        let mut ours = Vec::new();
        for workspace in list("workspaces") {
            let Some(key) = text(workspace, "workspace_id") else {
                continue;
            };
            let session = || (key.to_owned(), Body::Session(Session::default()));
            let Some(id) = self.keys.described(model, key, session) else { continue };
            let windows = tabs.remove(key).unwrap_or_default();
            let active = text(workspace, "active_tab_id").and_then(|tab| self.keys.id(tab));
            let name = text(workspace, "label").unwrap_or_default();
            model.set(id, |s: &mut Session| &mut s.windows, windows);
            model.set(id, |s: &mut Session| &mut s.active, active);
            model.set(id, |s: &mut Session| &mut s.name, name);
            ours.push(id);
            present.insert(key);
        }
        let gone: Vec<Id> = self
            .keys
            .ids()
            .filter(|(key, _)| !present.contains(*key))
            .map(|(_, id)| id)
            .collect();
        for id in gone {
            model.remove(id);
            self.frames.remove(&id);
            self.names.remove(&id);
            self.histories.remove(&id);
            self.seeking.remove(&id);
            self.ended.remove(&id);
        }
        if !self.keys.ids().all(|(_, id)| model.node(id).is_some()) {
            self.keys.prune(model);
        }
        let focus = text(snapshot, "focused_workspace_id").and_then(|key| self.keys.id(key));
        let keys = &self.keys;
        model.edit(self.backend, |backend: &mut Backend| {
            backend.sessions.retain(|id| keys.key(*id).is_none());
            backend.sessions.extend(&ours);
            backend.active = focus.or(backend.active);
        });
        self.retained(model);
        if self.drive {
            let panes: Vec<String> = terminals.into_keys().map(str::to_owned).collect();
            if panes != self.watched {
                self.subscribe(panes, out);
            }
        }
        Ok(())
    }
    /// A parsed public API control value; callers choose the transport's failure policy.
    fn control(
        &mut self,
        model: &mut Model,
        value: Value,
        out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        if value.get("event").is_some() {
            self.snapshot(out);
            return Ok(());
        }
        let result = value.get("result");
        match result
            .and_then(|result| result.get("type"))
            .and_then(Value::str)
        {
            Some("session_snapshot") => {
                self.asking = false;
                // Whatever the answer is, it ends the request a seek's hold lasted for.
                let applied = result
                    .and_then(|result| result.get("snapshot"))
                    .ok_or(Error::Malformed)
                    .and_then(|snapshot| self.apply(model, snapshot, out));
                self.seeked.clear();
                applied?;
                if self.stale {
                    self.snapshot(out);
                }
            }
            Some("subscription_started") => self.snapshot(out),
            _ if let Some(error) = value.get("error") => {
                if error.get("code").and_then(Value::str) == Some("events_lost") {
                    self.watched.push(String::new());
                }
                self.asking = false;
                self.seeked.clear();
                self.snapshot(out);
            }
            _ => {}
        }
        Ok(())
    }

    fn frame(&mut self, model: &mut Model, pane: Id, frame: Value) -> Result<(), Error> {
        match frame.get("type").and_then(Value::str) {
            Some("terminal.frame") => {}
            Some("terminal.closed") => {
                self.frames.remove(&pane);
                // As upstream 2dc162c9 native.rs Decoder::frame names a terminal's own end ("closed").
                let reason = frame.get("reason").and_then(Value::str).unwrap_or_default();
                let words: Vec<_> = reason.split(' ').filter(|word| !word.is_empty()).collect();
                if matches!(words.as_slice(), ["terminal", _, "exited"])
                    || reason.starts_with("terminal attach ended: terminal ") && reason.ends_with(" not found") {
                    self.ended.insert(pane);
                }
                return Ok(());
            }
            _ => return Ok(()),
        }
        let number = |key| frame.get(key).and_then(Value::u64).ok_or(Error::Malformed);
        let seq = number("seq")?;
        if self.frames.get(&pane).is_some_and(|last| seq <= *last) {
            return Ok(());
        }
        let width=number("width")?;let height=number("height")?;
        if width==0||height==0||frame.get("encoding").and_then(Value::str)!=Some("ansi"){return Err(Error::Malformed)}
        if self.grids.get(&pane).is_some_and(|&(cols,rows)|width!=u64::from(cols)||height!=u64::from(rows)){return Ok(())}
        let full=frame.get("full").and_then(Value::bool)==Some(true);
        if !self.frames.contains_key(&pane)&&!full{return Err(Error::Malformed)}
        if self.full.contains(&pane)&&!full{return Ok(())}
        let (cols, rows) = (u16::try_from(width).map_err(|_|Error::Malformed)?,u16::try_from(height).map_err(|_|Error::Malformed)?);
        let mut bytes=Vec::new();
        simd::base64(frame.get("bytes").and_then(Value::bytes).ok_or(Error::Malformed)?,&mut bytes)?;
        self.frames.insert(pane, seq);self.full.remove(&pane);
        model.resize(pane, cols, rows);
        model.output(pane).extend(bytes);Ok(())
    }
}

/// A pane's agent as herdr reports it: its name (shown name first), state, and the label shown for that state as
/// the message. herdr has no blocked kind or progress. No agent named and the state unknown: no agent.
fn agent(pane: Value) -> Option<Agent> {
    let text = |key| pane.get(key).and_then(Value::str);
    let status = text("agent_status").unwrap_or("unknown");
    let states = [
        ("idle", State::Idle),
        ("working", State::Working),
        ("blocked", State::Blocked),
        ("done", State::Done),
    ];
    let state = states
        .iter()
        .find(|(name, _)| *name == status)
        .map_or(State::Unknown, |(_, state)| *state);
    let app = text("display_agent").or(text("agent"));
    if app.is_none() && state == State::Unknown {
        return None;
    }
    let message = pane
        .get("state_labels")
        .and_then(|labels| labels.get(status)?.str());
    Some(Agent {
        state,
        app: app.unwrap_or_default().to_owned(),
        message: message.unwrap_or_default().to_owned(),
        ..Agent::default()
    })
}

fn quote(text: &str) -> String {
    let mut out = Vec::new();
    json::string(&mut out, text.as_bytes());
    String::from_utf8(out).unwrap()
}

/// herdr's binary splits (`split_<n>_root`, `split_<n>_<0|1 path>`) over its panes in order.
fn tree(
    layout: Value,
    path: &mut Vec<bool>,
    leaves: &mut Items,
    panes: &BTreeMap<&str, Id>,
) -> Option<Layout> {
    let rect = |value: Value| {
        // tmux's own bound (10000 a side), which a receiving helper holds a host's layouts to (parts/mux.rs `hosted`):
        // a rect past it is no layout, never a size cut to 16 bits.
        let n = |key| value.get("rect")?.get(key)?.u64().filter(|n| *n <= 10_000).map(|n| n as u16);
        Some((n("x")?, n("y")?, n("width")?, n("height")?))
    };
    let split = layout
        .get("splits")
        .map(Value::array)
        .unwrap_or_default()
        .find(|split| {
            let route=split.get("id").and_then(Value::str).and_then(split_path);
            route.as_ref() == Some(path) && path.len() < 64
        });
    let Some(split) = split else {
        let leaf = leaves.next()?;
        let (x, y, cols, rows) = rect(leaf)?;
        let pane = *panes.get(leaf.get("pane_id")?.str()?)?;
        return Some(Layout {
            x,
            y,
            cols,
            rows,
            cell: Cell::Pane(pane),
        });
    };
    let axis = if split.get("direction")?.str()? == "down" {
        Axis::Rows
    } else {
        Axis::Columns
    };
    let (x, y, cols, rows) = rect(split)?;
    path.push(false);
    let first = tree(layout, path, leaves, panes);
    *path.last_mut().unwrap() = true;
    let second = tree(layout, path, leaves, panes);
    path.pop();
    Some(Layout {
        x,
        y,
        cols,
        rows,
        cell: Cell::Split(axis, vec![first?, second?]),
    })
}

impl Adapter for Herdr {
    fn start(&mut self, _model: &mut Model, out: &mut Vec<Out>) {
        if self.drive {
            self.subscribe(Vec::new(), out);
            self.snapshot(out);
        }
    }
    fn receive(
        &mut self,
        model: &mut Model,
        channel: Channel,
        data: &[u8],
        out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        let json = json::parse(data)?;
        let value = json.root();
        if let Channel::Pane(pane) = channel {
            return self.frame(model, pane, value);
        }
        self.control(model, value, out)
    }
    fn sent(&mut self, _channel: Channel, _line: &[u8]) {}
    fn command(
        &mut self,
        model: &mut Model,
        command: Command,
        out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        let key = |id: Id| self.keys.key(id).map(str::to_owned).ok_or(Error::Unknown);
        let kind = |id: Id| match model.node(id).map(|node| &node.body) {
            Some(Body::Session(_)) => Ok(("workspace", "workspace_id")),
            Some(Body::Window(_)) => Ok(("tab", "tab_id")),
            Some(Body::Pane(_)) => Ok(("pane", "pane_id")),
            _ => Err(Error::Unknown),
        };
        // herdr names panes by pane id (it changes when a pane moves); terminals by terminal id (it stays).
        let pane_id = |id: Id| self.pane(model, id);
        let target = |id: Id| -> Result<String, Error> {
            let (kind, field) = kind(id)?;
            let value = if kind == "pane" {
                pane_id(id)?
            } else {
                key(id)?
            };
            Ok(format!(r#""{field}":{}"#, quote(&value)))
        };
        let stream = |pane: Id, line: String| {
            (self.frames.contains_key(&pane))
                .then(|| Out::Write(Channel::Pane(pane), line.into_bytes()))
        };
        match command {
            Command::Create { parent } if parent == self.backend => {
                self.request("workspace.create", "", out)
            }
            Command::Create { parent } => {
                let params = target(parent)?;
                self.request("tab.create", &params, out)
            }
            Command::Split { pane, axis } => {
                let direction = if axis == Axis::Columns {
                    "right"
                } else {
                    "down"
                };
                let params = format!(
                    r#"{},"direction":"{direction}""#,
                    target(pane)?.replace("pane_id", "target_pane_id")
                );
                self.request("pane.split", &params, out)
            }
            Command::Focus(id) | Command::Close(id) => {
                let (kind, verb) = (
                    kind(id)?.0,
                    if matches!(command, Command::Focus(_)) {
                        "focus"
                    } else {
                        "close"
                    },
                );
                let params = target(id)?;
                self.request(&format!("{kind}.{verb}"), &params, out)
            }
            Command::Rename { id, name } => {
                let params = format!(r#"{},"label":{}"#, target(id)?, quote(name));
                self.request(&format!("{}.rename", kind(id)?.0), &params, out)
            }
            Command::Resize { id, cols, rows } => {
                let line = format!(r#"{{"type":"terminal.resize","cols":{cols},"rows":{rows}}}"#);
                if kind(id)?.0!="pane"{return Err(Error::Unsupported)}
                if !self.grids.contains_key(&id){return Err(Error::Unknown)}
                // Upstream's owned controller accepts a resize before its first full frame.
                out.push(Out::Write(Channel::Pane(id),line.into_bytes()));
                self.grids.insert(id,(cols,rows));self.full.insert(id);
            }
            Command::Input { pane, bytes } => {
                let mut encoded = Vec::new();
                simd::encode(bytes, &mut encoded);
                let line = format!(
                    r#"{{"type":"terminal.input","bytes":"{}"}}"#,
                    String::from_utf8(encoded).unwrap()
                );
                out.push(stream(pane, line).ok_or(Error::Unknown)?);
            }
            Command::Scroll { pane, scroll } => {
                let Scroll { lines, page, column, row, modifiers } = scroll;
                let line = format!(
                    r#"{{"type":"terminal.scroll","direction":"{}","lines":{},"source":"{}","column":{column},"row":{row},"modifiers":{modifiers}}}"#,
                    if lines > 0 { "up" } else { "down" },
                    lines.unsigned_abs().min(u16::MAX.into()),
                    if page { "page_key" } else { "wheel" },
                );
                out.push(stream(pane, line).ok_or(Error::Unknown)?);
            }
            Command::Attach { pane, cols, rows } => {
                let target = key(pane)?;
                kind(pane)
                    .ok()
                    .filter(|(kind, _)| *kind == "pane")
                    .ok_or(Error::Unknown)?;
                self.frames.remove(&pane);self.grids.insert(pane,(cols,rows));self.full.insert(pane);
                out.push(Out::Open {
                    pane,
                    target,
                    cols,
                    rows,
                });
            }
            Command::Detach(pane) => {
                self.frames.remove(&pane).ok_or(Error::Unknown)?;
                out.push(Out::Close(pane));
            }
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
#[path = "herdr.test.rs"]
mod tests;

#[cfg(test)]
#[path = "herdr/binary.test.rs"]
mod binary_tests;

#[cfg(test)]
#[path = "herdr/observer.test.rs"]
mod observer_tests;

#[cfg(test)]
#[path = "herdr/watch.test.rs"]
mod watch_tests;

#[cfg(test)]
#[path = "herdr/drive.test.rs"]
mod drive_tests;
