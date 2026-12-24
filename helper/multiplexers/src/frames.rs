//! Units as the definitions' frames (helper/protocol/messages: the root, backend, session, window and pane units of the
//! tree, object 0, namespace node) and back: the tree in the shapes every part shares, for a protocol that carries the
//! definitions' frames (the app's surface: helper/bin `tree.watch`).
//!
//! Nodes go out by the id `id` gives them (a host publishes the ids its calls name); headers are written with
//! `messages::context::Packer`, so `messages::context::Context` reads them back. What the definitions have and the
//! model does not is left out (read back as nothing): splits' weights and divider ids, sessions' and windows'
//! directories, sessions' renamed, panes' activity time, renamed and device, an agent's summary (waiting, busy,
//! activity, revision).

use crate::wire::{KINDS, STATES};
use crate::{Agent, Axis, Backend, Body, Cell, Client, Id, Layout, Pane, Root, Session, Unit, Version, Window};
use messages::context::{Context, Key, Packer, Unit as Header};
use messages::{self as m, Frame, Namespace};

/// The deepest window layout read back, as mux's own wire.
const DEPTH: usize = 64;

/// `units` as frames, back to back, each node by the id `id` gives it.
pub fn write(units: &[Unit], id: impl Fn(Id) -> u64) -> Vec<u8> {
    let (mut packer, mut out) = (Packer::default(), Vec::new());
    let key = |node: Id| Key { object: 0, namespace: Namespace::NODE, id: id(node) };
    for unit in units {
        let children = unit.body.children().into_iter().zip(&unit.versions).map(|(child, v)| (key(child), u64::from(*v))).collect();
        let h = packer.unit(&mut out, &Header { key: key(unit.id), version: u64::from(unit.version), children, ..Header::default() });
        let (key, active) = (unit.key.clone(), unit.body.active().map(&id));
        match &unit.body {
            Body::Root(_) => Frame::Root(h, m::Root { active }),
            Body::Backend(b) => Frame::Backend(h, m::Backend { key, kind: b.kind.clone(), label: b.label.clone(), external: b.external, active }),
            Body::Session(s) => {
                let clients = s.clients.iter().map(|c| m::Client { name: c.name.clone(), cols: c.cols, rows: c.rows }).collect();
                Frame::Session(h, m::Session { key, name: s.name.clone(), active, clients, detached: s.detached, renamed: None, directory: None })
            }
            Body::Window(w) => {
                let layout = w.layout.as_ref().map(|layout| {
                    let mut nodes = Vec::new();
                    tile(layout, &id, &mut nodes);
                    m::Tiling { nodes }
                });
                let (name, zoomed, flags, renamed, detached) = (w.name.clone(), w.zoomed, w.flags, Some(w.renamed), w.detached);
                Frame::Window(h, m::Window { key, name, active, zoomed, flags, layout, renamed, detached, directory: None })
            }
            Body::Pane(p) => Frame::Pane(h, m::Pane {
                key, title: p.title.clone(), command: p.command.clone(), directory: (!p.directory.is_empty()).then(|| p.directory.clone().into_bytes()),
                tty: p.tty.clone().into_bytes(), cols: p.cols, rows: p.rows, flags: p.flags, agent: p.agent.as_ref().map(agent),
                detached: p.detached, chat: p.chat, activity_ms: None, renamed: None, device: None,
            }),
        }
        .write(&mut out);
    }
    out
}

/// Frames back as units, in order; None for frames that are not the tree's, do not resolve, or name ids `id` does
/// not take back.
pub fn read(frames: impl IntoIterator<Item = Frame>, id: impl Fn(u64) -> Option<Id>) -> Option<Vec<Unit>> {
    let (mut context, mut out) = (Context::default(), Vec::new());
    let node = |active: Option<u64>| active.map_or(Some(None), |active| id(active).map(Some));
    for frame in frames {
        let (h, key, mut body) = match &frame {
            Frame::Base(b) => {
                context.base(b);
                continue;
            }
            Frame::Root(h, r) => (h, String::new(), Body::Root(Root { active: node(r.active)?, backends: Vec::new() })),
            Frame::Backend(h, b) => {
                let backend = Backend { kind: b.kind.clone(), label: b.label.clone(), external: b.external, active: node(b.active)?, sessions: Vec::new() };
                (h, b.key.clone(), Body::Backend(backend))
            }
            Frame::Session(h, s) => {
                let clients = s.clients.iter().map(|c| Client { name: c.name.clone(), cols: c.cols, rows: c.rows }).collect();
                (h, s.key.clone(), Body::Session(Session { name: s.name.clone(), active: node(s.active)?, windows: Vec::new(), clients, detached: s.detached }))
            }
            Frame::Window(h, w) => {
                let layout = match &w.layout {
                    Some(tiling) => {
                        let mut nodes = tiling.nodes.iter();
                        let layout = untile(&mut nodes, &id, 0)?;
                        nodes.next().is_none().then_some(layout)
                    }
                    None => None,
                };
                let (name, active, renamed) = (w.name.clone(), node(w.active)?, w.renamed?);
                (h, w.key.clone(), Body::Window(Window { name, active, zoomed: w.zoomed, flags: w.flags, layout, renamed, detached: w.detached }))
            }
            Frame::Pane(h, p) => {
                let text = |bytes: &Vec<u8>| String::from_utf8(bytes.clone()).ok();
                let agent = match &p.agent {
                    Some(a) => Some(agent_back(a)?),
                    None => None,
                };
                let pane = Pane {
                    title: p.title.clone(), command: p.command.clone(), directory: p.directory.as_ref().map_or(Some(String::new()), text)?,
                    tty: text(&p.tty)?, cols: p.cols, rows: p.rows, flags: p.flags, agent, detached: p.detached, chat: p.chat,
                };
                (h, p.key.clone(), Body::Pane(pane))
            }
            _ => return None,
        };
        let u = context.unit(h).filter(|u| (u.key.object, u.key.namespace) == (0, Namespace::NODE))?;
        let children: Vec<(Id, Version)> = u.children.iter().map(|(k, v)| Some((id(k.id)?, Version::try_from(*v).ok()?))).collect::<Option<_>>()?;
        let ids: Vec<Id> = children.iter().map(|(child, _)| *child).collect();
        match &mut body {
            Body::Root(r) => r.backends = ids.clone(),
            Body::Backend(b) => b.sessions = ids.clone(),
            Body::Session(s) => s.windows = ids.clone(),
            Body::Window(_) | Body::Pane(_) => {}
        }
        // What a unit names is its body's children: a window's, its layout's panes in order; a pane's, none.
        (body.children() == ids).then_some(())?;
        let versions = children.into_iter().map(|(_, v)| v).collect();
        out.push(Unit { id: id(u.key.id)?, version: Version::try_from(u.version).ok()?, key, body, versions });
    }
    Some(out)
}

/// A layout as tiling records in preorder.
fn tile(layout: &Layout, id: &impl Fn(Id) -> u64, out: &mut Vec<m::LayoutNode>) {
    let rect = m::Rect { x: layout.x, y: layout.y, cols: layout.cols, rows: layout.rows };
    let (cell, children) = match &layout.cell {
        Cell::Pane(pane) => (m::LayoutCell::Pane(m::LayoutCellPane { pane: id(*pane) }), &[][..]),
        Cell::Split(axis, children) => (m::LayoutCell::Split(m::LayoutCellSplit { axis: m::Axis(*axis as u16), id: None }), &children[..]),
    };
    out.push(m::LayoutNode { rect, cell, children: children.len() as u32, weight: None });
    children.iter().for_each(|child| tile(child, id, out));
}

/// The layout whose records come next, in preorder.
fn untile<'a>(nodes: &mut impl Iterator<Item = &'a m::LayoutNode>, id: &impl Fn(u64) -> Option<Id>, depth: usize) -> Option<Layout> {
    let n = nodes.next().filter(|_| depth < DEPTH)?;
    let cell = match &n.cell {
        m::LayoutCell::Pane(p) if n.children == 0 => Cell::Pane(id(p.pane)?),
        m::LayoutCell::Split(s) => {
            let axis = [Axis::Columns, Axis::Rows].get(usize::from(s.axis.0)).copied()?;
            Cell::Split(axis, (0..n.children).map(|_| untile(nodes, id, depth + 1)).collect::<Option<_>>()?)
        }
        _ => return None,
    };
    Some(Layout { x: n.rect.x, y: n.rect.y, cols: n.rect.cols, rows: n.rect.rows, cell })
}

fn agent(a: &Agent) -> m::Agent {
    let kind = a.kind.map(|kind| m::Need(kind as u16));
    m::Agent { state: m::AgentState(a.state as u16), kind, progress: a.progress, app: a.app.clone(), message: a.message.clone(), waiting: None, busy: false, activity: None, revision: 0 }
}

fn agent_back(a: &m::Agent) -> Option<Agent> {
    let kind = match a.kind {
        Some(kind) => Some(*KINDS.get(usize::from(kind.0))?),
        None => None,
    };
    Some(Agent { state: *STATES.get(usize::from(a.state.0))?, kind, progress: a.progress, app: a.app.clone(), message: a.message.clone() })
}
