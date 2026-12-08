//! The sender's state: nodes with versions. Edits are staged; `commit` makes them one step and gives every node whose
//! unit changed that step's version. The tree hangs from the root: a container's unit names the exact version of
//! each child, so the root's unit at a version is that whole tree. `changes(since)` hands out the tree's units newer
//! than `since`, `snapshot` the whole tree.
use crate::{Id, Version, node::*};
use std::collections::{BTreeMap, BTreeSet};

/// The root is always node 0.
pub const ROOT: Id = 0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The step that last changed this node's unit: its body, a child's version, or its coming into the tree.
    pub version: Version,
    /// The container that holds it; None for the root and for nodes no container holds (yet).
    pub parent: Option<Id>,
    /// Its name as its multiplexer knows it (tmux `$1:@2`, a herdr terminal id), given at creation; unique within
    /// its backend, the same across reconnects. A backend's is its identity as the host knows it.
    pub key: String,
    pub body: Body,
}

/// A node as a receiver gets it: its key, its body and the exact version of each child it lists
/// (`Body::children`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    pub id: Id,
    pub version: Version,
    pub key: String,
    pub body: Body,
    pub versions: Vec<Version>,
}

/// A whole tree: the root's version (the tree's) and every node in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub version: Version,
    pub nodes: BTreeMap<Id, Unit>,
}

/// For the terminal state machine, in the order things happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Output(Id, Vec<u8>),
    Resized(Id, u16, u16),
    Closed(Id),
}

/// What a protocol needs to rank panes; not part of the synchronized state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hint {
    /// On the multiplexer's focus chain: root -> session -> window -> pane.
    pub focused: bool,
    /// At least one viewer shows it now.
    pub shown: bool,
    /// Latest visit (legacy `view` also records departure); caller's clock, 0 = never.
    pub viewed: u32,
    pub flags: u8,
    /// The pane's agent state: a protocol may raise priority on any change from idle; the app presents the rest.
    pub agent: Option<State>,
}

#[derive(Clone, Debug)]
pub struct Model {
    version: Version,
    nodes: BTreeMap<Id, Node>,
    /// The committed body of every node touched in the staged step (None: created in it).
    staged: BTreeMap<Id, Option<Body>>,
    /// The nodes in the tree at the last commit.
    tree: BTreeSet<Id>,
    /// A container's children changed in the staged step: the tree may have other nodes.
    moved: bool,
    next: Id,
    events: Vec<Event>,
    shown: BTreeSet<Id>,
    viewed: BTreeMap<Id, u32>,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    /// A model holding only the root, committed as version 1.
    pub fn new() -> Self {
        let mut model = Self {
            version: 0,
            nodes: BTreeMap::new(),
            staged: BTreeMap::from([(ROOT, None)]),
            tree: BTreeSet::new(),
            moved: true,
            next: ROOT,
            events: Vec::new(),
            shown: BTreeSet::new(),
            viewed: BTreeMap::new(),
        };
        model.nodes.insert(
            ROOT,
            Node {
                version: 0,
                parent: None,
                key: String::new(),
                body: Body::Root(Root::default()),
            },
        );
        model.commit();
        model
    }
    pub fn version(&self) -> Version {
        self.version
    }
    pub fn node(&self, id: Id) -> Option<&Node> {
        self.nodes.get(&id)
    }
    pub fn nodes(&self) -> &BTreeMap<Id, Node> {
        &self.nodes
    }
    /// Ids no node holds.
    pub fn free(&self) -> usize {
        usize::from(u16::MAX).saturating_sub(self.nodes.len())
    }
    /// A new node no container holds yet, named `key`. Ids are handed out in turn and come back after 65535 others.
    /// For the host's own nodes (its backends, the app's terminals); what another program describes goes through
    /// `try_create`.
    ///
    /// Why its `expect` is unreachable: what a program describes (a tmux stream's nodes: `Keys::bounded`; herdr's:
    /// `Keys::described`) is made only while `RESERVE` (4096) ids stay free. Of the host's own, a native terminal (3
    /// nodes) is made only while `native::ROOM` more stay free after it (the helper's `Native::create`, before its
    /// PTY opens), whoever asks and however many of them ended; what is left to come from the reserve is one backend
    /// per tmux stream, herdr server or tmux socket followed (each a live PTY, process or socket this helper holds:
    /// the descriptor limit bounds them) and one retained view per tmux selection
    /// a client hid, made only while `ROOM / 2` stay free (tmux/retained.rs `try_create`). No client or host route makes
    /// nodes here any other way: a host's trees are relayed, not built in this model.
    pub fn create(&mut self, key: &str, body: Body) -> Id {
        self.try_create(key, body, 0).expect("every node id is in use")
    }
    /// `create` while more than `reserve` ids stay free after it, else None: nodes a multiplexer's stream describes
    /// (`Keys::node`) leave room for the host's own, so no stream can take the last ids.
    pub fn try_create(&mut self, key: &str, body: Body, reserve: usize) -> Option<Id> {
        // The root's id is not one of the 65535.
        if self.nodes.len() + reserve > usize::from(u16::MAX) {
            return None;
        }
        let id = (0..u32::from(u16::MAX))
            .map(|step| ((u32::from(self.next) + step) % u32::from(u16::MAX) + 1) as Id)
            .find(|id| !self.nodes.contains_key(id))?;
        self.next = id;
        // New, even where a node of this id went in the same step.
        self.staged.insert(id, None);
        self.nodes.insert(
            id,
            Node {
                version: 0,
                parent: None,
                key: key.into(),
                body,
            },
        );
        self.settle(id, Vec::new(), None);
        Some(id)
    }
    /// A backend the host runs or reaches, named by its identity (`key`), in the root after the others; in front when
    /// none is.
    pub fn backend(&mut self, key: &str, backend: Backend) -> Id {
        let id = self.create(key, Body::Backend(backend));
        self.edit(ROOT, |root: &mut Root| {
            root.backends.push(id);
            root.active = root.active.or(Some(id));
        });
        id
    }
    /// Edit a node's body. Children it gains move here from their old container; children it drops are held by no
    /// container until another takes them; references to nodes that do not exist, or cannot be its children, are
    /// dropped. A pane's new size is reported as `Event::Resized`.
    pub fn update(&mut self, id: Id, edit: impl FnOnce(&mut Body)) {
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        // Most edits (a snapshot read again) change nothing: they stop here.
        let mut body = node.body.clone();
        edit(&mut body);
        if body == node.body {
            return;
        }
        let old = std::mem::replace(&mut node.body, body);
        let (before, size) = (old.children(), size(&old));
        self.staged.entry(id).or_insert(Some(old));
        self.settle(id, before, size);
    }
    /// After a body changed: drop references to missing nodes, nodes of another kind and an active node that is no
    /// child, report a new pane size, let go of dropped children and take the new ones from wherever they were.
    fn settle(&mut self, id: Id, before: Vec<Id>, old: Option<(u16, u16)>) {
        // Children that do not exist, cannot be children here, or are listed again go; the first of each stays.
        let (body, mut after) = (&self.nodes[&id].body, Vec::new());
        let children = body.children();
        let keep: Vec<bool> = (children.iter())
            .map(|child| {
                let fits = !after.contains(child)
                    && (self.nodes.get(child)).is_some_and(|c| body.holds(&c.body));
                if fits {
                    after.push(*child);
                }
                fits
            })
            .collect();
        let body = &mut self.nodes.get_mut(&id).unwrap().body;
        if after.len() != children.len() {
            let mut keep = keep.into_iter();
            body.retain(|_| keep.next().unwrap_or(false));
        }
        if let Some(active) = body.active().filter(|active| !after.contains(active)) {
            body.detach(active);
        }
        // A new size; 0x0 is no size known yet.
        if let Some((cols, rows)) = size(body).filter(|now| Some(*now) != old && *now != (0, 0)) {
            self.events.push(Event::Resized(id, cols, rows));
        }
        self.moved |= before != after;
        for child in before.iter().filter(|child| !after.contains(child)) {
            if self
                .nodes
                .get(child)
                .is_some_and(|node| node.parent == Some(id))
            {
                self.nodes.get_mut(child).unwrap().parent = None;
            }
        }
        for child in after {
            let old = self.nodes[&child].parent;
            if old != Some(id) {
                if let Some(old) = old {
                    self.touch(old);
                    self.nodes.get_mut(&old).unwrap().body.detach(child);
                }
                self.nodes.get_mut(&child).unwrap().parent = Some(id);
            }
        }
    }
    /// `update` for a node of one kind (`Session`, `Window`, ...); nodes of other kinds stay as they are.
    pub fn edit<T: Part>(&mut self, id: Id, edit: impl FnOnce(&mut T)) {
        self.update(id, |body| {
            if let Some(part) = T::of(body) {
                edit(part)
            }
        });
    }
    /// Set one field of a node of one kind (`|w: &mut Window| &mut w.name`). A field that holds `value` already
    /// stays as it is, and nothing is copied: a snapshot read again costs a comparison per field.
    pub fn set<T: Part, V: PartialEq<U>, U: Into<V>>(
        &mut self,
        id: Id,
        field: impl Fn(&mut T) -> &mut V,
        value: U,
    ) {
        let node = self.nodes.get_mut(&id);
        if node
            .and_then(|node| T::of(&mut node.body))
            .is_some_and(|part| *field(part) != value)
        {
            self.edit(id, |part: &mut T| *field(part) = value.into());
        }
    }
    /// A pane's size as the multiplexer draws it (both at once: one `Event::Resized`).
    pub fn resize(&mut self, pane: Id, cols: u16, rows: u16) {
        if self
            .nodes
            .get(&pane)
            .and_then(|node| size(&node.body))
            .is_some_and(|size| size != (cols, rows))
        {
            self.edit(pane, |p: &mut Pane| (p.cols, p.rows) = (cols, rows));
        }
    }
    /// Remove a node and everything it holds; panes report `Event::Closed`. The root stays.
    pub fn remove(&mut self, id: Id) {
        let Some(parent) = self
            .nodes
            .get(&id)
            .filter(|_| id != ROOT)
            .map(|node| node.parent)
        else {
            return;
        };
        if let Some(parent) = parent {
            self.update(parent, |body| body.detach(id));
        }
        self.drop(id);
    }
    fn drop(&mut self, id: Id) {
        for child in self.nodes[&id].body.children() {
            if self.nodes[&child].parent == Some(id) {
                self.drop(child);
            }
        }
        self.touch(id);
        if let Some(Node {
            body: Body::Pane(_),
            ..
        }) = self.nodes.remove(&id)
        {
            self.events.push(Event::Closed(id));
        }
        self.shown.remove(&id);
        self.viewed.remove(&id);
    }
    fn touch(&mut self, id: Id) {
        if !self.staged.contains_key(&id) {
            let committed = self.nodes.get(&id).map(|node| node.body.clone());
            self.staged.insert(id, committed);
        }
    }
    /// End the staged step: every node whose unit changed gets the next version: a changed body, a node that came
    /// into the tree (and everything under it), and every container above either (each names its children's
    /// versions). Returns that version, or the current one when nothing changed.
    pub fn commit(&mut self) -> Version {
        if self.staged.is_empty() {
            return self.version;
        }
        let version = self.version + 1;
        let staged = std::mem::take(&mut self.staged);
        let mut changed: Vec<Id> = (staged.into_iter())
            .filter(|(id, old)| {
                let body = self.nodes.get(id).map(|node| &node.body);
                body.is_some_and(|body| old.as_ref() != Some(body))
            })
            .map(|(id, _)| id)
            .collect();
        // A node that comes back into the tree is named again: a receiver may have let its old unit go.
        if std::mem::take(&mut self.moved) {
            let tree = self.tree();
            changed.extend(tree.iter().filter(|id| !self.tree.contains(id)));
            self.tree = tree.into_iter().collect();
        }
        for id in changed {
            let mut at = Some(id);
            for _ in 0..self.nodes.len() {
                let Some(node) = at.and_then(|id| self.nodes.get_mut(&id)) else {
                    break;
                };
                if node.version == version {
                    break;
                }
                (node.version, at) = (version, node.parent);
                self.version = version;
            }
        }
        self.version
    }
    /// The tree's nodes from the root, each before its children.
    fn tree(&self) -> Vec<Id> {
        let (mut order, mut open) = (Vec::new(), vec![ROOT]);
        for _ in 0..=self.nodes.len() {
            let Some(id) = open.pop() else { break };
            order.push(id);
            open.extend(self.nodes[&id].body.children().into_iter().rev());
        }
        order
    }
    fn unit(&self, id: Id) -> Unit {
        let node = &self.nodes[&id];
        let children = node.body.children().into_iter();
        Unit {
            id,
            version: node.version,
            key: node.key.clone(),
            body: node.body.clone(),
            versions: children.map(|child| self.nodes[&child].version).collect(),
        }
    }
    /// The tree's units newer than `since`, each before its children: what a receiver that shows the tree at `since`
    /// needs for this one. Reads the committed state: commit first.
    pub fn changes(&self, since: Version) -> Vec<Unit> {
        assert!(
            self.staged.is_empty(),
            "changes read committed state: commit first"
        );
        let tree = self.tree().into_iter();
        let newer = tree.filter(|id| self.nodes[id].version > since);
        newer.map(|id| self.unit(id)).collect()
    }
    /// The whole tree, as committed.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            version: self.nodes[&ROOT].version,
            nodes: self
                .changes(0)
                .into_iter()
                .map(|unit| (unit.id, unit))
                .collect(),
        }
    }
    /// Where a pane's output goes for the terminal state machine (appended to the last event when it is this
    /// pane's); the pane gets ACTIVITY unless shown.
    pub fn output(&mut self, pane: Id) -> &mut Vec<u8> {
        if !self.shown.contains(&pane) {
            self.flag(pane, crate::ACTIVITY, true);
        }
        if !matches!(self.events.last(), Some(Event::Output(id, _)) if *id == pane) {
            self.events.push(Event::Output(pane, Vec::new()));
        }
        let Some(Event::Output(_, bytes)) = self.events.last_mut() else {
            unreachable!()
        };
        bytes
    }
    /// Raise (or with `on` false, lower) flags of a pane or window.
    pub fn flag(&mut self, id: Id, flags: u8, on: bool) {
        let current = match self.nodes.get(&id).map(|node| &node.body) {
            Some(Body::Pane(pane)) => pane.flags,
            Some(Body::Window(window)) => window.flags,
            _ => return,
        };
        let next = if on {
            current | flags
        } else {
            current & !flags
        };
        if next != current {
            self.update(id, |body| match body {
                Body::Pane(Pane { flags, .. }) | Body::Window(Window { flags, .. }) => {
                    *flags = next
                }
                _ => {}
            });
        }
    }
    /// Raise alerts; visibility suppresses activity only. A bell or notification can arrive while a pane is shown.
    pub fn alert(&mut self, id: Id, flags: u8) {
        let flags = if self.shown.contains(&id) { flags & !crate::ACTIVITY } else { flags };
        self.flag(id, flags, true);
    }
    /// The union of panes shown by viewers. Restoring or repeating it never visits a pane or clears an alert.
    pub fn show(&mut self, panes: &[Id]) {
        self.shown = panes.iter().copied().filter(|id| matches!(self.node(*id).map(|n| &n.body), Some(Body::Pane(_)))).collect();
    }
    /// A person's explicit focus or input action, using the caller's clock; independent of aggregate visibility.
    pub fn visit(&mut self, pane: Id, now: u32) {
        if matches!(self.node(pane).map(|n| &n.body), Some(Body::Pane(_))) {
            self.viewed.insert(pane, now);
            self.flag(pane, crate::ACTIVITY | crate::BELL, false);
        }
    }
    /// Explicit single-viewer convenience: show and visit these panes, and record when the former ones left view.
    /// Shared hosts use `show` and `visit` separately and hold each viewer's clocks themselves.
    pub fn view(&mut self, panes: &[Id], now: u32) {
        for id in &self.shown {
            self.viewed.insert(*id, now);
        }
        self.show(panes);
        for pane in self.shown.clone() {
            self.visit(pane, now);
        }
    }
    pub fn hint(&self, pane: Id) -> Option<Hint> {
        let Some(Body::Pane(body)) = self.nodes.get(&pane).map(|node| &node.body) else {
            return None;
        };
        Some(Hint {
            focused: self.focus() == Some(pane),
            shown: self.shown.contains(&pane),
            viewed: self.viewed.get(&pane).copied().unwrap_or(0),
            flags: body.flags,
            agent: body.agent.as_ref().map(|agent| agent.state),
        })
    }
    /// The active descendant of any node; a missing active child takes the first child. Empty containers resolve
    /// to themselves, and absent nodes do not resolve. A viewer never needs to know a multiplexer's focus rules.
    pub fn resolve(&self, mut id: Id) -> Option<Id> {
        for _ in 0..5 {
            let body = &self.node(id)?.body;
            let children = body.children();
            let next = body.active().filter(|id| children.contains(id)).or_else(|| children.first().copied());
            let Some(next) = next else { return Some(id) };
            id = next;
        }
        panic!("a mux tree is root/backend/session/window/pane, without cycles");
    }

    /// The deepest node on the focus chain from the root.
    pub fn focus(&self) -> Option<Id> {
        let mut at = None;
        for _ in 0..4 {
            match self
                .nodes
                .get(&at.unwrap_or(ROOT))
                .and_then(|node| node.body.active())
            {
                Some(next) => at = Some(next),
                None => break,
            }
        }
        at
    }
    /// Events since the last call, in order.
    pub fn events(&mut self) -> Vec<Event> {
        let mut events = std::mem::take(&mut self.events);
        events.retain(|event| !matches!(event, Event::Output(_, bytes) if bytes.is_empty()));
        events
    }
}

fn size(body: &Body) -> Option<(u16, u16)> {
    match body {
        Body::Pane(pane) => Some((pane.cols, pane.rows)),
        _ => None,
    }
}

impl std::fmt::Display for Model {
    /// The tree from the root, one node per line (`id@version "key" body`), then the nodes no container holds.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn tree(
            model: &Model,
            f: &mut std::fmt::Formatter<'_>,
            id: Id,
            depth: usize,
            mark: &str,
        ) -> std::fmt::Result {
            let node = &model.nodes[&id];
            writeln!(
                f,
                "{}{mark}{id}@{} {:?} {}",
                "  ".repeat(depth),
                node.version,
                node.key,
                node.body
            )?;
            for child in node.body.children() {
                tree(model, f, child, depth + 1, "")?;
            }
            Ok(())
        }
        tree(self, f, ROOT, 0, "")?;
        for (id, node) in &self.nodes {
            if node.parent.is_none() && *id != ROOT {
                tree(self, f, *id, 0, "unplaced ")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "model.test.rs"]
mod tests;
