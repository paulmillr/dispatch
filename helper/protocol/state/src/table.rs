//! The receiving side of one connection (spec "Files stream": a listing is "tree of state machines", synced
//! "recursively (as rsync does pretty much)", "absolutely same ... for muxers/ptys! and for chats"): every state open on
//! it, each under an object id the table picks, with its key (the part's open, without the id) and its replica. A
//! state's value can name keys of its own (a deep directory's entries, a chat's blocks): those open when it names them
//! and close when it no longer does. Ids belong to the connection, whatever part a key is of. No I/O: what to send
//! comes back as changes (the part's open and close commands) and the commands the part carries.

use crate::hash::Hash;
use crate::{Command, Notify, Object, Replica, State};
use std::collections::{BTreeMap, BTreeSet};

/// What to send for the table, as the key's part's commands: open the key under the id (files.open, chat.open, ...;
/// for an id already open, its key replaced), close the id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change<K> {
    Open(u32, K),
    Close(u32),
}

/// The keys a complete state's value names, each with the root it names (None: the sender's newest).
pub type Children<K> = fn(&K, &State) -> Vec<(K, Option<Hash>)>;

struct Entry<K> {
    key: K,
    replica: Replica,
    /// The entry whose value opened it (None: the caller did, it stays until closed).
    parent: Option<u32>,
    /// The root wanted (the parent's value names it, or the caller does): it is settled only at that one.
    pin: Option<Hash>,
    /// The entries its value opened.
    children: BTreeSet<u32>,
}

/// One connection's open states, by object id and by key.
pub struct Table<K> {
    entries: BTreeMap<u32, Entry<K>>,
    ids: BTreeMap<K, u32>,
    /// Where the search for a free id starts: one past the last given, so an id comes back only after all others did
    /// (a late notification for a closed state then finds nothing rather than another state).
    next: u32,
    children: Children<K>,
}

impl<K: Ord + Clone> Table<K> {
    pub fn new(children: Children<K>) -> Self {
        Self { entries: BTreeMap::new(), ids: BTreeMap::new(), next: 0, children }
    }

    /// Opens `key` from a state held before (a cached file; `State::default()`: nothing), until `close`, wanted at
    /// `pin` (None: the sender's newest; a chat record names its output's root). A key open already keeps its id and
    /// replica, takes the pin, and now stays until closed.
    pub fn open(&mut self, key: K, from: State, pin: Option<Hash>) -> Vec<Change<K>> {
        let Some(&id) = self.ids.get(&key) else { return vec![Change::Open(self.add(key.clone(), from, None, pin), key)] };
        self.detach(id);
        self.entries.get_mut(&id).expect("an open key has an entry").pin = pin;
        Vec::new()
    }

    /// Gives the state open under `old` a new key (files: a directory's deep on or off): the same id and replica; what
    /// the old key's value opened closes, the new key's opens.
    pub fn rekey(&mut self, old: &K, key: K) -> Vec<Change<K>> {
        let id = self.ids.remove(old).expect("rekey: the old key is open");
        assert!(self.ids.insert(key.clone(), id).is_none(), "rekey: the new key is not open");
        let entry = self.entries.get_mut(&id).expect("an open key has an entry");
        entry.key = key.clone();
        let children = std::mem::take(&mut entry.children);
        let mut out = vec![Change::Open(id, key)];
        for child in self.sorted(children) { self.remove(child, &mut out) }
        out.extend(self.reconcile(id));
        out
    }

    /// Stops syncing `key` and everything its value opened, freeing their ids.
    pub fn close(&mut self, key: &K) -> Vec<Change<K>> {
        let mut out = Vec::new();
        if let Some(&id) = self.ids.get(key) { self.remove(id, &mut out) }
        out
    }

    /// Takes what the sender sent for the object it names (nothing for one not open: closed since). A value complete at
    /// a new version opens the keys it names and closes the ones it no longer does.
    pub fn apply(&mut self, notify: Notify) -> Vec<Change<K>> {
        let id = notify.object();
        let Some(entry) = self.entries.get_mut(&id) else { return Vec::new() };
        if entry.replica.apply(notify) { self.reconcile(id) } else { Vec::new() }
    }

    /// What to send for what came (`Replica::reply`, each state's): the acks, and what a resent root or a walk asks.
    /// A complete state sends nothing more: its sender resends a root no have-set acknowledged (a newer listing too).
    pub fn reply(&mut self) -> Vec<Command> {
        self.entries.iter_mut().filter_map(|(&id, entry)| entry.replica.reply(id)).collect()
    }

    /// What to send for each state not complete (opening it: a cached one's walk, or its have-set): the get_hashes,
    /// else the have/need set.
    pub fn ask(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
        for (&id, entry) in self.entries.iter_mut().filter(|(_, entry)| !entry.replica.complete()) {
            let command = entry.replica.ask(id);
            assert!(!entry.replica.complete(), "a walk never completes a replica: apply pins a matching root");
            out.push(command.unwrap_or_else(|| entry.replica.have(id)));
        }
        out
    }

    /// The state open under `key` once it is the sender's.
    pub fn state(&self, key: &K) -> Option<&State> { self.entries[self.ids.get(key)?].replica.state() }

    /// The key open under `object`.
    pub fn key(&self, object: u32) -> Option<&K> { Some(&self.entries.get(&object)?.key) }

    /// Every open state in key order: its id, key and replica.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &K, &Replica)> {
        self.ids.iter().map(|(key, &id)| (id, key, &self.entries[&id].replica))
    }

    /// Makes what `id`'s complete value opened what it names now: the dropped close, in key order; the new open, after
    /// them, in its order. A key open otherwise stays as it is. Until the value is complete what it opened stays.
    fn reconcile(&mut self, id: u32) -> Vec<Change<K>> {
        let entry = &self.entries[&id];
        let Some(state) = entry.replica.state() else { return Vec::new() };
        let named = (self.children)(&entry.key, state);
        let keys: BTreeSet<&K> = named.iter().map(|(key, _)| key).collect();
        let gone: Vec<u32> = entry.children.iter().copied().filter(|child| !keys.contains(&self.entries[child].key)).collect();
        let mut out = Vec::new();
        for child in self.sorted(gone.into_iter().collect()) { self.remove(child, &mut out) }
        for (key, pin) in named {
            let Some(&child) = self.ids.get(&key) else {
                out.push(Change::Open(self.add(key.clone(), State::default(), Some(id), pin), key));
                continue;
            };
            let child = self.entries.get_mut(&child).expect("an open key has an entry");
            if child.parent == Some(id) { child.pin = pin }
        }
        out
    }

    /// A new entry under the next free id.
    fn add(&mut self, key: K, from: State, parent: Option<u32>, pin: Option<Hash>) -> u32 {
        let free = (0..=u32::MAX).map(|i| self.next.wrapping_add(i)).find(|id| !self.entries.contains_key(id));
        let id = free.expect("at most 2^32 states open on one connection (object ids are u32)");
        self.next = id.wrapping_add(1);
        if let Some(parent) = parent { self.entries.get_mut(&parent).expect("a parent is open").children.insert(id); }
        self.ids.insert(key.clone(), id);
        self.entries.insert(id, Entry { key, replica: from.into(), parent, pin, children: BTreeSet::new() });
        id
    }

    /// No longer one its parent's value opened: open until closed.
    fn detach(&mut self, id: u32) {
        let parent = self.entries.get_mut(&id).expect("an open id has an entry").parent.take();
        if let Some(parent) = parent { self.entries.get_mut(&parent).expect("a parent is open").children.remove(&id); }
    }

    /// Closes `id`, then everything its value opened (so a tree closes in key order), freeing their ids.
    fn remove(&mut self, id: u32, out: &mut Vec<Change<K>>) {
        if self.entries[&id].parent.is_some() { self.detach(id) }
        let entry = self.entries.remove(&id).expect("an open id has an entry");
        self.ids.remove(&entry.key);
        out.push(Change::Close(id));
        for child in self.sorted(entry.children) {
            self.entries.get_mut(&child).expect("a child is open").parent = None;
            self.remove(child, out);
        }
    }

    fn sorted(&self, ids: BTreeSet<u32>) -> Vec<u32> {
        let mut ids: Vec<u32> = ids.into_iter().collect();
        ids.sort_by(|a, b| self.entries[a].key.cmp(&self.entries[b].key));
        ids
    }
}

#[cfg(test)]
#[path = "table.test.rs"]
mod tests;
