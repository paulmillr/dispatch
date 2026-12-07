//! The receiving side: units in any order, some lost, some twice. A tree shows only when every unit its root names,
//! and every unit those name, is held at exactly the named version, so what shows is a tree the model had; of those
//! the newest, so it never goes back.
use crate::model::{ROOT, Snapshot, Unit};
use crate::{Body, Id, Version};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Replica {
    shown: Option<Snapshot>,
    /// Units newer than the tree shown, by node and version.
    held: BTreeMap<(Id, Version), Unit>,
}

impl Replica {
    pub fn new() -> Self {
        Self::default()
    }
    /// The version of the tree shown (0: none yet).
    pub fn version(&self) -> Version {
        self.shown.as_ref().map_or(0, |tree| tree.version)
    }
    /// Stores a unit; returns whether a newer tree shows now. A unit no newer than the tree shown is never needed: a
    /// newer tree names only newer units and units of the tree shown (a node that left it comes back at a new version).
    pub fn apply(&mut self, unit: Unit) -> bool {
        let shown = self.version();
        if unit.version <= shown {
            return false;
        }
        self.held.insert((unit.id, unit.version), unit);
        let mut roots = self
            .held
            .range((ROOT, shown + 1)..=(ROOT, Version::MAX))
            .rev();
        let Some(tree) = roots.find_map(|(_, root)| self.tree(root)) else {
            return false;
        };
        self.held.retain(|(_, version), _| *version > tree.version);
        self.shown = Some(tree);
        true
    }
    /// The tree `root` names, when every unit is held and they make one: a root on top, each child of a kind its
    /// container holds, no node twice.
    fn tree(&self, root: &Unit) -> Option<Snapshot> {
        if !matches!(root.body, Body::Root(_)) {
            return None;
        }
        let get = |id: Id, version: Version| {
            let shown = self.shown.as_ref().and_then(|tree| tree.nodes.get(&id));
            (self.held.get(&(id, version))).or(shown.filter(|unit| unit.version == version))
        };
        let (mut nodes, mut seen, mut open) = (Vec::new(), BTreeSet::new(), vec![root]);
        for _ in 0..=self.held.len() + self.shown.as_ref().map_or(0, |tree| tree.nodes.len()) {
            let Some(unit) = open.pop() else {
                let nodes = nodes.into_iter().map(|unit: &Unit| (unit.id, unit.clone()));
                return Some(Snapshot {
                    version: root.version,
                    nodes: nodes.collect(),
                });
            };
            let children = unit.body.children();
            if !seen.insert(unit.id) || children.len() != unit.versions.len() {
                return None;
            }
            for (child, version) in children.into_iter().zip(&unit.versions) {
                let held = get(child, *version).filter(|held| unit.body.holds(&held.body))?;
                open.push(held);
            }
            nodes.push(unit);
        }
        None
    }
    /// The tree shown.
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.shown.clone()
    }
}

#[cfg(test)]
#[path = "replica.test.rs"]
mod tests;
