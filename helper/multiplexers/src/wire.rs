//! Units as bytes, for a protocol to pack into datagrams as it likes: each unit is read on its own and delimits itself.
//! A unit: id, version, key, a byte with the format and the kind (`FORMAT << 3 | kind`: a decoder reads only its own
//! format), the body, the children's versions. Numbers are LEB128; text is its length and UTF-8; an optional id is 0
//! or the id + 1 (an optional number likewise); the children's versions are distances back from the unit's own (they change with or before it).
use crate::model::Unit;
use crate::{
    Agent, Axis, Backend, Body, Cell, Client, Id, Kind, Layout, Pane, Root, Session, State,
    Version, Window,
};

pub(crate) const STATES: [State; 6] = [
    State::Unknown,
    State::Idle,
    State::Working,
    State::Blocked,
    State::Done,
    State::Error,
];
pub(crate) const KINDS: [Kind; 3] = [Kind::Permission, Kind::Question, Kind::Auth];

struct Writer<'a>(&'a mut Vec<u8>);

impl Writer<'_> {
    fn number(&mut self, mut value: u64) {
        for _ in 0..10 {
            let byte = value as u8 & 0x7f;
            value >>= 7;
            self.0.push(byte | if value == 0 { 0 } else { 0x80 });
            if value == 0 {
                break;
            }
        }
    }
    fn text(&mut self, text: &str) {
        self.number(text.len() as u64);
        self.0.extend_from_slice(text.as_bytes());
    }
    fn id(&mut self, id: Option<Id>) {
        self.number(id.map_or(0, |id| u64::from(id) + 1));
    }
    fn ids(&mut self, ids: &[Id]) {
        self.number(ids.len() as u64);
        for id in ids {
            self.number(u64::from(*id));
        }
    }
    fn layout(&mut self, layout: &Layout) {
        for value in [layout.x, layout.y, layout.cols, layout.rows] {
            self.number(u64::from(value));
        }
        match &layout.cell {
            Cell::Pane(id) => self.number(u64::from(*id) << 1),
            Cell::Split(axis, children) => {
                let axis = u64::from(*axis == Axis::Rows);
                self.number((children.len() as u64) << 2 | axis << 1 | 1);
                for child in children {
                    self.layout(child);
                }
            }
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn number(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *self.bytes.get(self.at)?;
            self.at += 1;
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    fn small<T: TryFrom<u64>>(&mut self) -> Option<T> {
        T::try_from(self.number()?).ok()
    }
    fn text(&mut self) -> Option<String> {
        let length: usize = self.small()?;
        let bytes = self.bytes.get(self.at..self.at.checked_add(length)?)?;
        self.at += length;
        String::from_utf8(bytes.to_vec()).ok()
    }
    fn id(&mut self) -> Option<Option<Id>> {
        let value: u64 = self.number()?;
        (value != 0)
            .then(|| Id::try_from(value - 1).ok())
            .map_or(Some(None), |id| id.map(Some))
    }
    /// A count of things each at least a byte long: no more than the bytes left.
    fn count(&mut self) -> Option<usize> {
        self.small()
            .filter(|count| *count <= self.bytes.len() - self.at)
    }
    fn ids(&mut self) -> Option<Vec<Id>> {
        (0..self.count()?).map(|_| self.small()).collect()
    }
    fn layout(&mut self, depth: usize) -> Option<Layout> {
        let [x, y, cols, rows] = [(); 4].map(|_| self.small::<u16>());
        let cell = self.number()?;
        let cell = if cell & 1 == 0 {
            Cell::Pane(Id::try_from(cell >> 1).ok()?)
        } else {
            let axis = if cell >> 1 & 1 == 1 {
                Axis::Rows
            } else {
                Axis::Columns
            };
            let count = usize::try_from(cell >> 2)
                .ok()
                .filter(|count| *count <= self.bytes.len() - self.at)?;
            let children = (0..count).map(|_| self.layout(depth + 1).filter(|_| depth < 64));
            Cell::Split(axis, children.collect::<Option<_>>()?)
        };
        Some(Layout {
            x: x?,
            y: y?,
            cols: cols?,
            rows: rows?,
            cell,
        })
    }
    fn flag(&mut self) -> Option<bool> {
        match self.number()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    /// The body of kind `kind`.
    fn body(&mut self, kind: u64) -> Option<Body> {
        Some(match kind {
            0 => Body::Root(Root {
                active: self.id()?,
                backends: self.ids()?,
            }),
            1 => Body::Backend(Backend {
                kind: self.text()?,
                label: self.text()?,
                external: self.flag()?,
                active: self.id()?,
                sessions: self.ids()?,
            }),
            2 => Body::Session(Session {
                name: self.text()?,
                active: self.id()?,
                windows: self.ids()?,
                clients: (0..self.count()?)
                    .map(|_| {
                        Some(Client {
                            name: self.text()?,
                            cols: self.small()?,
                            rows: self.small()?,
                        })
                    })
                    .collect::<Option<_>>()?,
                detached: self.flag()?,
            }),
            3 => {
                let (name, active, flags) = (self.text()?, self.id()?, self.small::<u16>()?);
                let layout = match self.number()? {
                    0 => None,
                    1 => Some(self.layout(0)?),
                    _ => return None,
                };
                Body::Window(Window {
                    name,
                    active,
                    zoomed: flags & 1 == 1,
                    flags: u8::try_from(flags >> 1).ok()?,
                    layout,
                    renamed: self.flag()?,
                    detached: self.flag()?,
                })
            }
            4 => Body::Pane(Pane {
                title: self.text()?,
                command: self.text()?,
                directory: self.text()?,
                tty: self.text()?,
                cols: self.small()?,
                rows: self.small()?,
                flags: self.small()?,
                agent: match self.small::<usize>()? {
                    0 => None,
                    state => Some(Agent {
                        state: *STATES.get(state - 1)?,
                        kind: match self.small::<usize>()? {
                            0 => None,
                            kind => Some(*KINDS.get(kind - 1)?),
                        },
                        progress: match self.small::<u16>()? {
                            0 => None,
                            progress => Some(u8::try_from(progress - 1).ok()?),
                        },
                        app: self.text()?,
                        message: self.text()?,
                    }),
                },
                detached: self.flag()?,
                chat: match self.number()? {
                    0 => None,
                    chat => Some(chat - 1),
                },
            }),
            _ => return None,
        })
    }
}

impl Unit {
    /// The encoding's format, in every unit's kind byte; 0 was the encoding without keys and backends, 1 the one
    /// without panes' chats.
    pub const FORMAT: u8 = 2;
    /// Appends the unit's bytes.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let mut out = Writer(out);
        out.number(u64::from(self.id));
        out.number(u64::from(self.version));
        out.text(&self.key);
        let kind = match &self.body {
            Body::Root(_) => 0,
            Body::Backend(_) => 1,
            Body::Session(_) => 2,
            Body::Window(_) => 3,
            Body::Pane(_) => 4,
        };
        out.number(u64::from(Self::FORMAT) << 3 | kind);
        match &self.body {
            Body::Root(root) => {
                out.id(root.active);
                out.ids(&root.backends);
            }
            Body::Backend(backend) => {
                out.text(&backend.kind);
                out.text(&backend.label);
                out.number(u64::from(backend.external));
                out.id(backend.active);
                out.ids(&backend.sessions);
            }
            Body::Session(session) => {
                out.text(&session.name);
                out.id(session.active);
                out.ids(&session.windows);
                out.number(session.clients.len() as u64);
                for client in &session.clients {
                    out.text(&client.name);
                    out.number(u64::from(client.cols));
                    out.number(u64::from(client.rows));
                }
                out.number(u64::from(session.detached));
            }
            Body::Window(window) => {
                out.text(&window.name);
                out.id(window.active);
                out.number(u64::from(window.flags) << 1 | u64::from(window.zoomed));
                out.number(u64::from(window.layout.is_some()));
                if let Some(layout) = &window.layout {
                    out.layout(layout);
                }
                out.number(u64::from(window.renamed));
                out.number(u64::from(window.detached));
            }
            Body::Pane(pane) => {
                for text in [&pane.title, &pane.command, &pane.directory, &pane.tty] {
                    out.text(text);
                }
                for value in [pane.cols, pane.rows, u16::from(pane.flags)] {
                    out.number(u64::from(value));
                }
                let agent = pane.agent.as_ref();
                let state =
                    agent.map(|agent| STATES.iter().position(|s| *s == agent.state).unwrap());
                out.number(state.map_or(0, |state| state as u64 + 1));
                if let Some(agent) = agent {
                    let kind = agent
                        .kind
                        .map(|kind| KINDS.iter().position(|k| *k == kind).unwrap());
                    out.number(kind.map_or(0, |kind| kind as u64 + 1));
                    out.number(agent.progress.map_or(0, |progress| u64::from(progress) + 1));
                    out.text(&agent.app);
                    out.text(&agent.message);
                }
                out.number(u64::from(pane.detached));
                out.number(pane.chat.map_or(0, |chat| chat + 1));
            }
        }
        for version in &self.versions {
            out.number(u64::from(self.version - version));
        }
    }
    /// The unit at the start of `bytes` and how many bytes it took; None for anything that is not one.
    pub fn decode(bytes: &[u8]) -> Option<(Unit, usize)> {
        let mut read = Reader { bytes, at: 0 };
        let (id, version, key): (Id, Version, String) =
            (read.small()?, read.small()?, read.text()?);
        let kind = read
            .number()
            .filter(|kind| kind >> 3 == u64::from(Self::FORMAT))?;
        let body = read.body(kind & 7)?;
        let versions = (body.children().iter())
            .map(|_| version.checked_sub(read.small()?))
            .collect::<Option<_>>()?;
        let unit = Unit {
            id,
            version,
            key,
            body,
            versions,
        };
        Some((unit, read.at))
    }
}

#[cfg(test)]
#[path = "wire.test.rs"]
mod tests;
