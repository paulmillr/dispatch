//! What a node holds. Structure lives in containers (the root's backends, a backend's sessions, a session's
//! windows, a window's layout); a node's parent is derived from them by the model.
use crate::Id;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Root(Root),
    Backend(Backend),
    Session(Session),
    Window(Window),
    Pane(Pane),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Root {
    /// The backend in front, as the host says.
    pub active: Option<Id>,
    pub backends: Vec<Id>,
}

/// A multiplexer the host runs or reaches (a tmux server, a herdr server, plain ptys). Its key is its identity as
/// the host knows it (a server's, across reconnects); the host makes it, adapters fill it with sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Backend {
    /// Which multiplexer: "tmux", "herdr", "native".
    pub kind: String,
    pub label: String,
    /// Running outside the host's own (a server the user started).
    pub external: bool,
    /// The session the multiplexer reports as focused.
    pub active: Option<Id>,
    pub sessions: Vec<Id>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    pub name: String,
    pub active: Option<Id>,
    pub windows: Vec<Id>,
    /// The clients attached to it, as the multiplexer reports them (it sizes windows from them).
    pub clients: Vec<Client>,
    /// Dismissed in the app; the multiplexer keeps it (the host sets it). A node shows when neither it nor a
    /// container above it is detached.
    pub detached: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Client {
    pub name: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    pub name: String,
    pub active: Option<Id>,
    /// The active pane fills the window; the layout keeps the panes' places for when it ends.
    pub zoomed: bool,
    pub flags: u8,
    /// None until the multiplexer told where the panes are.
    pub layout: Option<Layout>,
    /// Named by someone, not by the multiplexer after its program (tmux: `automatic-rename` off; herdr: a label
    /// other than its number).
    pub renamed: bool,
    /// As a session's.
    pub detached: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pane {
    pub title: String,
    pub command: String,
    pub directory: String,
    /// Its terminal device as the multiplexer names it (tmux `#{pane_tty}`); empty when not reported.
    pub tty: String,
    /// The size of the terminal its output is drawn for.
    pub cols: u16,
    pub rows: u16,
    pub flags: u8,
    /// The agent working in it, as the multiplexer (or a caller) reports it; None: no agent known.
    pub agent: Option<Agent>,
    /// As a session's.
    pub detached: bool,
    /// The chat the host names the agent session bound in it by (an object of the host's, never reused for another
    /// session); None: no session bound.
    pub chat: Option<u64>,
}

/// An agent's state, shaped like the app's program status (OSC 7501).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Agent {
    pub state: State,
    /// What a blocked agent waits for.
    pub kind: Option<Kind>,
    /// 0-100 while working or blocked; None: unknown.
    pub progress: Option<u8>,
    /// Which agent ("codex", "claude"); empty when not named.
    pub app: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// The multiplexer sees an agent but cannot tell what it does.
    #[default]
    Unknown,
    Idle,
    Working,
    Blocked,
    Done,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Permission,
    Question,
    Auth,
}

/// Columns: children side by side, left to right. Rows: stacked, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Columns,
    Rows,
}

/// A rectangle of the window in cells and what fills it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub x: u16,
    pub y: u16,
    pub cols: u16,
    pub rows: u16,
    pub cell: Cell,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cell {
    Pane(Id),
    Split(Axis, Vec<Layout>),
}

impl Layout {
    /// Each pane's path of divider numbers in the full layout. A pruned visible split keeps the last common
    /// divider of its child panes, instead of acquiring a new number when a sibling disappears.
    pub fn paths(&self) -> std::collections::BTreeMap<Id, Vec<u32>> {
        fn visit(l: &Layout, number: &mut u32, path: &mut Vec<u32>, out: &mut std::collections::BTreeMap<Id, Vec<u32>>) {
            match &l.cell {
                Cell::Pane(id) => { out.insert(*id, path.clone()); }
                Cell::Split(_, children) => {
                    path.push(*number);
                    *number += 1;
                    for child in children { visit(child, number, path, out); }
                    path.pop();
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        visit(self, &mut 0, &mut Vec::new(), &mut out);
        out
    }

    /// Minimum cells needed for every pane and the one-cell dividers between them.
    fn minimum(&self) -> (u32, u32) {
        let Cell::Split(axis, children) = &self.cell else { return (1, 1) };
        assert!(!children.is_empty(), "a split contains children");
        let (along, across) = children.iter().map(Self::minimum).fold((children.len() as u32 - 1, 0), |(along, across), (cols, rows)| {
            let (a, b) = if *axis == Axis::Columns { (cols, rows) } else { (rows, cols) };
            (along + a, across.max(b))
        });
        if *axis == Axis::Columns { (along, across) } else { (across, along) }
    }

    /// Shares of a split after accounting for divider cells and each subtree's minimum size.
    fn shares(&self, span: u16, ratio: Option<f64>) -> Option<Vec<u16>> {
        let Cell::Split(axis, children) = &self.cell else { return None };
        let along = |l: &Self| u32::from(if *axis == Axis::Columns { l.cols } else { l.rows });
        let minima: Vec<_> = children.iter().map(|l| {
            let (cols, rows) = l.minimum();
            if *axis == Axis::Columns { cols } else { rows }
        }).collect();
        let mut rest = minima.iter().sum::<u32>();
        let mut room = u32::from(span).checked_sub(children.len() as u32 - 1)?;
        if room < rest { return None; }
        let mut total = children.iter().map(along).sum::<u32>();
        let mut shares = Vec::new();
        for (index, child) in children.iter().enumerate() {
            rest -= minima[index];
            let want = if index == 0 && ratio.is_some() { (f64::from(room) * ratio.unwrap()).round() as u32 }
                else if total == 0 { room } else { room * along(child) / total };
            let share = want.clamp(minima[index], room - rest);
            shares.push(share as u16);
            room -= share;
            total -= along(child);
        }
        Some(shares)
    }

    /// All panes fitted to an area, retaining each split's proportions and divider cells. None if it cannot fit.
    pub fn sized(&self, cols: u16, rows: u16) -> Option<Vec<(Id, u16, u16)>> {
        let (c, r) = self.minimum();
        if u32::from(cols) < c || u32::from(rows) < r { return None; }
        let Cell::Split(axis, children) = &self.cell else {
            let Cell::Pane(id) = self.cell else { unreachable!() };
            return Some(vec![(id, cols, rows)]);
        };
        let shares = self.shares(if *axis == Axis::Columns { cols } else { rows }, None)?;
        let mut out = Vec::new();
        for (child, share) in children.iter().zip(shares) {
            out.extend(child.sized(if *axis == Axis::Columns { share } else { cols }, if *axis == Axis::Rows { share } else { rows })?);
        }
        Some(out)
    }

    /// A divider's ratio, by preorder number within the full window layout. Nested subtrees resize as a whole.
    pub fn partition(&self, divider: u32, ratio: f64) -> Option<Vec<(Id, u16, u16)>> {
        if !ratio.is_finite() || !(0.0..=1.0).contains(&ratio) { return None; }
        fn splits<'a>(l: &'a Layout, out: &mut Vec<&'a Layout>) {
            if let Cell::Split(_, children) = &l.cell {
                out.push(l);
                for child in children { splits(child, out); }
            }
        }
        let mut dividers = Vec::new();
        splits(self, &mut dividers);
        let l = *dividers.get(divider as usize)?;
        let Cell::Split(axis, children) = &l.cell else { unreachable!() };
        let shares = l.shares(if *axis == Axis::Columns { l.cols } else { l.rows }, Some(ratio))?;
        let mut out = Vec::new();
        for (child, share) in children.iter().zip(shares) {
            out.extend(child.sized(if *axis == Axis::Columns { share } else { l.cols }, if *axis == Axis::Rows { share } else { l.rows })?);
        }
        Some(out)
    }

    pub fn panes(&self) -> Vec<Id> {
        let mut panes = Vec::new();
        self.each(&mut |id, _| panes.push(id));
        panes
    }
    /// Each pane with its size, in order.
    pub fn sizes(&self) -> Vec<(Id, u16, u16)> {
        let mut sizes = Vec::new();
        self.each(&mut |id, layout| sizes.push((id, layout.cols, layout.rows)));
        sizes
    }
    /// Each pane with its place, in order.
    fn each(&self, visit: &mut impl FnMut(Id, &Layout)) {
        match &self.cell {
            Cell::Pane(id) => visit(*id, self),
            Cell::Split(_, children) => {
                for child in children {
                    child.each(visit);
                }
            }
        }
    }
    pub fn find(&self, pane: Id) -> Option<&Layout> {
        match &self.cell {
            Cell::Pane(id) => (*id == pane).then_some(self),
            Cell::Split(_, children) => children.iter().find_map(|child| child.find(pane)),
        }
    }
    /// This layout with only the panes `keep` takes (asked in order): a split left with one child gives that child
    /// its rectangle; None when no pane is left.
    pub fn retain(&self, keep: &mut impl FnMut(Id) -> bool) -> Option<Layout> {
        let cell = match &self.cell {
            Cell::Pane(id) => return keep(*id).then(|| self.clone()),
            Cell::Split(axis, children) => {
                let mut rest: Vec<Layout> = children
                    .iter()
                    .filter_map(|child| child.retain(keep))
                    .collect();
                match rest.len() {
                    0 => return None,
                    1 => rest.pop().unwrap().cell,
                    _ => Cell::Split(*axis, rest),
                }
            }
        };
        Some(Layout { cell, ..*self })
    }
}

impl Window {
    /// What shows: zoomed, the active pane over the whole window; otherwise the layout.
    pub fn visible(&self) -> Option<Layout> {
        let layout = self.layout.as_ref()?;
        match self.active.filter(|_| self.zoomed) {
            Some(pane) => Some(Layout {
                cell: Cell::Pane(pane),
                ..*layout
            }),
            None => Some(layout.clone()),
        }
    }
}

/// One kind of body, to edit nodes of that kind (`Model::edit`).
pub trait Part: Sized {
    fn of(body: &mut Body) -> Option<&mut Self>;
}

macro_rules! part {
    ($($kind:ident),*) => {$(
        impl Part for $kind {
            fn of(body: &mut Body) -> Option<&mut Self> {
                if let Body::$kind(part) = body { Some(part) } else { None }
            }
        }
    )*};
}
part!(Root, Backend, Session, Window, Pane);

impl Body {
    /// The nodes this one contains, in order.
    pub fn children(&self) -> Vec<Id> {
        match self {
            Body::Root(root) => root.backends.clone(),
            Body::Backend(backend) => backend.sessions.clone(),
            Body::Session(session) => session.windows.clone(),
            Body::Window(window) => window.layout.as_ref().map_or_else(Vec::new, Layout::panes),
            Body::Pane(_) => Vec::new(),
        }
    }
    /// Whether a node with `child` can be one of this one's children: backends in the root, sessions in a backend,
    /// windows in a session, panes in a window.
    pub fn holds(&self, child: &Body) -> bool {
        matches!(
            (self, child),
            (Body::Root(_), Body::Backend(_))
                | (Body::Backend(_), Body::Session(_))
                | (Body::Session(_), Body::Window(_))
                | (Body::Window(_), Body::Pane(_))
        )
    }
    pub fn active(&self) -> Option<Id> {
        match self {
            Body::Root(root) => root.active,
            Body::Backend(backend) => backend.active,
            Body::Session(session) => session.active,
            Body::Window(window) => window.active,
            Body::Pane(_) => None,
        }
    }
    /// Keep the children `keep` takes, asked in the order `children` lists them.
    pub fn retain(&mut self, mut keep: impl FnMut(Id) -> bool) {
        match self {
            Body::Root(root) => root.backends.retain(|id| keep(*id)),
            Body::Backend(backend) => backend.sessions.retain(|id| keep(*id)),
            Body::Session(session) => session.windows.retain(|id| keep(*id)),
            Body::Window(window) => {
                window.layout = (window.layout.as_ref()).and_then(|layout| layout.retain(&mut keep))
            }
            Body::Pane(_) => {}
        }
    }
    /// Stop containing `child` (it moved to another container).
    pub fn detach(&mut self, child: Id) {
        self.retain(|id| id != child);
        let active = match self {
            Body::Root(root) => &mut root.active,
            Body::Backend(backend) => &mut backend.active,
            Body::Session(session) => &mut session.active,
            Body::Window(window) => &mut window.active,
            Body::Pane(_) => return,
        };
        if *active == Some(child) {
            *active = None;
        }
    }
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}+{}+{}", self.cols, self.rows, self.x, self.y)?;
        match &self.cell {
            Cell::Pane(id) => write!(f, ":{id}"),
            Cell::Split(axis, children) => {
                let gap = if *axis == Axis::Columns { " | " } else { " / " };
                f.write_str("(")?;
                for (index, child) in children.iter().enumerate() {
                    write!(f, "{}{child}", if index > 0 { gap } else { "" })?;
                }
                f.write_str(")")
            }
        }
    }
}

/// Flags as letters: a(ctivity) b(ell) A(ttention), `-` for none.
pub fn flags(value: u8) -> String {
    let letters: String = [
        (crate::ACTIVITY, 'a'),
        (crate::BELL, 'b'),
        (crate::ATTENTION, 'A'),
    ]
    .iter()
    .filter(|(flag, _)| value & flag != 0)
    .map(|(_, letter)| *letter)
    .collect();
    if letters.is_empty() {
        "-".into()
    } else {
        letters
    }
}

impl fmt::Display for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let id = |value: Option<Id>| value.map_or("-".to_owned(), |id| id.to_string());
        match self {
            Body::Root(root) => write!(f, "root active={} {:?}", id(root.active), root.backends),
            Body::Backend(b) => {
                let external = if b.external { " external" } else { "" };
                let (kind, label, active) = (&b.kind, &b.label, id(b.active));
                write!(
                    f,
                    "backend {kind:?} {label:?}{external} active={active} {:?}",
                    b.sessions
                )
            }
            Body::Session(s) => {
                write!(
                    f,
                    "session {:?} active={} {:?}",
                    s.name,
                    id(s.active),
                    s.windows
                )?;
                for client in &s.clients {
                    write!(
                        f,
                        " client={:?} {}x{}",
                        client.name, client.cols, client.rows
                    )?;
                }
                f.write_str(if s.detached { " detached" } else { "" })
            }
            Body::Window(w) => {
                let layout = w.layout.as_ref().map_or("-".to_owned(), Layout::to_string);
                let zoom = if w.zoomed { " zoomed" } else { "" };
                let renamed = if w.renamed { " renamed" } else { "" };
                let detached = if w.detached { " detached" } else { "" };
                write!(
                    f,
                    "window {:?}{renamed}{detached} active={}{zoom} {} {layout}",
                    w.name,
                    id(w.active),
                    flags(w.flags)
                )
            }
            Body::Pane(p) => {
                write!(
                    f,
                    "pane {:?} {}x{} {} command={:?} directory={:?}",
                    p.title,
                    p.cols,
                    p.rows,
                    flags(p.flags),
                    p.command,
                    p.directory
                )?;
                if !p.tty.is_empty() {
                    write!(f, " tty={:?}", p.tty)?;
                }
                if let Some(a) = &p.agent {
                    let (app, state, kind, progress, message) =
                        (&a.app, a.state, a.kind, a.progress, &a.message);
                    write!(
                        f,
                        " agent={app:?} {state:?} {kind:?} {progress:?} {message:?}"
                    )?;
                }
                if let Some(chat) = p.chat {
                    write!(f, " chat={chat}")?;
                }
                f.write_str(if p.detached { " detached" } else { "" })
            }
        }
    }
}
