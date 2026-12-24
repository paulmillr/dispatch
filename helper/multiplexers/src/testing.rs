//! Shared by the tests: fixtures, a seeded generator, and the receiver check over a model's history.
use crate::{Adapter, Channel, Id, Model, Replica, Snapshot, Unit, Version};
use std::collections::{BTreeMap, BTreeSet};

/// A backend for an adapter to fill, as a host makes one (one step).
pub fn backend(model: &mut Model, kind: &str) -> Id {
    let backend = crate::Backend {
        kind: kind.into(),
        label: kind.into(),
        ..crate::Backend::default()
    };
    let id = model.backend(&format!("{kind}:host"), backend);
    model.commit();
    id
}

/// One recorded line: (received, channel, bytes); see fixtures/PROVENANCE.md.
pub type Record = (bool, String, Vec<u8>);

/// A fixture's multiplexer lines.
pub fn fixture(name: &str) -> Vec<Record> {
    script(name)
        .into_iter()
        .filter(|(direction, _, _)| direction != "app")
        .map(|(d, c, b)| (d == "in", c, b))
        .collect()
}

/// A fixture's records as stored: direction (`in`, `out`, `app`), channel, bytes.
pub fn script(name: &str) -> Vec<(String, String, Vec<u8>)> {
    let data = std::fs::read(format!(
        "{}/fixtures/{name}.lines",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let mut records = Vec::new();
    let mut at = 0;
    for _ in 0..data.len() {
        if at == data.len() {
            break;
        }
        let end = at + data[at..].iter().position(|b| *b == b'\n').unwrap();
        let head = std::str::from_utf8(&data[at..end]).unwrap();
        let [direction, channel, length]: [&str; 3] =
            head.split(' ').collect::<Vec<_>>().try_into().unwrap();
        let length: usize = length.parse().unwrap();
        records.push((
            direction.to_owned(),
            channel.to_owned(),
            data[end + 1..end + 1 + length].to_vec(),
        ));
        at = end + 2 + length;
    }
    records
}

/// xorshift64*: the same cases on every run.
pub struct Random(u64);
impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// A model's trees, one per version the tree had, and what a sender would send from them.
#[derive(Default)]
pub struct History {
    pub trees: Vec<Snapshot>,
    /// Units already checked on the wire.
    sent: BTreeSet<(Id, Version)>,
}
impl History {
    /// The model's tree now, checked: it is what `changes(0)` gives; every container names its children's versions,
    /// none newer than its own; every unit survives the wire, and no cut of it decodes; the units new since the last
    /// tree survive the definitions' frames (ids past a base's reach); a receiver that showed any earlier tree and
    /// gets `changes` since then holds every unit this one names.
    pub fn record(&mut self, model: &Model) {
        let tree = model.snapshot();
        let changes: BTreeMap<Id, Unit> =
            (model.changes(0).into_iter()).map(|u| (u.id, u)).collect();
        assert_eq!(changes, tree.nodes, "changes(0) is the tree");
        if let Some(last) = self
            .trees
            .last()
            .filter(|last| last.version == tree.version)
        {
            assert_eq!(last, &tree, "one version, one tree");
            return;
        }
        assert!(
            self.trees
                .last()
                .is_none_or(|last| last.version < tree.version)
        );
        let fresh: Vec<Unit> = (tree.nodes.values()).filter(|unit| !self.sent.contains(&(unit.id, unit.version))).cloned().collect();
        let (object, node) = (|id: Id| 1 << 48 | u64::from(id), |object: u64| Id::try_from(object ^ 1 << 48).ok());
        let bytes = crate::frames::write(&fresh, object);
        let frames = messages::frames(&bytes).map(|frame| frame.unwrap());
        assert_eq!(crate::frames::read(frames, node), Some(fresh), "units as frames and back");
        for unit in tree.nodes.values() {
            let named = unit
                .body
                .children()
                .into_iter()
                .zip(unit.versions.iter().copied());
            for (child, version) in named {
                assert_eq!(
                    tree.nodes[&child].version, version,
                    "a child at its version"
                );
                assert!(
                    version <= unit.version,
                    "a container is as new as its children"
                );
            }
            if self.sent.insert((unit.id, unit.version)) {
                let mut bytes = Vec::new();
                unit.encode(&mut bytes);
                assert_eq!(Unit::decode(&bytes), Some((unit.clone(), bytes.len())));
                assert!((0..bytes.len()).all(|cut| Unit::decode(&bytes[..cut]).is_none()));
            }
        }
        for old in &self.trees {
            for unit in tree
                .nodes
                .values()
                .filter(|unit| unit.version <= old.version)
            {
                assert_eq!(
                    old.nodes.get(&unit.id),
                    Some(unit),
                    "an old unit is in every tree since"
                );
            }
        }
        self.trees.push(tree);
    }
    /// The tree the model had at `version`.
    fn tree(&self, version: Version) -> Option<&Snapshot> {
        let at = self
            .trees
            .binary_search_by_key(&version, |tree| tree.version)
            .ok()?;
        Some(&self.trees[at])
    }
    /// What a sender at tree `index` sends a receiver it last heard show `since`.
    fn changes(&self, index: usize, since: Version) -> Vec<Unit> {
        let units = self.trees[index].nodes.values();
        units.filter(|unit| unit.version > since).cloned().collect()
    }
    /// Deliver the history to a replica: the sender sends the changes since the version the receiver last
    /// acknowledged (acknowledgements arrive late or not at all), units get lost, duplicated, delayed past later ones
    /// and shuffled. After every unit the replica shows a tree the model had, never an older one than before; at the
    /// end (a last change set arrives whole) it shows `last`'s tree.
    pub fn deliver(&self, random: &mut Random, last: &Model) {
        let mut replica = Replica::new();
        let (mut late, mut acked, mut shown) = (Vec::new(), 0, 0);
        for index in 0..self.trees.len() {
            let mut batch: Vec<Unit> = Vec::new();
            for unit in self
                .changes(index, acked)
                .into_iter()
                .chain(std::mem::take(&mut late))
            {
                match random.below(10) {
                    0..=1 => {}
                    2..=3 => late.push(unit),
                    4 => batch.extend([unit.clone(), unit]),
                    _ => batch.push(unit),
                }
            }
            for index in (1..batch.len()).rev() {
                batch.swap(index, random.below(index + 1));
            }
            for unit in batch {
                replica.apply(unit);
                shown = self.check(&replica, shown);
            }
            if random.chance(50) {
                acked = replica.version();
            }
        }
        for unit in late
            .into_iter()
            .chain(self.changes(self.trees.len() - 1, replica.version()))
        {
            replica.apply(unit);
            shown = self.check(&replica, shown);
        }
        assert_eq!(
            replica.snapshot(),
            Some(last.snapshot()),
            "after everything arrived the replica is the model"
        );
    }
    /// Every tree's changes in order, whole: the replica shows each tree as it comes.
    pub fn in_order(&self) {
        let mut replica = Replica::new();
        for index in 0..self.trees.len() {
            for unit in self.changes(index, replica.version()) {
                replica.apply(unit);
            }
            assert_eq!(replica.snapshot().as_ref(), Some(&self.trees[index]));
        }
    }
    /// The replica shows a tree the model had, at least as new as `before`; returns its version.
    pub fn check(&self, replica: &Replica, before: Version) -> Version {
        let Some(shown) = replica.snapshot() else {
            assert_eq!((replica.version(), before), (0, 0));
            return 0;
        };
        assert_eq!(
            Some(&shown),
            self.tree(shown.version),
            "a tree the model had"
        );
        assert!(shown.version >= before, "never back to an older tree");
        assert_eq!(replica.version(), shown.version);
        shown.version
    }
}

/// A topology as text to compare with what the recorded helper reported: workspaces with their tabs (only with
/// `parents`: tmux's helper groups windows its own way), tabs with name, whether renamed, focus and layouts,
/// terminals with name, directory and size (where `sizes` holds the key), and the focus; everything by its key (the
/// helper's tmux keys are the backend's identity, then the node's key). Layouts as the helper encodes splits: each
/// split nests to the right, the right child's weight is the rest of the split (borders included).
/// A tab's name, whether renamed, focus, full and visible layouts.
pub type Tab = (String, Option<bool>, Option<String>, String, String);
/// A terminal's name, directory and size.
pub type Terminal = (String, Option<String>, Option<(u16, u16)>);
/// The lines only the helper had and the lines only the model had.
pub type Diff = (Vec<String>, Vec<String>);

#[derive(Clone, Default)]
pub struct View {
    pub focus: Option<String>,
    pub workspaces: BTreeMap<String, (String, Vec<String>)>,
    pub tabs: BTreeMap<String, Tab>,
    pub terminals: BTreeMap<String, Terminal>,
}

impl std::fmt::Display for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "focus {:?}", self.focus)?;
        for (key, (name, tabs)) in &self.workspaces {
            writeln!(f, "workspace {key} {name:?} {tabs:?}")?;
        }
        for (key, (name, renamed, focus, full, visible)) in &self.tabs {
            writeln!(
                f,
                "tab {key} {name:?} renamed={renamed:?} focus={focus:?} full={full} visible={visible}"
            )?;
        }
        for (key, (name, cwd, size)) in &self.terminals {
            writeln!(f, "terminal {key} {name:?} cwd={cwd:?} size={size:?}")?;
        }
        Ok(())
    }
}

/// A helper key without the backend's identity the helper puts before tmux's (`tmux:{server}:$1:@2` -> `$1:@2`).
fn native(key: &str) -> String {
    let start = key.find(":$").filter(|_| key.starts_with("tmux:"));
    start.map_or(key, |at| &key[at + 1..]).to_owned()
}

/// The helper's topology (an `app topology` record).
pub fn reported(topology: &[u8], parents: bool) -> View {
    use crate::json::{Value, parse};
    let json = parse(topology).unwrap();
    let value = json.root();
    let nodes = value.get("nodes").unwrap().array();
    let id = |node: Value| node.get("id").unwrap().u64().unwrap();
    let keys: BTreeMap<u64, (String, String)> = nodes
        .clone()
        .map(|n| {
            (
                id(n),
                (
                    native(n.get("key").unwrap().str().unwrap()),
                    n.get("kind").unwrap().str().unwrap().to_owned(),
                ),
            )
        })
        .collect();
    let key = |id: Option<u64>| id.and_then(|id| keys.get(&id)).map(|(key, _)| key.clone());
    fn split(value: Value, key: &dyn Fn(Option<u64>) -> Option<String>) -> String {
        if let Some(terminal) = value.get("terminal") {
            return key(terminal.u64()).unwrap();
        }
        let gap = if value.get("axis").unwrap().str() == Some("columns") {
            " | "
        } else {
            " / "
        };
        let parts: Vec<String> = value
            .get("children")
            .unwrap()
            .array()
            .map(|c| {
                format!(
                    "{} {}",
                    c.get("weight").unwrap().u64().unwrap(),
                    split(c.get("split").unwrap(), key)
                )
            })
            .collect();
        format!("({})", parts.join(gap))
    }
    let mut view = View {
        focus: key(value.get("focus").and_then(Value::u64)),
        ..View::default()
    };
    let text = |n: Value, field: &str| n.get(field).and_then(Value::str).map(str::to_owned);
    for node in nodes {
        let (name, parent) = (
            text(node, "name").unwrap(),
            key(node.get("parent").and_then(Value::u64)),
        );
        let me = key(Some(id(node))).unwrap();
        match keys[&id(node)].1.as_str() {
            "workspace" if parents => {
                view.workspaces.insert(me, (name, Vec::new()));
            }
            "tab" => {
                if let Some((_, tabs)) = parent.and_then(|p| view.workspaces.get_mut(&p)) {
                    tabs.push(me.clone());
                }
                let renamed = node.get("renamed").and_then(Value::bool);
                view.tabs
                    .insert(me, (name, renamed, None, "-".into(), "-".into()));
            }
            "terminal" => {
                let size = node.get("size").filter(|s| !s.is_null()).map(|s| {
                    let n = |f| s.get(f).unwrap().u64().unwrap() as u16;
                    (n("columns"), n("rows"))
                });
                view.terminals.insert(me, (name, text(node, "cwd"), size));
            }
            _ => {}
        }
    }
    for layout in value.get("layouts").unwrap().array() {
        let Some(tab) = view
            .tabs
            .get_mut(&key(layout.get("container").unwrap().u64()).unwrap())
        else {
            continue;
        };
        tab.2 = key(layout.get("focus").and_then(Value::u64));
        tab.3 = split(layout.get("full").unwrap(), &key);
        tab.4 = split(layout.get("visible").unwrap(), &key);
    }
    view
}

/// The model as the same view, nodes by their keys; `sized` says which terminals' sizes are compared.
pub fn shown(model: &Model, parents: bool, sized: &dyn Fn(&str) -> bool) -> View {
    let key = &|id| model.node(id).map(|node| node.key.clone());
    use crate::{Body, Cell, Layout, node::Axis};
    fn split(layout: &Layout, key: &dyn Fn(Id) -> Option<String>) -> String {
        let Cell::Split(axis, children) = &layout.cell else {
            let Cell::Pane(id) = layout.cell else {
                unreachable!()
            };
            return key(id).unwrap();
        };
        let size = |c: &Layout| {
            u32::from(if *axis == Axis::Columns {
                c.cols
            } else {
                c.rows
            })
        };
        let gap = if *axis == Axis::Columns { " | " } else { " / " };
        let (last, rest) = children.split_last().unwrap();
        let (mut extent, mut text) = (size(last), split(last, key));
        for child in rest.iter().rev() {
            text = format!(
                "({} {}{gap}{extent} {text})",
                size(child),
                split(child, key)
            );
            extent += size(child) + 1;
        }
        text
    }
    let mut view = View::default();
    let mut at = crate::model::ROOT;
    for _ in 0..5 {
        match model.node(at).and_then(|n| n.body.active()) {
            Some(next) => at = next,
            None => break,
        }
    }
    view.focus = key(at);
    for node in model.nodes().values() {
        let me = node.key.clone();
        match &node.body {
            Body::Session(session) if parents => {
                view.workspaces.insert(
                    me,
                    (
                        session.name.clone(),
                        session.windows.iter().filter_map(|w| key(*w)).collect(),
                    ),
                );
            }
            Body::Window(window) => {
                let full = window.layout.as_ref().map_or("-".into(), |l| split(l, key));
                let visible = window.visible().map_or("-".into(), |l| split(&l, key));
                let focus = window.active.and_then(key);
                let tab = (
                    window.name.clone(),
                    Some(window.renamed),
                    focus,
                    full,
                    visible,
                );
                view.tabs.insert(me, tab);
            }
            Body::Pane(pane) => {
                let size = sized(&me).then_some((pane.cols, pane.rows));
                let cwd = Some(pane.directory.clone()).filter(|d| !d.is_empty());
                view.terminals.insert(me, (pane.title.clone(), cwd, size));
            }
            _ => {}
        }
    }
    view
}

/// Plays a fixture with its `app topology` records into an observing adapter: every topology the helper reported
/// must equal the model's view at some point after the previous match and before the next report (the model
/// applies notifications before the helper's next snapshot does; the helper reports sizes it asked for before the
/// multiplexer draws at them). Reports made only of detached nodes are the helper's retained spaces between
/// control clients (an app construct, not multiplexer state): skipped. Returns how many reports were compared and
/// skipped and, for each that matched no view, the lines only the helper had and the lines only the model had then.
pub fn compare(
    name: &str,
    make: &dyn Fn(Id) -> Box<dyn Adapter>,
    parents: bool,
) -> (usize, usize, Vec<Diff>) {
    let mut model = Model::new();
    let mut adapter = make(backend(&mut model, "test"));
    let view = |model: &Model| shown(model, parents, &|_| true);
    let mut views = vec![view(&model)];
    let mut reports: Vec<(usize, View)> = Vec::new();
    let mut out = Vec::new();
    let mut skipped = 0;
    for (direction, channel, bytes) in script(name) {
        if direction == "app" {
            let json = crate::json::parse(&bytes).unwrap();
            let mut nodes = json.root().get("nodes").unwrap().array();
            if nodes.all(|n| n.get("detached").and_then(|d| d.bool()) == Some(true)) {
                skipped += 1;
            } else {
                reports.push((views.len() - 1, reported(&bytes, parents)));
            }
            continue;
        }
        let channel = match channel.strip_prefix("pane:") {
            Some(native) => match adapter.id(native) {
                Some(id) => Channel::Pane(id),
                None => continue,
            },
            None => Channel::Control,
        };
        if direction == "out" {
            adapter.sent(channel, &bytes);
            continue;
        }
        let _ = adapter.receive(&mut model, channel, &bytes, &mut out);
        model.commit();
        model.events();
        views.push(view(&model));
    }
    let (mut from, mut failures) = (0, Vec::new());
    for (index, (at, helper)) in reports.iter().enumerate() {
        let expected = helper.to_string();
        // Sizes only where the helper reports one.
        let text = |view: &View| {
            let mut view = view.clone();
            for (key, terminal) in view.terminals.iter_mut() {
                if helper.terminals.get(key).is_none_or(|t| t.2.is_none()) {
                    terminal.2 = None;
                }
            }
            view.to_string()
        };
        let until = reports
            .get(index + 1)
            .map_or(views.len() - 1, |next| next.0)
            .max(*at);
        match views[from..=until]
            .iter()
            .position(|view| text(view) == expected)
        {
            Some(found) => from += found,
            None => {
                let ours = text(&views[*at]);
                let only = |a: &str, b: &str| {
                    a.lines()
                        .filter(|line| !b.lines().any(|l| l == *line))
                        .map(str::to_owned)
                        .collect()
                };
                failures.push((only(&expected, &ours), only(&ours, &expected)));
            }
        }
    }
    (reports.len(), skipped, failures)
}
