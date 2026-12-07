//! Native harness records merged directly in the generated Chat shapes.
use messages::api::{ChatKind, ChatPatch};
use std::collections::{BTreeMap, BTreeSet};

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

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub value: chat::Item,
    /// A merged presentation keeps its first id; later source ids still address that item.
    sources: BTreeSet<String>,
}

impl Item {
    fn new(value: chat::Item) -> Self {
        Self { sources: [value.record.id.clone()].into(), value }
    }

    fn textual(&self) -> bool { matches!(self.value.record.kind.0, 2..=4) }

    fn matches(&self, other: &Self) -> bool {
        let (a, b) = (&self.value.record, &other.value.record);
        !self.sources.is_disjoint(&other.sources) ||
            !a.id.starts_with("pi-") && !b.id.starts_with("pi-") && self.textual() &&
            a.kind == b.kind && a.text == b.text
    }

    fn merge(&self, previous: &Self, historical: bool) -> Self {
        let (a, b) = (&self.value.record, &previous.value.record);
        if b.completed && !a.completed && a.kind == b.kind {
            if historical {
                let mut value = previous.merge(self, false);
                value.value.record.id = b.id.clone();
                return value;
            }
            let mut value = previous.clone();
            value.sources.extend(self.sources.iter().cloned());
            value.fill(self);
            return value;
        }
        let mut value = self.clone();
        value.value.record.id = b.id.clone();
        value.sources.extend(previous.sources.iter().cloned());
        value.fill(previous);
        value.value.record.completed |= b.completed;
        let patch = &mut value.value.record.patch;
        let preview = patch.is_some_and(|p| matches!(p.0, 0 | 1));
        if let Some(old) = b.patch {
            if b.completed && preview || old.0 == 1 && *patch == Some(ChatPatch(0)) {
                *patch = Some(old);
            }
        } else if b.completed && preview {
            *patch = Some(ChatPatch(if b.exit_code.unwrap_or(0) == 0 { 2 } else { 3 }));
        }
        if b.patch.is_some() { value.value.record.title = "apply_patch".into(); }
        value
    }

    fn fill(&mut self, other: &Self) {
        let (a, b) = (&mut self.value, &other.value);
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

#[derive(Default)]
pub struct Chat {
    turns: Vec<Turn>,
    events: Vec<(u64, chat::Item)>,
    ending_events: BTreeMap<String, usize>,
    seen: BTreeSet<Vec<u8>>,
    offsets: BTreeMap<(String, String), u64>,
    positions: Option<(u64, u64)>,
}

impl Chat {
    pub fn turns(&self) -> &[Turn] { &self.turns }

    pub fn ordered(&self) -> Vec<(&str, &Item)> {
        let mut rows: Vec<_> = self.turns.iter().flat_map(|turn| turn.items.iter()
            .map(move |item| (self.offset(&turn.id, item), turn.id.as_str(), item))).collect();
        rows.sort_by_key(|row| row.0);
        rows.into_iter().map(|(_, turn, item)| (turn, item)).collect()
    }

    pub fn records(&self) -> Vec<chat::Item> {
        let mut records=self.ordered().into_iter().map(|(turn,item)|(self.offset(turn,item),item.value.clone())).collect::<Vec<_>>();
        records.extend(self.events.iter().cloned());
        records.sort_by_key(|(offset,_)|*offset);
        records.into_iter().map(|(_,item)|item).collect()
    }

    pub fn reset(&mut self) { *self = Self::default(); }

    /// Pages precede existing records; live and historical rows keep their first position.
    pub fn receive(&mut self, records: &[chat::Item], historical: bool, earlier: bool) {
        let count = records.len() as u64;
        let (low, high) = self.positions.unwrap_or((1 << 62, 1 << 62));
        let start = if earlier { low - count } else { high + 1 };
        self.positions = Some((start.min(low), (start + count).max(high)));
        let mut batches: BTreeMap<usize, Vec<(Item, u64)>> = BTreeMap::new();
        for (index, value) in records.iter().enumerate() {
            // Deduplication uses the generated whole record, including the detached large parts.
            let mut bytes = Vec::new();
            identity(value, &mut bytes);
            if !self.seen.insert(bytes) { continue }
            let turn = value.record.turn.as_deref().unwrap_or("history");
            let at = self.turn(turn);
            match value.record.kind {
                ChatKind(0|7) => self.events.push((start+index as u64,value.clone())),
                ChatKind(1) => {
                    self.turns[at].ended = true;
                    // A Claude end can gain its durable time when the transcript grows. Replace that event in place,
                    // even if an earlier page later repeats the provisional copy.
                    if value.record.activity_ms.is_some() {
                        if let Some(&known) = self.ending_events.get(&value.record.id) {
                            let event = &mut self.events[known].1;
                            if value.record.time_ms > event.record.time_ms { *event = value.clone(); }
                            continue;
                        }
                        self.ending_events.insert(value.record.id.clone(), self.events.len());
                    }
                    self.events.push((start+index as u64,value.clone()));
                },
                ChatKind(2..=6) => {
                    let item = Item::new(value.clone());
                    let offset = start + index as u64;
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

    fn offset(&self, turn: &str, item: &Item) -> u64 {
        self.offsets.get(&(turn.to_string(), item.value.record.id.clone())).copied().unwrap_or(u64::MAX)
    }

    fn insert(&mut self, at: usize, item: Item, offset: u64, historical: bool) {
        let turn = self.turns[at].id.clone();
        let candidates = self.turns[at].items.iter().enumerate().filter(|(_, shown)| item.matches(shown));
        let existing = if historical {
            candidates.min_by_key(|(index, shown)| (self.offset(&turn, shown), *index)).map(|(index, _)| index)
        } else { candidates.map(|(index, _)| index).next() };
        let id = match existing {
            Some(index) => {
                let updated = item.merge(&self.turns[at].items[index], historical);
                let id = updated.value.record.id.clone();
                self.turns[at].items[index] = updated;
                id
            }
            None => {
                let id = item.value.record.id.clone();
                self.turns[at].items.push(item);
                id
            }
        };
        self.offsets.entry((turn.clone(), id)).and_modify(|old| *old = (*old).min(offset)).or_insert(offset);
        let mut items = std::mem::take(&mut self.turns[at].items);
        items.sort_by_key(|item| self.offset(&turn, item));
        self.turns[at].items = items;
    }
}
