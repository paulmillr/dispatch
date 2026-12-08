//! Terminal multiplexer state: one versioned model of sessions -> windows -> panes for tmux, herdr and a plain pty
//! ("native"), the adapters that turn each multiplexer's wire traffic into model edits and model commands into wire
//! traffic, and the receiver side (`Replica`) that shows a tree the model had from units arriving in any order, some
//! never.
//! Pure: no sockets, no processes, no clocks.
//! Start a checked native Herdr observer; execute its returned updates on the host.
//! ```
//! use dispatch_protocol_mux::herdr::{binary::Protocol, observer::Observer};
//! let mut updates = Vec::new();
//! let observer = Observer::new(Protocol::new(22).unwrap(), "terminal_id".into(), 100, 30, &mut updates);
//! ```
pub mod frames;
pub mod herdr;
pub mod json;
pub mod lines;
pub mod model;
pub mod native;
pub mod node;
pub mod replica;
pub mod simd;
pub mod tmux;
mod wire;

pub use lines::Lines;
pub use model::{Event, Hint, Model, Snapshot, Unit};
pub use node::{
    Agent, Axis, Backend, Body, Cell, Client, Kind, Layout, Pane, Root, Session, State, Window,
};
pub use replica::Replica;

/// A node: the model hands them out, adapters map their multiplexer's own keys onto them.
pub type Id = u16;
/// A model step; 0 is "nothing yet".
pub type Version = u32;

/// Output arrived while the pane was not shown.
pub const ACTIVITY: u8 = 1;
/// A bell pending a visit (or one the multiplexer reports for the window).
pub const BELL: u8 = 2;
/// A notification for the user (a caller saw one in the pane's output); agents report through `Pane::agent`.
pub const ATTENTION: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No such node, or not one this adapter or command can address.
    Unknown,
    /// This multiplexer has no such operation.
    Unsupported,
    /// Bytes that do not follow the multiplexer's grammar.
    Malformed,
}

/// Where bytes travel: the multiplexer's control connection or one pane's own stream (herdr terminals, a pty).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Channel {
    Control,
    Pane(Id),
}

/// What an adapter asks its caller to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    /// Write these bytes (one line for line protocols) on the channel. A herdr API line is its own connection.
    Write(Channel, Vec<u8>),
    /// Start the pane's own stream (herdr: `herdr terminal session control <target> --cols C --rows R`).
    Open {
        pane: Id,
        target: String,
        cols: u16,
        rows: u16,
    },
    /// Stop the pane's own stream.
    Close(Id),
    /// Set the pane's terminal size (native: the pty's window size).
    Resize { pane: Id, cols: u16, rows: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    /// A session under the root, a window under a session.
    Create {
        parent: Id,
    },
    Split {
        pane: Id,
        axis: Axis,
    },
    Focus(Id),
    /// A window's area or a pane's terminal.
    Resize {
        id: Id,
        cols: u16,
        rows: u16,
    },
    Close(Id),
    Rename {
        id: Id,
        name: &'a str,
    },
    Input {
        pane: Id,
        bytes: &'a [u8],
    },
    /// Receive this pane's output at this size (herdr streams one terminal per attach; tmux streams every pane).
    Attach {
        pane: Id,
        cols: u16,
        rows: u16,
    },
    Detach(Id),
    /// Scroll a pane whose multiplexer keeps its history and decides what a wheel or page key does there.
    Scroll {
        pane: Id,
        scroll: Scroll,
    },
}

/// Where a pane's history is, for a backend that keeps it (herdr renders the pane): `offset` rows back from the
/// bottom, of `max` rows above the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub offset: u64,
    pub max: u64,
}

/// One scroll step: `lines` up (positive) or down, from a page key or the wheel at a cell, with its modifiers
/// (shift 1, control 2, alt 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scroll {
    pub lines: i32,
    pub page: bool,
    pub column: u16,
    pub row: u16,
    pub modifiers: u8,
}

/// One multiplexer's translation, the same shape for each: received data in, model edits and `Out`s out. Adapters
/// stage edits; the caller commits (`Model::commit`), e.g. after each read, so one read is one step.
pub trait Adapter {
    /// Begin: queries a driving adapter sends before anything arrives.
    fn start(&mut self, model: &mut Model, out: &mut Vec<Out>);
    /// Data received on a channel: one line without its `\n` for line protocols (tmux, herdr; cut them with
    /// `Lines`, one per connection), any chunk for a pty (native).
    fn receive(
        &mut self,
        model: &mut Model,
        channel: Channel,
        data: &[u8],
        out: &mut Vec<Out>,
    ) -> Result<(), Error>;
    /// A line someone else wrote to the multiplexer (an observed control client), so replies can be read.
    fn sent(&mut self, channel: Channel, line: &[u8]);
    fn command(
        &mut self,
        model: &mut Model,
        command: Command,
        out: &mut Vec<Out>,
    ) -> Result<(), Error>;
    /// The multiplexer's own key of a node (tmux `@2`, herdr `w1:t1`), and back.
    fn key(&self, id: Id) -> Option<&str>;
    fn id(&self, key: &str) -> Option<Id>;
}

/// A multiplexer's own keys for model nodes, both ways.
#[derive(Clone, Debug, Default)]
pub struct Keys {
    ids: std::collections::HashMap<String, Id, std::hash::BuildHasherDefault<Fnv>>,
    keys: std::collections::BTreeMap<Id, String>,
}

/// FNV-1a: keys are short ids, for which SipHash's setup costs more than the whole lookup.
#[derive(Default)]
struct Fnv(u64);

impl std::hash::Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

/// Node ids a stream's nodes always leave free for the host's own (`Keys::bounded`).
pub const RESERVE: usize = 4096;

impl Keys {
    pub fn id(&self, key: &str) -> Option<Id> {
        self.ids.get(key).copied()
    }
    pub fn key(&self, id: Id) -> Option<&str> {
        self.keys.get(&id).map(String::as_str)
    }
    /// Every key, in node order.
    pub fn ids(&self) -> impl Iterator<Item = (&str, Id)> {
        self.keys.iter().map(|(id, key)| (key.as_str(), *id))
    }
    /// The node for `key`; when the model has none, made from `node`: its key in the model (the multiplexer's name,
    /// unique within the backend) and its body.
    pub fn node(
        &mut self,
        model: &mut Model,
        key: &str,
        node: impl FnOnce() -> (String, Body),
    ) -> Id {
        self.bounded(model, key, usize::MAX, node).expect("every node id is in use")
    }
    /// `node` as another program describes it (herdr's), with no count of its own: None once the model keeps only
    /// `RESERVE` ids free, as a tmux stream's (`bounded`), never the model's last ids.
    pub fn described(&mut self, model: &mut Model, key: &str, node: impl FnOnce() -> (String, Body)) -> Option<Id> {
        self.bounded(model, key, usize::MAX - 1, node)
    }
    /// `node`, made only while these keys number fewer than `limit` and the model keeps `RESERVE` ids free (no limit:
    /// as `Model::create`): a stream that names ever more nodes gets None, never the model's last ids.
    pub fn bounded(
        &mut self,
        model: &mut Model,
        key: &str,
        limit: usize,
        node: impl FnOnce() -> (String, Body),
    ) -> Option<Id> {
        if let Some(id) = self.id(key).filter(|id| model.node(*id).is_some()) {
            return Some(id);
        }
        if self.keys.len() >= limit {
            return None;
        }
        let (name, body) = node();
        let id = if limit == usize::MAX { model.create(&name, body) } else { model.try_create(&name, body, RESERVE)? };
        if let Some(old) = self.ids.insert(key.to_owned(), id) {
            self.keys.remove(&old);
        }
        self.keys.insert(id, key.to_owned());
        Some(id)
    }
    /// Forget keys whose nodes the model removed.
    pub fn prune(&mut self, model: &Model) {
        let ids = &mut self.ids;
        self.keys.retain(|id, key| {
            let live = model.node(*id).is_some();
            if !live {
                ids.remove(key);
            }
            live
        });
    }
}

#[cfg(test)]
mod testing;

#[cfg_attr(not(feature = "control"), doc = "```compile_fail\nuse dispatch_protocol_mux::control::native::Port;\n```")]
pub mod control;
#[cfg(test)]
#[path = "control/writes.test.rs"]
mod writes_tests;
#[cfg(test)]
#[path = "control/state.test.rs"]
mod control_tests;

#[cfg(all(test, feature = "control"))]
#[path = "control/input.test.rs"]
mod input_tests;

#[cfg(all(test, feature = "control"))]
#[path = "control/probe.test.rs"]
mod probe_tests;

#[cfg(all(test, feature = "control"))]
#[path = "control/native.test.rs"]
mod native_tests;
