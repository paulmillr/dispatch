//! The state machine every part syncs its state with (README.md): a state is an ordered list of chunks, each named by
//! its hash, under a hash tree. The sender (`State`) streams chunks without acks and answers three commands; the
//! receiver (`Replica`) takes chunks in any order, with loss and duplicates, asks only for what it lacks, and holds a
//! state only once its root matches the sender's. A library, no part on the wire: its messages are the shared types
//! (messages/api/1.json: state_root, state_chunk, state_have_params, ...), which each part carries in its own
//! commands and notifications. Each names its state by the object id it is open under on the connection: the driver
//! routes by it, the state machine never reads it. No clock of its own (`Resend` takes the part's), and no I/O but
//! reading the file a part gives a `Disk` state (file contents stay on disk): the part decides when to send.

mod disk;
pub mod hash;
pub mod link;
mod resend;
pub mod table;

pub use disk::{Cached, Digest, Disk, Source, WriteBudget, MAX_FILE, PARK_BYTES};
pub use resend::Resend;
use hash::{Hash, Node, Step, Tree, Walk, leaf};
pub use table::{Change, Table};
pub use messages::api::{StateCancelParams, StateChunk, StateGetHashesParams, StateGone, StateHashes, StateHaveParams, StateRoot};
pub use messages::ranges::Runs;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io;

/// The datagram the protocol fits (spec: MTU 1200), and what its outer layer (ssp) takes of it: the 8-byte header the
/// nonce comes from, the AEAD tag, two 2-byte timestamps.
pub const DATAGRAM: usize = 1200;
const NONCE: usize = 8;
const TAG: usize = 16;
const STAMPS: usize = 2 * 2;
/// What a chunk's element holds besides the chunk (messages/api/1.json: envelope, state_chunk): four sizes (the
/// element's, the envelope's body, its data, the chunk's), each below a datagram; the envelope's tag and the part's and
/// the notification's ids, each below 128; the route, the object (u32) and the index, at their largest. Varints all.
const FRAME: usize = 4 * varint(DATAGRAM as u64) + 3 * varint(0x7f) + varint(u64::MAX) + varint(u32::MAX as u64) + varint(u64::MAX);
/// The largest chunk: one chunk frame fills one datagram.
pub const CHUNK: usize = DATAGRAM - NONCE - TAG - STAMPS - FRAME;

/// Bytes of the wire's varint (`messages::wire::varint`) for `value`.
const fn varint(value: u64) -> usize {
    if value < 0x80 { 1 } else { 1 + (64 - value.leading_zeros() as usize - 4).div_ceil(8) }
}

/// Where chunks end. Fixed for now; content-defined cut points replace only this (each chunk carries its length).
pub fn cut(bytes: &[u8]) -> std::slice::Chunks<'_, u8> {
    bytes.chunks(CHUNK)
}

/// What a receiver sends about a state; a part carries each in a command of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Have(StateHaveParams),
    GetHashes(StateGetHashesParams),
    Cancel(StateCancelParams),
}

/// What a sender sends about a state; a part carries each in a notification of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Notify {
    Root(StateRoot),
    Hashes(StateHashes),
    Chunk(StateChunk),
    Gone(StateGone),
}

/// The object id a state's message names it by.
pub trait Object {
    fn object(&self) -> u32;
}

impl Object for Command {
    fn object(&self) -> u32 {
        match self { Self::Have(c) => c.object, Self::GetHashes(c) => c.object, Self::Cancel(c) => c.object }
    }
}

impl Object for Notify {
    fn object(&self) -> u32 {
        match self {
            Self::Root(n) => n.object, Self::Hashes(n) => n.object, Self::Chunk(n) => n.object, Self::Gone(n) => n.object,
        }
    }
}

/// Generates `carry`, `carried`, `request`, and `requested` mappers between `state::{Notify, Command}` and a part's
/// generated notification/command enums.
#[macro_export]
macro_rules! bridge {
    (@notify $vis:vis, $notify:path) => {
        #[allow(dead_code)]
        $vis fn carry(value: $crate::Notify) -> $notify {
            use $notify as N;
            match value {
                $crate::Notify::Root(v) => N::Root(v),
                $crate::Notify::Chunk(v) => N::Chunk(v),
                $crate::Notify::Hashes(v) => N::Hashes(v),
                $crate::Notify::Gone(v) => N::Gone(v),
            }
        }
        #[allow(dead_code)]
        $vis fn carried(value: $notify) -> Result<$crate::Notify, $notify> {
            use $notify as N;
            match value {
                N::Root(v) => Ok($crate::Notify::Root(v)),
                N::Chunk(v) => Ok($crate::Notify::Chunk(v)),
                N::Hashes(v) => Ok($crate::Notify::Hashes(v)),
                N::Gone(v) => Ok($crate::Notify::Gone(v)),
                other => Err(other),
            }
        }
    };
    (@requested $vis:vis, $command:path) => {
        #[allow(dead_code)]
        $vis fn requested(value: $command) -> Result<$crate::Command, $command> {
            use $command as C;
            match value {
                C::Have(v) => Ok($crate::Command::Have(v)),
                C::GetHashes(v) => Ok($crate::Command::GetHashes(v)),
                C::Cancel(v) => Ok($crate::Command::Cancel(v)),
                other => Err(other),
            }
        }
    };
    ($vis:vis, $notify:path, $command:path, raw) => {
        $crate::bridge!(@notify $vis, $notify);
        #[allow(dead_code)]
        $vis fn request(value: $crate::Command) -> $command {
            use $command as C;
            match value {
                $crate::Command::Have(v) => C::Have(v),
                $crate::Command::GetHashes(v) => C::GetHashes(v),
                $crate::Command::Cancel(v) => C::Cancel(v),
            }
        }
        $crate::bridge!(@requested $vis, $command);
    };
    ($vis:vis, $notify:path, $command:path, $wrap:ident) => {
        $crate::bridge!(@notify $vis, $notify);
        #[allow(dead_code)]
        $vis fn request(value: $crate::Command) -> messages::api::Command {
            use $command as C;
            messages::api::Command::$wrap(match value {
                $crate::Command::Have(v) => C::Have(v),
                $crate::Command::GetHashes(v) => C::GetHashes(v),
                $crate::Command::Cancel(v) => C::Cancel(v),
            })
        }
        $crate::bridge!(@requested $vis, $command);
    };
}

/// How a receiver gets back what a lost datagram carried: the part's choice, the same for its sender and receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// The have-set is the ack and the retransmit request: the sender sends its root again until one acknowledges it
    /// (`Resend`), the receiver replies with what it lacks (`Replica::reply`). A value sent only when it changes never
    /// stays stale. A send carries the root and the chunks that changed.
    Ask,
    /// It never asks: the next send replaces a lost one (spec, stats: "stale stats never retransmitted"). Every send is
    /// a new version, whole: the root and every chunk.
    Replace,
}

/// What a sender does for a command.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Reply(Notify),
    /// Send the state's root, then these chunks, in place of any still queued (none: send nothing).
    Stream(Runs),
}

/// The positions in `runs`, in order.
pub fn positions(runs: &Runs) -> impl Iterator<Item = usize> + '_ {
    runs.iter().flat_map(|&(start, len)| start as usize..(start + len) as usize)
}

/// Sorted positions as runs.
pub fn runs(positions: impl IntoIterator<Item = usize>) -> Runs {
    let mut out = Runs::new();
    for p in positions.into_iter().map(|p| p as u64) {
        match out.last_mut() {
            Some((start, len)) if *start + *len == p => *len += 1,
            _ => out.push((p, 1)),
        }
    }
    out
}

/// The positions in [0, n) that `runs` lacks (it may name positions past n: a set about a longer state).
fn complement(runs: &Runs, n: usize) -> Runs {
    let (mut out, mut at) = (Runs::new(), 0);
    for &(start, len) in runs.iter().chain(&[(n as u64, 0)]) {
        let start = start.min(n as u64);
        if start > at { out.push((at, start - at)); }
        at = at.max(start + len);
    }
    out
}

/// Where a state's chunks are kept: in memory (`Vec<Vec<u8>>`, the default), or in a file with chunk i at offset
/// i × CHUNK (`Cached`: file contents never sit in memory). A replica puts the chunks that come into it; its hash tree
/// is the only check.
pub trait Store {
    /// How many chunks that came unplaced (before their root, during a walk) a replica keeps in memory.
    const SPARES: usize;
    /// Maximum number of chunks a replica of this store may hold or track.
    const MAX_CHUNKS: usize;
    /// Keeps a chunk that came for a position past the ones held (`index` at least the count) in the store itself,
    /// until the ones before it come; false: the store keeps none there (the replica's spares do).
    fn park(&mut self, _index: usize, _data: &[u8]) -> io::Result<bool> { Ok(false) }
    /// A chunk `park` kept, given back and kept no more; none: none parked at `index`.
    fn unpark(&mut self, _index: usize) -> io::Result<Option<Vec<u8>>> { Ok(None) }
    /// Discards all parked chunks at or past `from` without reading them back.
    fn discard_parked(&mut self, _from: usize) -> io::Result<()> { Ok(()) }
    /// The chunk at `index`, as put; none past the end.
    fn chunk(&self, index: usize) -> io::Result<Option<Cow<'_, [u8]>>>;
    /// Puts the chunk at `index`, at most the count held (that one appends); one held there is replaced.
    fn put(&mut self, index: usize, data: Vec<u8>) -> io::Result<()>;
    /// Announces the target count and drops any excess chunks.
    fn truncate(&mut self, count: usize) -> io::Result<()>;
}

impl Store for Vec<Vec<u8>> {
    const SPARES: usize = 12_000;
    const MAX_CHUNKS: usize = 12_000;
    fn chunk(&self, index: usize) -> io::Result<Option<Cow<'_, [u8]>>> { Ok(self.get(index).map(|chunk| Cow::Borrowed(&chunk[..]))) }
    fn put(&mut self, index: usize, data: Vec<u8>) -> io::Result<()> {
        if index == self.len() { self.push(data) } else { self[index] = data }
        Ok(())
    }
    fn truncate(&mut self, count: usize) -> io::Result<()> {
        Vec::truncate(self, count);
        Ok(())
    }
}

/// A state: its chunks (in `S`), their tree and its version (one more on every change).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State<S = Vec<Vec<u8>>> {
    version: u64,
    chunks: S,
    tree: Tree,
}

impl<S> State<S> {
    pub fn version(&self) -> u64 { self.version }
    pub fn len(&self) -> usize { self.tree.len() }
    pub fn root(&self) -> Hash { self.tree.root() }
    /// Where its chunks are.
    pub fn store(&self) -> &S { &self.chunks }
    pub fn announce(&self, object: u32) -> Notify { announce(self.version, &self.tree, object) }

    /// A have/need set gets the root back, with the chunks it lacks of this state's count: also when it is about another
    /// state (a receiver opening it, or behind: what it holds are candidates by position, a walk finds the wrong ones),
    /// so opening takes one round trip. The ack (this root, every chunk) gets nothing. A get_hashes about another state,
    /// or for a node this tree lacks, gets the root.
    pub fn answer(&self, command: &Command) -> Answer { answer(self.version, &self.tree, command) }

    /// `answer`, for a screen (`Resend::screen`): a have-set holding every position but not this root holds a mix of
    /// screens (a chunk lost from an earlier one); it gets the root and every chunk at once, not a walk's round trips.
    pub fn repair(&self, command: &Command) -> Answer {
        match command {
            Command::Have(have) if complement(&have.held, self.len()).is_empty() && have.root[..] != self.root() =>
                Answer::Stream(vec![(0, self.len() as u64)]),
            _ => self.answer(command),
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self { version: 0, chunks: Vec::new(), tree: Tree::new(Vec::new()) }
    }
}

impl State {
    /// A state of `bytes` at `version`: what a sender that keeps no state between reads (files on disk) or restarted
    /// builds. It takes the version from one counter of its own, so a receiver sees it grow (it ignores older ones).
    pub fn new(version: u64, bytes: &[u8]) -> Self {
        let mut state = Self::default();
        state.set(bytes);
        Self { version, ..state }
    }

    /// Cuts `bytes` into chunks; chunks that did not change keep their hashes. Returns the positions that changed (to
    /// push them, after the root, before anyone asks). The version grows when anything changed, and on the first set
    /// (version 0 is a state never set; an empty one exists).
    pub fn set(&mut self, bytes: &[u8]) -> Runs {
        let cuts: Vec<&[u8]> = cut(bytes).collect();
        let keep = self.len().min(cuts.len());
        let changed: Vec<usize> = (0..cuts.len()).filter(|&i| i >= keep || self.chunks[i] != cuts[i]).collect();
        if changed.is_empty() && cuts.len() == self.len() && self.version > 0 { return Runs::new(); }
        let (inner, tail): (Vec<(usize, Hash)>, Vec<_>) = changed.iter().map(|&i| (i, leaf(cuts[i]))).partition(|(i, _)| *i < keep);
        self.tree.set(&inner);
        self.tree.splice(keep..self.len(), &tail.iter().map(|(_, hash)| *hash).collect::<Vec<_>>());
        self.chunks.truncate(keep);
        self.chunks.extend(cuts[keep..].iter().map(|chunk| chunk.to_vec()));
        for (i, _) in inner { self.chunks[i] = cuts[i].to_vec(); }
        self.version += 1;
        runs(changed)
    }

    pub fn chunk(&self, index: usize) -> Option<&[u8]> { self.chunks.get(index).map(Vec::as_slice) }
    pub fn chunks(&self) -> impl Iterator<Item = &[u8]> { self.chunks.iter().map(Vec::as_slice) }
    /// Its bytes: the chunks in order.
    pub fn bytes(&self) -> Vec<u8> { self.chunks.concat() }

    /// The root, then the chunks at `runs` (none past the end): what a change pushes, or an answer streams.
    pub fn push(&self, object: u32, runs: &Runs) -> Vec<Notify> {
        let chunks = positions(runs).map_while(|index| Some(Notify::Chunk(StateChunk { object, index: index as u64, data: self.chunk(index)?.to_vec() })));
        std::iter::once(self.announce(object)).chain(chunks).collect()
    }

    /// `bytes` as the state's value, and what to send for it under `object`, unasked: Ask, the root and the chunks that
    /// changed (nothing when nothing did); Replace, a new version, its root and every chunk.
    pub fn send(&mut self, object: u32, bytes: &[u8], recovery: Recovery) -> Vec<Notify> {
        let before = self.version;
        let changed = self.set(bytes);
        sending(before, &mut self.version, changed, self.tree.len(), recovery).map_or(Vec::new(), |runs| self.push(object, &runs))
    }
}

/// The root of the state with `tree` at `version` (`State`, `Disk`).
fn announce(version: u64, tree: &Tree, object: u32) -> Notify {
    Notify::Root(StateRoot { object, version, count: tree.len() as u64, root: tree.root().to_vec() })
}

/// A sender's answer from the state with `tree` at `version` (`State::answer`, `Disk::answer`).
fn answer(version: u64, tree: &Tree, command: &Command) -> Answer {
    match command {
        Command::Cancel(_) => Answer::Stream(Runs::new()),
        Command::Have(have) => match complement(&have.held, tree.len()) {
            // The ack: it holds this state whole. Nothing goes back (a root would ask for another have).
            lacks if lacks.is_empty() && have.root[..] == tree.root() => Answer::Stream(lacks),
            lacks if lacks.is_empty() => Answer::Reply(announce(version, tree, have.object)),
            lacks => Answer::Stream(lacks),
        },
        Command::GetHashes(StateGetHashesParams { object, root, level, index })
            if root[..] == tree.root() && let Some(hashes) = tree.children(Node { level: (*level).into(), index: *index as usize }) =>
        {
            Answer::Reply(Notify::Hashes(StateHashes { object: *object, level: *level, index: *index, hashes: hashes.as_flattened().to_vec() }))
        }
        Command::GetHashes(get) => Answer::Reply(announce(version, tree, get.object)),
    }
}

/// What a send gives under `recovery` (`State::send`, `Disk::send`), from the version before it and the `changed`
/// positions of the `count` the value has now (the version grew if anything changed): the positions to send after the
/// root (none: nothing to send). Replace takes a new version whatever changed.
fn sending(before: u64, version: &mut u64, changed: Runs, count: usize, recovery: Recovery) -> Option<Runs> {
    match recovery {
        Recovery::Ask if *version == before => None,
        Recovery::Ask => Some(changed),
        Recovery::Replace => {
            *version = before + 1;
            Some(vec![(0, count as u64)])
        }
    }
}

/// How far a replica trusts the chunks it holds for the state it syncs to.
#[derive(Clone, Debug)]
enum Phase {
    /// No root heard yet: the chunks it holds (a cached state's) are only candidates.
    Fresh,
    /// The sender has no such state (at the replica's version). The chunks held stay candidates, if it comes back.
    Gone,
    /// Unchecked: a chunk that comes replaces the one at its index.
    Open,
    /// No holes, but the root differs: the walk (with the request it waits on) marks each differing chunk a hole with
    /// the sender's hash. Chunks held stay, so the tree the walk compares against does not move.
    Walk(Walk, Option<Node>),
    /// The tree is the sender's: a chunk fills a hole only with that hole's hash.
    Pinned,
}

/// Maximum number of disjoint parked chunk runs tracked per replica. Contiguous out-of-order
/// chunks coalesce into a single run; capping disjoint runs bounds both memory and `StateHaveParams.held`.
const MAX_PARKED_RUNS: usize = 4096;

/// Disjoint, non-adjacent half-open `[start, end)` intervals of parked chunk indices with O(1) total count.
#[derive(Clone, Debug, Default)]
pub(crate) struct Parked {
    ranges: BTreeMap<usize, usize>,
    count: usize,
}

impl Parked {
    pub(crate) fn intervals(&self) -> usize { self.ranges.len() }

    pub(crate) fn contains(&self, index: usize) -> bool {
        self.ranges.range(..=index).next_back().is_some_and(|(_, &end)| index < end)
    }

    pub(crate) fn would_add_interval(&self, index: usize) -> bool {
        if self.ranges.range(..=index).next_back().is_some_and(|(_, &end)| index <= end) {
            return false;
        }
        if index.checked_add(1).is_some_and(|next| self.ranges.contains_key(&next)) {
            return false;
        }
        true
    }

    pub(crate) fn insert(&mut self, index: usize) -> bool {
        let prev = self.ranges.range(..=index).next_back().map(|(&s, &e)| (s, e));
        if prev.is_some_and(|(_, e)| index < e) { return false; }
        let merge_left = prev.filter(|(_, e)| *e == index).map(|(s, _)| s);
        let merge_right = index.checked_add(1).and_then(|next| self.ranges.get(&next).copied().map(|end| (next, end)));
        match (merge_left, merge_right) {
            (Some(ls), Some((rs, re))) => {
                self.ranges.remove(&rs);
                *self.ranges.get_mut(&ls).expect("left range exists") = re;
            }
            (Some(ls), None) => {
                *self.ranges.get_mut(&ls).expect("left range exists") = index + 1;
            }
            (None, Some((rs, re))) => {
                self.ranges.remove(&rs);
                self.ranges.insert(index, re);
            }
            (None, None) => {
                self.ranges.insert(index, index + 1);
            }
        }
        self.count += 1;
        true
    }

    pub(crate) fn remove(&mut self, index: usize) -> bool {
        let Some((&s, &e)) = self.ranges.range(..=index).next_back().filter(|&(_, &e)| index < e) else { return false };
        self.ranges.remove(&s);
        if s < index { self.ranges.insert(s, index); }
        if index + 1 < e { self.ranges.insert(index + 1, e); }
        self.count -= 1;
        true
    }

    pub(crate) fn split_off(&mut self, from: usize) {
        if let Some((_, e)) = self.ranges.range_mut(..from).next_back() && *e > from {
            self.count -= *e - from;
            *e = from;
        }
        for (s, e) in self.ranges.split_off(&from) {
            self.count -= e - s;
        }
    }

    pub(crate) fn last(&self) -> Option<usize> {
        self.ranges.last_key_value().map(|(_, &e)| e - 1)
    }

    fn count_in(&self, range: std::ops::Range<usize>) -> usize {
        if range.start >= range.end || self.count == 0 { return 0; }
        if self.ranges.first_key_value().is_some_and(|(&s, _)| s >= range.start)
            && self.ranges.last_key_value().is_some_and(|(_, &e)| e <= range.end)
        {
            return self.count;
        }
        let mut total = 0;
        if let Some((_, &e)) = self.ranges.range(..range.start).next_back() && e > range.start {
            total += e.min(range.end) - range.start;
        }
        for (&s, &e) in self.ranges.range(range.start..range.end) {
            total += e.min(range.end) - s;
        }
        total
    }

    fn push_runs(&self, range: std::ops::Range<usize>, out: &mut Runs) {
        if range.start >= range.end || self.count == 0 { return; }
        if let Some((_, &e)) = self.ranges.range(..range.start).next_back() && e > range.start {
            let stop = e.min(range.end);
            out.push((range.start as u64, (stop - range.start) as u64));
        }
        for (&s, &e) in self.ranges.range(range.start..range.end) {
            let stop = e.min(range.end);
            out.push((s as u64, (stop - s) as u64));
        }
    }

    fn clone_in(&self, range: std::ops::Range<usize>) -> Self {
        let mut out = Self::default();
        if range.start >= range.end || self.count == 0 { return out; }
        if let Some((_, &e)) = self.ranges.range(..range.start).next_back() && e > range.start {
            let stop = e.min(range.end);
            out.ranges.insert(range.start, stop);
            out.count += stop - range.start;
        }
        for (&s, &e) in self.ranges.range(range.start..range.end) {
            let stop = e.min(range.end);
            out.ranges.insert(s, stop);
            out.count += stop - s;
        }
        out
    }
}

/// The receiving side of one state. Its chunks at each index are the candidates for the state the sender announces:
/// an unchanged state needs nothing, a changed one only the chunks that differ. Its chunks are in `S` (`Store`).
#[derive(Clone, Debug)]
pub struct Replica<S = Vec<Vec<u8>>> {
    /// Its version is the sender's for `root`; a hole's chunk is meaningless.
    state: State<S>,
    root: Hash,
    /// The sender's chunk count for `root`. The state grows to it only by chunks that came (`grow`): a count costs
    /// nothing until its chunks do.
    count: usize,
    holes: BTreeSet<usize>,
    phase: Phase,
    /// Chunks that came when they could not be placed (before their root: a reordered push; during a walk), the last
    /// per index, the lowest `S::SPARES` indices: the next root takes them as if they came right after it, a hole the
    /// walk marks takes one with its hash.
    spares: BTreeMap<usize, Vec<u8>>,
    /// The positions past the state's end whose chunks the store keeps (`Store::park`), coalesced into disjoint runs:
    /// each placed and hashed into the tree once the ones before it are in.
    parked: Parked,
    /// Why its store failed (a disk full): from then on it takes nothing and asks nothing; the part drops it.
    failed: Option<String>,
    /// Something came that `reply` answers (Some), and whether the stream is over, so a walk may start (true).
    due: Option<bool>,
}

impl Default for Replica {
    fn default() -> Self { State::default().into() }
}

impl<S> From<State<S>> for Replica<S> {
    /// Starts from a state held before (a cached file; a download's partial file, `Cached::open`): its chunks are
    /// candidates, it is the sender's only once a root says so. Its version means nothing to this sender: 0.
    fn from(state: State<S>) -> Self {
        let state = State { version: 0, ..state };
        Self { root: state.root(), count: state.len(), state, holes: BTreeSet::new(), phase: Phase::Fresh, spares: BTreeMap::new(), parked: Parked::default(), failed: None, due: None }
    }
}

impl<S: Store> Replica<S> {
    /// Takes what the sender sent; returns whether the replica became complete with it, at a version it did not hold
    /// complete before (one root can bring the chunks that came before it: complete again, with a newer state).
    pub fn apply(&mut self, notify: Notify) -> bool {
        let was = self.complete().then_some(self.state.version);
        if self.failed.is_some() { return false }
        if let Err(error) = self.take(notify) { self.failed = Some(error.to_string()) }
        let done = self.complete() && was != Some(self.state.version);
        if done { self.due = Some(self.due == Some(true)) }
        done
    }

    fn take(&mut self, notify: Notify) -> io::Result<()> {
        match notify {
            // Older or the same: a late announcement never takes the replica back (a fresh one is at 0: a state never
            // set is nothing to show).
            Notify::Root(StateRoot { version, count, root, .. }) if version > self.state.version && let Ok(root) = Hash::try_from(&root[..]) => {
                if count > S::MAX_CHUNKS as u64 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "state chunk count exceeds limit"));
                }
                let (old, count) = (self.len(), count as usize);
                self.due = Some(self.due == Some(true));
                // Parked chunks past the count go first, so the store ends the file where the rest end.
                self.parked.split_off(count);
                // A parked tail can also become interior. Check it again against the new count.
                if count > self.count && self.count > 0 && self.parked.remove(self.count - 1)
                    && let Some(data) = self.state.chunks.unpark(self.count - 1)? {
                    self.spares.insert(self.count - 1, data);
                }
                self.state.chunks.discard_parked(count)?;
                // A former short tail cannot be an interior chunk of the new file.
                let keep = if count > old && old > 0 && self.state.chunks.chunk(old - 1)?.is_some_and(|c| c.len() < CHUNK) {
                    old - 1
                } else { count.min(old) };
                if keep < old && keep < count { self.state.chunks.truncate(keep)?; }
                self.state.chunks.truncate(count)?;
                self.state.tree.splice(keep..old, &[]);
                self.holes.retain(|&i| i < keep);
                (self.state.version, self.root, self.count, self.phase) = (version, root, count, Phase::Open);
                // Spares past the count go: nothing waits past the newest root.
                for (index, data) in std::mem::take(&mut self.spares) { if index < count { self.chunk(index, data)? } }
            }
            // The root it holds again: the sender resends it (no ack came) or heads what it streams with it.
            Notify::Root(StateRoot { version, .. }) if version == self.state.version && !matches!(self.phase, Phase::Fresh | Phase::Gone) => self.due = Some(true),
            // A gone is acknowledged like a root (`reply`: the have-set holding no root), when it comes and when the sender
            // resends it. A newer one while gone is a sender without the object answering that have-set: not again.
            Notify::Gone(StateGone { version, .. }) if version > self.state.version => {
                if !self.gone() { self.due = Some(false) }
                (self.state.version, self.phase) = (version, Phase::Gone);
            }
            Notify::Gone(StateGone { version, .. }) if version == self.state.version && self.gone() => self.due = Some(false),
            Notify::Hashes(StateHashes { level, index, hashes, .. }) => {
                let (node, (hashes, rest)) = (Node { level: level.into(), index: index as usize }, hashes.as_chunks());
                if let Phase::Walk(walk, asked) = &mut self.phase && *asked == Some(node) && rest.is_empty() && walk.accept(hashes) {
                    (*asked, self.due) = (None, Some(true));
                    self.walk()?;
                }
            }
            Notify::Chunk(StateChunk { index, data, .. }) => {
                let index = usize::try_from(index).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "state chunk index out of range"))?;
                self.chunk(index, data)?;
            }
            // Older roots and gones.
            Notify::Root(_) | Notify::Gone(_) => {}
        }
        self.grow()?;
        // On overflow the highest index goes, so an earlier missing chunk can always enter; only after `grow` took
        // the next ones in order (the one at the end may have come last).
        for _ in S::SPARES..self.spares.len() { self.spares.pop_last(); }
        if matches!(self.phase, Phase::Open) && self.whole() && self.state.root() == self.root { self.phase = Phase::Pinned; }
        Ok(())
    }

    /// Places a chunk: open, at its index; else only into a hole with its hash. One past the end (and below the sender's
    /// count, once a root said it) is parked in the store when it keeps one there; else one it cannot place that is not
    /// the chunk held there is a spare.
    fn chunk(&mut self, index: usize, data: Vec<u8>) -> io::Result<()> {
        if data.len() > CHUNK || index >= S::MAX_CHUNKS {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "state chunk out of bounds"));
        }
        // A delayed tail of another version must not leave a gap in a fixed-offset file.
        if data.is_empty() { return Ok(()) }
        if data.len() < CHUNK && index + 1 < self.count {
            // A shorter version can arrive before its root. Only keep alternatives for held chunks.
            if index < self.len() { self.spares.insert(index, data); }
            return Ok(());
        }
        let hash = leaf(&data);
        let open = matches!(self.phase, Phase::Open) && index < self.len();
        let hole = self.holes.contains(&index);
        if open || (hole && self.state.tree.node(Node { level: 0, index }) == Some(hash)) {
            self.state.chunks.put(index, data)?;
            if open { self.state.tree.set(&[(index, hash)]); }
            self.holes.remove(&index);
        } else if index >= self.len() && (index < self.count || matches!(self.phase, Phase::Fresh | Phase::Gone))
            && (self.parked.intervals() < MAX_PARKED_RUNS || !self.parked.would_add_interval(index))
            && self.state.chunks.park(index, &data)?
        {
            self.spares.remove(&index);
            self.parked.insert(index);
        } else if !self.parked.contains(index) && (hole || self.state.chunks.chunk(index)?.as_deref() != Some(&data[..])) {
            self.spares.insert(index, data);
        }
        Ok(())
    }

    /// Takes the chunks that came for the positions past the state's end, in order while they last (unchecked, as an
    /// open replica places any chunk).
    fn grow(&mut self) -> io::Result<()> {
        for index in self.len()..self.count {
            let parked = if self.parked.remove(index) { self.state.chunks.unpark(index)? } else { None };
            let Some(data) = self.spares.remove(&index).or(parked) else { break };
            if data.len() < CHUNK && index + 1 != self.count { break }
            let hash = leaf(&data);
            self.state.chunks.put(index, data)?;
            self.state.tree.splice(index..index, &[hash]);
        }
        Ok(())
    }

    /// Every position up to the sender's count is held, and none is a hole.
    fn whole(&self) -> bool { self.len() == self.count && self.holes.is_empty() }

    /// What to send for what came since the last call (best once per batch of arrivals), Ask only: due after a root
    /// (new: the have-set, its chunks may be on the way; the one it holds, the sender's resend or the head of what it
    /// streams: the walk's get_hashes, else the have-set), a hash reply the walk took, completing (the have-set is
    /// then the ack), and a gone (the have-set holding no root is its ack). Nothing else: a chunk lost is the sender's to resend (`Resend`), no timers here, and a complete,
    /// unchanged replica sends nothing.
    pub fn reply(&mut self, object: u32) -> Option<Command> {
        let walk = self.due.take()?;
        if self.failed.is_some() { return None }
        let asked = if walk { self.ask(object) } else { None };
        Some(asked.unwrap_or_else(|| self.have(object)))
    }

    /// The get_hashes to send, until answered: once no holes are left and the root still differs, a walk finds the
    /// chunks that differ. `reply` asks it when the stream is over (chunks still coming may fix the root).
    pub fn ask(&mut self, object: u32) -> Option<Command> {
        if self.failed.is_some() { return None }
        if matches!(self.phase, Phase::Open) && self.whole() {
            self.phase = Phase::Walk(Walk::new(self.len(), self.root), None);
            if let Err(error) = self.walk() {
                self.failed = Some(error.to_string());
                return None;
            }
        }
        let Phase::Walk(_, Some(node)) = self.phase else { return None };
        Some(Command::GetHashes(StateGetHashesParams { object, root: self.root.to_vec(), level: node.level as u8, index: node.index as u64 }))
    }

    /// Walks on until it waits on a request or is done: each leaf that differs becomes a hole with the sender's hash,
    /// filled at once by a spare with that hash.
    fn walk(&mut self) -> io::Result<()> {
        let Phase::Walk(walk, asked) = &mut self.phase else { return Ok(()) };
        // Each step marks one leaf: at most every leaf, then a request or the end.
        for _ in 0..=self.state.len() {
            match walk.next(&self.state.tree) {
                Some(Step::Children { node, .. }) => {
                    *asked = Some(node);
                    return Ok(());
                }
                Some(Step::Leaf { index, hash }) => {
                    self.state.tree.set(&[(index, hash)]);
                    match self.spares.remove(&index) {
                        Some(data) if (data.len() == CHUNK || index + 1 == self.count) && leaf(&data) == hash => self.state.chunks.put(index, data)?,
                        spare => {
                            if let Some(data) = spare { self.spares.insert(index, data); }
                            self.holes.insert(index);
                        }
                    }
                }
                None => {
                    self.phase = Phase::Pinned;
                    return Ok(());
                }
            }
        }
        unreachable!("a hash walk yields each leaf at most once");
    }
}

impl<S> Replica<S> {
    /// The have/need set for the state it syncs to: the root of what it holds (once complete, the sender's: then it is
    /// the ack), the sender's count, the chunks it holds up to its end, and the ones that came past it (never the one at
    /// its end: `grow` took that). One that holds no root of the sender's (fresh: opening, its chunks candidates; gone)
    /// names none: a request, never an ack, answered with the root and what it lacks.
    pub fn have(&self, object: u32) -> Command {
        let mut held = complement(&runs(self.holes.iter().copied()), self.len());
        let range = self.len()..self.count;
        if self.spares.range(range.clone()).next().is_none() {
            self.parked.push_runs(range, &mut held);
        } else {
            let mut merged = self.parked.clone_in(range.clone());
            for (&index, _) in self.spares.range(range) { merged.insert(index); }
            merged.push_runs(0..usize::MAX, &mut held);
        }
        let root = if matches!(self.phase, Phase::Fresh | Phase::Gone) { Vec::new() } else { self.state.root().to_vec() };
        Command::Have(StateHaveParams { object, root, count: self.count as u64, held })
    }

    /// Chunks held, of the sender's count (unchecked ones count until a walk finds them wrong).
    pub fn progress(&self) -> (usize, usize) {
        let range = self.len()..self.count;
        let parked = self.parked.count_in(range.clone());
        let spares = self.spares.range(range).filter(|&(&index, _)| !self.parked.contains(index)).count();
        (self.len() - self.holes.len() + parked + spares, self.count)
    }

    pub fn complete(&self) -> bool {
        let done = self.failed.is_none() && matches!(self.phase, Phase::Pinned) && self.holes.is_empty();
        assert!(!done || self.state.root() == self.root, "a pinned replica without holes has the sender's root");
        done
    }

    /// Whether the sender said it has no such state (until a newer root).
    pub fn gone(&self) -> bool { matches!(self.phase, Phase::Gone) }

    /// Why its store failed, once it did: it takes nothing more; the part drops it.
    pub fn failed(&self) -> Option<&str> { self.failed.as_deref() }

    /// The state, once complete: exactly the sender's.
    pub fn state(&self) -> Option<&State<S>> { self.complete().then_some(&self.state) }

    fn len(&self) -> usize { self.state.len() }
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;

#[cfg(test)]
#[path = "hash.test.rs"]
mod hash_tests;
