//! Independent native reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/multiplexers/herdr/src/native.rs`.
//! Original source SHA256 066a8b3c12ad69be37afebc182aa6eb882dc7bd49f6e04e70e6ef68f14b73be5.
use super::*;
pub fn path(key: &str) -> Option<Vec<bool>> {
    let parts: Vec<_> = key.split('_').collect();
    if parts.len() != 3 || parts[0] != "split" || parts[1].parse::<i64>().is_err() {
        return None;
    }
    if parts[2] == "root" {
        return Some(Vec::new());
    }
    if parts[2].is_empty() {
        return None;
    }
    parts[2]
        .bytes()
        .map(|b| match b {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        })
        .collect()
}

#[derive(Default)]
pub struct Graph {
    pub ids: BTreeMap<String, u64>,
    next: std::rc::Rc<std::cell::RefCell<u64>>,
}
impl Graph {
    pub fn issue(&mut self) -> u64 {
        let mut next = self.next.borrow_mut();
        *next += 1;
        *next
    }
    pub fn id(&mut self, key: &str) -> u64 {
        if let Some(id) = self.ids.get(key) {
            return *id;
        }
        let id = self.issue();
        self.ids.insert(key.into(), id);
        id
    }
    pub fn topology(
        &mut self,
        backend: u64,
        s: &Snapshot,
    ) -> Result<(Vec<Node>, Vec<Layout>), Error> {
        let mut staged = Graph {
            ids: self.ids.clone(),
            next: self.next.clone(),
        };
        let mut nodes = Vec::new();
        for w in &s.workspaces {
            nodes.push(Node {id:staged.id(&w.key),key:w.key.clone(),parent:Some(backend),role:Role::Workspace});
        }
        for t in &s.tabs {
            s.layouts.iter().find(|l|l.key==t.key).map(|l|l.area.grid().ok_or_else(||error("Invalid herdr layout size."))).transpose()?;
            nodes.push(Node {id:staged.id(&t.key),key:t.key.clone(),parent:Some(staged.id(&t.parent)),role:Role::Tab});
        }
        let mut panes = BTreeMap::new();
        for p in &s.panes {
            let id = staged.id(&p.terminal);
            panes.insert(p.key.as_str(), id);
            // Snapshots give cell rectangles; an attached controller's grid overrides these.
            let rect = s.layouts.iter().find(|l| l.key == p.parent)
                .and_then(|l| l.panes.iter().find(|(key, _)| key == &p.key))
                .map(|(_, rect)| rect)
                .ok_or_else(|| error("Missing herdr pane size."))?;
            rect.grid().ok_or_else(||error("Invalid herdr pane size."))?;
            nodes.push(Node {id,key:p.terminal.clone(),parent:Some(staged.id(&p.parent)),role:Role::Terminal});
        }
        let mut layouts = Vec::new();
        for l in &s.layouts {
            if l.panes.is_empty() {
                continue;
            }
            let mut leaves = l.panes.iter();
            let full = staged.tree(l, &mut leaves, &panes, &mut Vec::new())?;
            if leaves.next().is_some() {
                return Err(error("Invalid herdr layout."));
            }
            let focus = panes.get(l.focus.as_str()).copied();
            if l.zoomed==Some(true) && focus.is_none(){return Err(error("Missing zoomed herdr pane."))}
            layouts.push(Layout {container:staged.id(&l.key),full,focus});
        }
        let mut known = BTreeMap::new();
        for node in &nodes {
            if node.id == backend || node.key.is_empty() || known.insert(node.id, node).is_some() {
                return Err(error("Invalid herdr node identity."));
            }
        }
        for node in &nodes {
            let valid = match node.role {
                Role::Workspace => node.parent == Some(backend),
                Role::Tab => node
                    .parent
                    .and_then(|id| known.get(&id))
                    .is_some_and(|parent| parent.role == Role::Workspace),
                Role::Terminal => node
                    .parent
                    .and_then(|id| known.get(&id))
                    .is_some_and(|parent| parent.role == Role::Tab),
            };
            if !valid {
                return Err(error("Invalid herdr node parent."));
            }
        }
        let mut containers = std::collections::BTreeSet::new();
        for layout in &layouts {
            if !containers.insert(layout.container)
                || !known
                    .get(&layout.container)
                    .is_some_and(|node| node.role == Role::Tab)
            {
                return Err(error("Invalid herdr layout container."));
            }
            let mut pending = vec![&layout.full];
            let mut leaves = std::collections::BTreeSet::new();
            loop {
                let Some(split) = pending.pop() else {
                    break;
                };
                match split {
                    Split::Leaf(id) => {
                        if !leaves.insert(*id)
                            || !known.get(id).is_some_and(|node| {
                                node.role == Role::Terminal && node.parent == Some(layout.container)
                            })
                        {
                            return Err(error("Invalid herdr layout pane."));
                        }
                    }
                    Split::Branch { children, .. } => {
                        pending.extend(children.iter().map(|(_, split)| split));
                    }
                }
            }
            if layout.focus.is_some_and(|focus| !leaves.contains(&focus)) {
                return Err(error("Invalid herdr layout focus."));
            }
        }
        self.ids = staged.ids;
        Ok((nodes, layouts))
    }
    fn tree<'a>(
        &mut self,
        l: &View,
        leaves: &mut impl Iterator<Item = &'a (String, Rect)>,
        panes: &BTreeMap<&str, u64>,
        route: &mut Vec<bool>,
    ) -> Result<Split, Error> {
        if route.len() >= 64 {
            return Err(error("Herdr layout is too deep."));
        }
        let branch = l
            .splits
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|d| path(&d.key).as_ref() == Some(route));
        let Some(d) = branch else {
            return Ok(Split::Leaf(
                *panes
                    .get(
                        leaves
                            .next()
                            .ok_or_else(|| error("Missing herdr layout pane."))?
                            .0
                            .as_str(),
                    )
                    .ok_or_else(|| error("Unknown herdr layout pane."))?,
            ));
        };
        let axis = match d.direction.as_str() {
            "down" => Axis::ROWS,
            "right" => Axis::COLUMNS,
            _ => return Err(error("Invalid herdr split direction.")),
        };
        // The old app displays native cell rectangles, not the server's float setting.
        // Common consumers use fractions directly; preserve that rounded cell partition.
        let length = match axis {
            Axis::COLUMNS => d.rect.width,
            Axis::ROWS => d.rect.height,
            _=>unreachable!("axis is selected from the two native split directions"),
        };
        let denominator = length as u32;
        let numerator = (length * d.ratio).round() as u32;
        if length != f64::from(denominator) {
            return Err(error("Invalid herdr split geometry."));
        }
        if numerator == 0 || numerator >= denominator {
            return Err(error("Invalid herdr split ratio."));
        }
        route.push(false);
        let first = self.tree(l, leaves, panes, route)?;
        *route.last_mut().unwrap() = true;
        let second = self.tree(l, leaves, panes, route)?;
        route.pop();
        self.id(&format!("{}/{}", l.key, d.key));
        Ok(Split::Branch {
            children: vec![(numerator, first), (denominator - numerator, second)],
        })
    }
}
