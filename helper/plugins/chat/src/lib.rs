//! A chat as a tree of states on helper/protocol/state (README.md), the way a directory listing and its files are, in the
//! protocol's own shapes (`messages::api`, part chat): a small listing (`ChatListing`) names the chat's history blocks
//! and open records by root and holds the chat's value; each sealed block of the frozen history (`ChatBlock`) is a state
//! that never changes again; the records after them (`ChatRecords`: the history not yet in a block, then the records
//! still changing) are one state, replaced whole on every change. A record's tool output and its diffs are states of
//! their own, opened when shown; the record names each by length and root (`ChatFile`). One shape for every harness.
//! Pure: no I/O, no timers.

use messages::api::{ChatBlock, ChatCloseParams, ChatFile, ChatKey, ChatKeyBlock, ChatKeyChat, ChatKeyDiff, ChatKeyOpen, ChatKeyOutput};
use messages::api::{ChatListing, ChatOpenParams, ChatRecord, ChatRecords, ChatValue, command};
use state::hash::Hash;
use state::{Change, Runs, State};
use std::collections::{BTreeMap, BTreeSet};
use zstd::Zstd;

/// A history block's most encoded records (a memory page, as scrollback's): a record never crosses blocks, and one
/// longer than this has a block of its own.
pub const PAGE: usize = 16 * 1024;

/// A chat's states, by their id in the chat (the driver maps `chat.open`'s `ChatKey` to a chat and one of these).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Child {
    /// The listing (`ChatListing`).
    Top,
    /// The records after the blocks (`ChatRecords`).
    Open,
    /// A sealed block of history, counted from the oldest (`ChatBlock`).
    Block(usize),
    /// A record's tool output, by the record's id: its text.
    Output(String),
    /// A record's diff of its document at an index: its text.
    Diff(String, usize),
}

/// A record with its big parts, which go as states of their own: its tool output and each document's diff, in the
/// documents' order (the record's references to them are set from these); a subagent's records (its tool's children)
/// the same way, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub record: ChatRecord,
    pub output: String,
    pub diffs: Vec<String>,
    pub children: Vec<Item>,
}

/// Sets a state's bytes; a new version gives its key and the chunks that changed (its root to push, also when none did).
fn set(state: &mut State, child: Child, bytes: &[u8]) -> Option<(Child, Runs)> {
    let version = state.version();
    let runs = state.set(bytes);
    (state.version() != version).then_some((child, runs))
}

/// The item's record as the chat holds it: its output and diffs set as states of their own (their keys go to `names`).
fn hold(parts: &mut BTreeMap<Child, State>, item: &Item, names: &mut BTreeSet<Child>, changed: &mut Vec<(Child, Runs)>) -> ChatRecord {
    let (mut record, id) = (item.record.clone(), item.record.id.clone());
    assert_eq!(item.diffs.len(), record.documents.len(), "record {id}: a diff per document");
    assert_eq!(item.children.len(), record.tool.as_ref().map_or(0, |t| t.children.len()), "record {id}: an item per subagent record");
    let mut file = |child: Child, text: &str| {
        if text.is_empty() { return None }
        let state = parts.entry(child.clone()).or_default();
        changed.extend(set(state, child.clone(), text.as_bytes()));
        names.insert(child);
        Some(ChatFile { length: text.len() as u64, root: state.root().to_vec() })
    };
    record.output = file(Child::Output(id.clone()), &item.output);
    for (i, (document, diff)) in record.documents.iter_mut().zip(&item.diffs).enumerate() {
        document.diff = file(Child::Diff(id.clone(), i), diff);
    }
    if let Some(tool) = record.tool.as_mut() {
        tool.children = item.children.iter().map(|child| hold(parts, child, names, changed)).collect();
    }
    record
}

/// The sending side of one chat.
#[derive(Default)]
pub struct Chat {
    top: State,
    open: State,
    blocks: Vec<State>,
    /// The frozen records not yet in a block, and their encoded size.
    unsealed: Vec<ChatRecord>,
    size: usize,
    /// The records' outputs and diffs; `kept` are the frozen records' (the others go with their record).
    parts: BTreeMap<Child, State>,
    kept: BTreeSet<Child>,
}

impl Chat {
    /// `frozen`: the records that froze since the last call, in order (they follow the history and never change
    /// again); `open`: the records after them, still changing (the last one, or the few a harness still finishes);
    /// `value`: the chat's settings and status. Returns the states that changed (a new version: its root to push, also
    /// with no chunk changed) with the chunk positions that did (to push before anyone asks). The items may be shared
    /// (`Rc<Item>`): nothing of them is copied but what changed.
    pub fn set<I: std::borrow::Borrow<Item>>(&mut self, frozen: &[I], open: &[I], value: &ChatValue) -> Vec<(Child, Runs)> {
        let mut changed = Vec::new();
        for item in frozen {
            let record = hold(&mut self.parts, item.borrow(), &mut self.kept, &mut changed);
            let size = record.encoded().len();
            if !self.unsealed.is_empty() && self.size + size > PAGE {
                let raw = ChatRecords { records: std::mem::take(&mut self.unsealed) }.encoded();
                let mut data = Vec::new();
                Zstd::new().compress(&raw, &mut data);
                let mut block = State::default();
                changed.extend(set(&mut block, Child::Block(self.blocks.len()), &ChatBlock { length: raw.len() as u64, data }.encoded()));
                self.blocks.push(block);
                self.size = 0;
            }
            self.size += size;
            self.unsealed.push(record);
        }
        let (mut records, mut named) = (self.unsealed.clone(), BTreeSet::new());
        records.extend(open.iter().map(|item| hold(&mut self.parts, item.borrow(), &mut named, &mut changed)));
        changed.extend(set(&mut self.open, Child::Open, &ChatRecords { records }.encoded()));
        self.parts.retain(|child, _| self.kept.contains(child) || named.contains(child));
        let blocks = self.blocks.iter().map(|block| block.root().to_vec()).collect();
        let listing = ChatListing { blocks, open: self.open.root().to_vec(), value: value.clone(), ..ChatListing::default() };
        changed.extend(set(&mut self.top, Child::Top, &listing.encoded()));
        changed
    }

    /// One of its states, to announce, answer commands about and stream.
    pub fn state(&self, child: &Child) -> Option<&State> {
        match child {
            Child::Top => Some(&self.top),
            Child::Open => Some(&self.open),
            Child::Block(i) => self.blocks.get(*i),
            part => self.parts.get(part),
        }
    }
}

/// What a complete state names for the connection's `state::Table`: the listing, its blocks and its open records by
/// root (so the chat reads only as a snapshot the sender had); the others nothing. A record's output and diffs are
/// states the app opens apart, when it shows them.
pub fn children(child: &Child, state: &State) -> Vec<(Child, Option<Hash>)> {
    let named = if *child == Child::Top { listing(state).map(|(named, _)| named) } else { None };
    named.unwrap_or_default().into_iter().map(|(child, root)| (child, Some(root))).collect()
}

/// A listing's states by root (the blocks, then the open one) and the chat's value.
fn listing(top: &State) -> Option<(Vec<(Child, Hash)>, ChatValue)> {
    let ChatListing { blocks, open, value, .. } = ChatListing::decode(&top.bytes())?;
    let mut named = blocks.into_iter().enumerate().map(|(i, root)| Some((Child::Block(i), root.try_into().ok()?))).collect::<Option<Vec<_>>>()?;
    named.push((Child::Open, open.try_into().ok()?));
    Some((named, value))
}

// A page can include one record larger than PAGE.
const MAX_BLOCK: usize = 16 << 20;

/// A block's records, decompressed.
fn block(state: &State) -> Option<ChatRecords> {
    let ChatBlock { length, data } = ChatBlock::decode(&state.bytes())?;
    let length = usize::try_from(length).ok().filter(|&n| n <= MAX_BLOCK)?;
    let mut raw = Vec::new();
    Zstd::new().decompress(&data, length, &mut raw)?;
    if raw.len() != length { return None }
    ChatRecords::decode(&raw)
}

/// The chat once the listing and every state it names are complete with the roots it names (one the sender had):
/// its records in order (outputs and diffs by length and root) and its value. `state`: a child's complete state.
pub fn read<'a>(state: impl Fn(&Child) -> Option<&'a State>) -> Option<(Vec<ChatRecord>, ChatValue)> {
    let (named, value) = listing(state(&Child::Top)?)?;
    let held = |(child, root): (Child, Hash)| state(&child).filter(|held| held.root() == root);
    let mut states = named.into_iter().map(held).collect::<Option<Vec<_>>>()?;
    let open = states.pop()?;
    let mut out = Vec::new();
    for state in states { out.extend(block(state)?.records) }
    out.extend(ChatRecords::decode(&open.bytes())?.records);
    Some((out, value))
}

/// A state as the app takes it, whole (its links have no MTU and it keeps no replica): the listing, records (a block's
/// decompressed), or a text.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Listing(ChatListing),
    Records(ChatRecords),
    Text(String),
}

/// One of a chat's states as its value; None: not one this chat makes.
pub fn value(child: &Child, state: &State) -> Option<Value> {
    Some(match child {
        Child::Top => Value::Listing(ChatListing::decode(&state.bytes())?),
        Child::Open => Value::Records(ChatRecords::decode(&state.bytes())?),
        Child::Block(_) => Value::Records(block(state)?),
        Child::Output(_) | Child::Diff(..) => Value::Text(String::from_utf8(state.bytes()).ok()?),
    })
}

/// The chat command a table change of chat `chat` is: chat.open with the child's key, chat.close.
pub fn command(chat: u32, change: Change<Child>) -> command::Chat {
    let key = |child| match child {
        Child::Top => ChatKey::Chat(ChatKeyChat { chat }),
        Child::Open => ChatKey::Open(ChatKeyOpen { chat }),
        Child::Block(index) => ChatKey::Block(ChatKeyBlock { chat, index: index as u32 }),
        Child::Output(record) => ChatKey::Output(ChatKeyOutput { chat, record }),
        Child::Diff(record, document) => ChatKey::Diff(ChatKeyDiff { chat, record, document: document as u32 }),
    };
    match change {
        Change::Open(object, child) => command::Chat::Open(ChatOpenParams { object, key: key(child) }),
        Change::Close(object) => command::Chat::Close(ChatCloseParams { object }),
    }
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;
