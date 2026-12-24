//! Native harness records merged directly in the generated Chat shapes.
use messages::api::{ChatKind, ChatPatch};
use messages::sha256::Hash;
use std::{collections::{BTreeMap, BTreeSet}, rc::Rc};

/// A native conversation after the shared owner verified its process and terminal scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub chat: u32,
    pub terminal: u16,
    pub process: messages::api::SshProcess,
    pub session: Option<String>,
    pub transcript: Option<std::path::PathBuf>,
    pub directory: std::path::PathBuf,
}

/// Typed completions from a native harness; subscriptions and state transport stay in the Chat part.
pub enum Event {
    Bound { binding: Binding, value: messages::api::ChatValue },
    Reply { call: u64, outcome: messages::api::Outcome },
    Value { chat: u32, value: messages::api::ChatValue },
    /// Native thread closure ends hook activity without ending the terminal process.
    ActivityEnded { chat: u32 },
    Records { chat: u32, items: Vec<chat::Item>, historical: bool, earlier: bool, reset: bool },
    /// That chat's own native connection failed: the chat ends, the helper and every other chat stay.
    Failed { chat: u32, reason: String },
}

/// A pure native page keeps source offsets for the shared reader's cursor and
/// turn context for a later append; no harness owns a second paging protocol.
#[derive(Default,Clone)]
pub(crate) struct Parsed {
    pub items:Vec<(u64,chat::Item)>,
    pub value:messages::api::ChatValue,
    pub context:Option<String>,
    pub configuration:Option<String>,
    pub visible:usize,
    /// Where the page's last goal event is: the same goal set again is another event.
    pub goal:Option<u64>,
    /// Claude: the subagents its transcript says run (upstream 82d7d1c), read with the latest page.
    pub agents:Vec<crate::parts::chat::claude::Launched>,
    /// agy: when each of `value.shells` started as agy's own panel shows it ('04:29:44', its local time), by task id:
    /// what tells two runs of one command apart on screen.
    pub clocks:Vec<(String,String)>,
}
fn identity(item: &chat::Item, bytes: &mut Vec<u8>) {
    let record = item.record.encoded();
    for part in std::iter::once(record.as_slice()).chain(std::iter::once(item.output.as_bytes()))
        .chain(item.diffs.iter().map(|text| text.as_bytes())) {
        bytes.extend_from_slice(&(part.len() as u64).to_le_bytes());
        bytes.extend_from_slice(part);
    }
    bytes.extend_from_slice(&(item.children.len() as u64).to_le_bytes());
    for child in &item.children { identity(child, bytes); }
}

/// What a record says in whole (its detached large parts and subagent records included): two records with one
/// identity are the same delivery.
fn whole(item: &chat::Item) -> Hash {
    let mut bytes = Vec::new();
    identity(item, &mut bytes);
    messages::sha256::hash(&bytes)
}

/// An item's content as the chat's sender compares a frozen item (its record, output and diffs), computed once when the
/// item is made or changed.
pub fn digest(item: &chat::Item) -> Hash {
    #[cfg(test)]
    DIGESTS.with(|count| count.set(count.get() + 1));
    let mut bytes = item.record.encoded();
    for text in std::iter::once(&item.output).chain(&item.diffs) { messages::wire::text(&mut bytes, text); }
    messages::sha256::hash(&bytes)
}

#[cfg(test)]
thread_local! {
    /// How many items `digest` hashed on this thread.
    pub static DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Shared with what the chat hands out (`shared`); changed by copying when it is shared.
    pub value: Rc<chat::Item>,
    /// A merged presentation keeps its first id; later source ids still address that item.
    sources: BTreeSet<String>,
    /// Its first position in the chat's order.
    offset: u64,
    digest: Hash,
}

impl Item {
    /// Its digest is made where it is merged or added (`insert`).
    fn new(value: Rc<chat::Item>) -> Self {
        Self { sources: [value.record.id.clone()].into(), offset: u64::MAX, digest: Hash::default(), value }
    }

    fn textual(&self) -> bool { matches!(self.value.record.kind.0, 2..=4) }

    fn matches(&self, other: &Self) -> bool {
        let (a, b) = (&self.value.record, &other.value.record);
        !self.sources.is_disjoint(&other.sources) ||
            !a.id.starts_with("pi-") && !b.id.starts_with("pi-") && self.textual() &&
            a.kind == b.kind && a.text == b.text
    }

    fn merge(&self, previous: &Self, historical: bool) -> Self {
        let mut value = self.merged(previous, historical);
        value.digest = digest(&value.value);
        value
    }

    fn merged(&self, previous: &Self, historical: bool) -> Self {
        let (a, b) = (&self.value.record, &previous.value.record);
        if b.completed && !a.completed && a.kind == b.kind {
            if historical {
                let mut value = previous.merged(self, false);
                Rc::make_mut(&mut value.value).record.id = b.id.clone();
                return value;
            }
            let mut value = previous.clone();
            value.sources.extend(self.sources.iter().cloned());
            value.fill(self);
            return value;
        }
        let mut value = self.clone();
        value.sources.extend(previous.sources.iter().cloned());
        value.fill(previous);
        let record = &mut Rc::make_mut(&mut value.value).record;
        record.id = b.id.clone();
        record.completed |= b.completed;
        let patch = &mut record.patch;
        let preview = patch.is_some_and(|p| matches!(p.0, 0 | 1));
        if let Some(old) = b.patch {
            if b.completed && preview || old.0 == 1 && *patch == Some(ChatPatch(0)) {
                *patch = Some(old);
            }
        } else if b.completed && preview {
            *patch = Some(ChatPatch(if b.exit_code.unwrap_or(0) == 0 { 2 } else { 3 }));
        }
        if b.patch.is_some() { record.title = "apply_patch".into(); }
        value
    }

    fn fill(&mut self, other: &Self) {
        let b = &other.value;
        let a = Rc::make_mut(&mut self.value);
        if a.record.text.is_empty() { a.record.text.clone_from(&b.record.text); }
        if a.record.title.is_empty() { a.record.title.clone_from(&b.record.title); }
        if a.output.is_empty() { a.output.clone_from(&b.output); }
        a.record.exit_code = a.record.exit_code.or(b.record.exit_code);
        a.record.patch = a.record.patch.or(b.record.patch);
        if a.record.content.is_empty() { a.record.content.clone_from(&b.record.content); }
        if a.record.documents.is_empty() {
            a.record.documents.clone_from(&b.record.documents);
            a.diffs.clone_from(&b.diffs);
        }
        if a.record.tool.is_none() {
            a.record.tool.clone_from(&b.record.tool);
            a.children.clone_from(&b.children);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub id: String,
    pub ended: bool,
    pub items: Vec<Item>,
}

#[derive(Default, Clone)]
pub struct Chat {
    turns: Vec<Turn>,
    events: Vec<(u64, Rc<chat::Item>, Hash)>,
    ending_events: BTreeMap<String, usize>,
    /// The identities of the historical records taken (pages repeat them); a live record's newest identity by its id
    /// (a stream repeats its last delta, never an earlier one), so a stream keeps one per record, not one per delta.
    seen: BTreeSet<Hash>,
    latest: BTreeMap<String, Hash>,
    positions: Option<(u64, u64)>,
    /// Changes with every delivery and reset: what a copy made from it was made of.
    generation: u64,
}

impl Chat {
    pub fn turns(&self) -> &[Turn] { &self.turns }

    pub fn generation(&self) -> u64 { self.generation }

    pub fn ordered(&self) -> Vec<(&str, &Item)> {
        let mut rows: Vec<_> = self.turns.iter().flat_map(|turn| turn.items.iter().map(move |item| (turn.id.as_str(), item))).collect();
        rows.sort_by_key(|(_, item)| item.offset);
        rows
    }

    /// Its records in order with each one's content digest (`digest`), shared: nothing is copied.
    pub fn shared(&self) -> Vec<(Rc<chat::Item>, Hash)> {
        let mut records = self.ordered().into_iter().map(|(_, item)| (item.offset, &item.value, item.digest)).collect::<Vec<_>>();
        records.extend(self.events.iter().map(|(offset, item, digest)| (*offset, item, *digest)));
        records.sort_by_key(|(offset, _, _)| *offset);
        records.into_iter().map(|(_, item, digest)| (item.clone(), digest)).collect()
    }

    /// The first of `shared`.
    pub fn first(&self) -> Option<&Rc<chat::Item>> {
        self.turns.iter().flat_map(|turn| &turn.items).map(|item| (item.offset, &item.value))
            .chain(self.events.iter().map(|(offset, item, _)| (*offset, item))).min_by_key(|(offset, _)| *offset).map(|(_, item)| item)
    }

    pub fn records(&self) -> Vec<chat::Item> { self.shared().into_iter().map(|(item, _)| Rc::unwrap_or_clone(item)).collect() }

    pub fn reset(&mut self) { *self = Self { generation: self.generation + 1, ..Self::default() }; }

    /// Pages precede existing records; live and historical rows keep their first position.
    pub fn receive(&mut self, records: &[chat::Item], historical: bool, earlier: bool) {
        self.take(records.iter().map(|record| Rc::new(record.clone())), records.len(), historical, earlier)
    }

    /// As `receive`, records another chat holds: shared, not copied.
    pub fn receive_shared(&mut self, records: &[Rc<chat::Item>], historical: bool, earlier: bool) {
        self.take(records.iter().cloned(), records.len(), historical, earlier)
    }

    fn take(&mut self, records: impl Iterator<Item = Rc<chat::Item>>, count: usize, historical: bool, earlier: bool) {
        self.generation += 1;
        let count = count as u64;
        let (low, high) = self.positions.unwrap_or((1 << 62, 1 << 62));
        let start = if earlier { low - count } else { high + 1 };
        self.positions = Some((start.min(low), (start + count).max(high)));
        let mut batches: BTreeMap<usize, Vec<(Item, u64)>> = BTreeMap::new();
        for (index, value) in records.enumerate() {
            // Deduplication uses the generated whole record, including the detached large parts.
            let identity = whole(&value);
            if self.seen.contains(&identity) || self.latest.get(&value.record.id) == Some(&identity) { continue }
            if historical { self.seen.insert(identity); } else { self.latest.insert(value.record.id.clone(), identity); }
            let turn = value.record.turn.as_deref().unwrap_or("history");
            let at = self.turn(turn);
            let offset = start + index as u64;
            match value.record.kind {
                ChatKind(0|7) => { let digest = digest(&value); self.events.push((offset, value, digest)) }
                ChatKind(1) => {
                    self.turns[at].ended = true;
                    // A Claude end can gain its durable time when the transcript grows. Replace that event in place,
                    // even if an earlier page later repeats the provisional copy.
                    if value.record.activity_ms.is_some() {
                        if let Some(&known) = self.ending_events.get(&value.record.id) {
                            let event = &mut self.events[known];
                            if value.record.time_ms > event.1.record.time_ms { event.2 = digest(&value); event.1 = value; }
                            continue;
                        }
                        self.ending_events.insert(value.record.id.clone(), self.events.len());
                    }
                    let digest = digest(&value);
                    self.events.push((offset, value, digest));
                },
                ChatKind(2..=6) => {
                    let item = Item::new(value);
                    if historical { batches.entry(at).or_default().push((item, offset)); }
                    else { self.insert(at, item, offset, false); }
                }
                _ => {},
            }
        }
        for (at, rows) in batches {
            for (item, offset) in rows { self.insert(at, item, offset, true); }
        }
    }

    fn turn(&mut self, id: &str) -> usize {
        if let Some(at) = self.turns.iter().position(|turn| turn.id == id) { return at }
        self.turns.push(Turn { id: id.into(), ended: false, items: Vec::new() });
        self.turns.len() - 1
    }

    fn insert(&mut self, at: usize, item: Item, offset: u64, historical: bool) {
        let items = &mut self.turns[at].items;
        let candidates = items.iter().enumerate().filter(|(_, shown)| item.matches(shown));
        let existing = if historical {
            candidates.min_by_key(|(index, shown)| (shown.offset, *index)).map(|(index, _)| index)
        } else { candidates.map(|(index, _)| index).next() };
        match existing {
            Some(index) => {
                let mut updated = item.merge(&items[index], historical);
                updated.offset = items[index].offset.min(offset);
                items[index] = updated;
            }
            None => items.push(Item { offset, digest: digest(&item.value), ..item }),
        }
        items.sort_by_key(|item| item.offset);
    }
}

#[cfg(test)]
#[path = "chat.merge.test.rs"]
mod tests;
