//! The scrollback: rows that left the top of the primary screen, oldest first, by position. The newest (up to a batch,
//! one screen of rows) are kept as they are; older ones are encoded as the wire carries a row (README "Wire") into
//! blocks of up to 16 KiB (a memory page's size; a row never crosses blocks, one past that size has a block of its own),
//! and a full block is compressed (zstd at level 1): the scrollback is read rarely, and a read decompresses only the
//! block it is in. Rows are encoded a batch at a time, not as each is pushed, so a flood only moves rows. The blocks are
//! bounded by a byte budget counted as the rows take decoded (each its full-width line, as a resize's `take_all` and a
//! reader's block make them; Ghostty's limit is on its uncompressed pages): past it, the oldest block goes whole (as
//! Ghostty prunes whole pages). Counted compressed, a budget held orders of magnitude more rows than it could decode:
//! blank rows compress to almost nothing, and a resize decoding them all ran the helper out of memory.

use crate::cell::{Attr, Cell, Line};
use crate::wire::{Reader, decode_line, encode_line, varint};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use zstd::Zstd;

/// A block's encoded size at most (but a row past it alone).
const BLOCK: usize = 16 << 10;
/// Blocks a reader keeps decompressed: one being read, and the one before (a reader going back).
const CACHED: usize = 2;

/// A codec for one block, made for it and dropped after: a terminal keeps no context's memory (some 200 KB once used)
/// while its scrollback is not written or read, and making one costs well under a block's compression.
fn codec<T>(work: impl FnOnce(&mut Zstd) -> T) -> T {
    work(&mut Zstd::new())
}

/// Encoded rows: each its version (the distance from the row before; the first's from `version`), its length, its
/// bytes; compressed once the block is full (`packed`: `data` is zstd's of the `raw` encoded bytes). Full blocks are never
/// written again, so clones of the scrollback share them.
#[derive(Clone)]
struct Block {
    /// Position of the first row, and how many.
    first: u64,
    rows: u64,
    /// Version of the row before the first (the first is stored as the distance from it), and of the last.
    version: u64,
    last: u64,
    data: Arc<Vec<u8>>,
    raw: usize,
    packed: bool,
    /// What its rows take decoded (`decoded`): what it counts against the budget.
    cost: usize,
}

/// What a row takes decoded: the line, its cells (each a `Cell`), its attributes (including heap-allocated OSC 8
/// hyperlink URIs/IDs) and its clusters' text.
fn decoded(line: &Line) -> usize {
    size_of::<Line>() + line.cells.len() * size_of::<Cell>() + line.attrs.len() * size_of::<Attr>()
        + line.attrs.iter().filter_map(|attr| attr.link.as_deref())
            .map(|link| size_of::<crate::cell::Link>() + link.uri.len() + link.id.as_ref().map_or(0, String::len))
            .sum::<usize>()
        + line.clusters.iter().map(|cluster| size_of::<String>() + cluster.len()).sum::<usize>()
}

/// Lines whose memory a new row can take; a clone starts without any.
#[derive(Default)]
struct Spare(Vec<Line>);

impl Clone for Spare {
    fn clone(&self) -> Spare {
        Spare::default()
    }
}

/// The blocks a reader decompressed last, by their first position (a clone starts without them).
#[derive(Default)]
struct Cache(RefCell<VecDeque<(u64, Arc<Vec<u8>>)>>);

impl Clone for Cache {
    fn clone(&self) -> Cache {
        Cache::default()
    }
}

#[derive(Clone)]
pub(crate) struct Scrollback {
    /// Bytes the blocks may take.
    budget: usize,
    /// Rows besides the screen, or unlimited. Pruning drops whole oldest blocks, then pending rows.
    lines: Option<usize>,
    /// Positions held: [floor, end).
    floor: u64,
    end: u64,
    /// Full blocks, oldest first, and the one rows go into.
    blocks: VecDeque<Block>,
    open: Option<Block>,
    /// Bytes the blocks' rows take decoded.
    held: usize,
    /// The newest rows, not encoded yet: (version, line).
    pending: VecDeque<(u64, Line)>,
    /// Rows encoded at once.
    batch: usize,
    spare: Spare,
    /// A row's bytes before they go into a block (its length goes first).
    scratch: Vec<u8>,
    cache: Cache,
}

impl Scrollback {
    pub fn new(budget: usize, batch: usize) -> Scrollback {
        Scrollback {
            budget, lines: None, floor: 0, end: 0, blocks: VecDeque::new(), open: None, held: 0, pending: VecDeque::new(), batch, spare: Spare::default(),
            scratch: Vec::new(), cache: Cache::default(),
        }
    }

    /// Rows encoded at once (the screen's height).
    pub fn set_batch(&mut self, batch: usize) {
        self.batch = batch;
    }

    pub fn set_limits(&mut self, budget: usize, lines: Option<usize>) {
        (self.budget, self.lines) = (budget, lines);
        self.flush();
    }

    /// Positions held: [floor, end).
    pub fn range(&self) -> (u64, u64) {
        (self.floor, self.end)
    }

    /// Page ranges, oldest first, without decoding the compressed blocks. An open block and the pending tail have
    /// fixed ends in this catalog; further appends change their ranges, never the rows at existing positions.
    pub fn ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.blocks.iter().chain(&self.open).map(|b| (b.first, b.first + b.rows))
            .chain((!self.pending.is_empty()).then_some((self.end - self.pending.len() as u64, self.end)))
    }

    /// Bytes the blocks' rows take decoded (what the budget bounds).
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.held
    }

    /// Each block's rows and encoded bytes, oldest first.
    #[cfg(test)]
    fn blocks(&self) -> Vec<(u64, usize)> {
        self.blocks.iter().chain(&self.open).map(|block| (block.rows, block.raw)).collect()
    }

    /// Appends the row `line` holds, leaving in `line` one whose memory may be reused (itself when nothing is kept).
    #[inline]
    pub fn push(&mut self, version: u64, line: &mut Line) {
        self.end += 1;
        if self.budget == 0 || self.lines == Some(0) {
            self.floor = self.end;
            return;
        }
        self.pending.push_back((version, std::mem::replace(line, self.spare.0.pop().unwrap_or_default())));
        if self.pending.len() > self.batch {
            self.flush();
        }
        if self.lines.is_some() {
            self.prune();
        }
    }

    /// The rows not encoded yet go into blocks (their lines become spare; a block that a row does not fit in is
    /// compressed), then the oldest blocks go while the blocks take more than the budget.
    #[inline(never)]
    fn flush(&mut self) {
        // A block's size: small against the budget (what one prune drops), its rows decoded too, encoded at most BLOCK.
        let (size, share) = ((self.budget / 8).clamp(1, BLOCK), (self.budget / 8).max(1));
        let mut position = self.end - self.pending.len() as u64;
        while let Some((version, line)) = self.pending.pop_front() {
            self.scratch.clear();
            encode_line(&mut self.scratch, &line);
            let cost = decoded(&line);
            let mut head = Vec::with_capacity(16);
            if let Some(open) = self.open.take() {
                varint(&mut head, version.wrapping_sub(open.last));
                varint(&mut head, self.scratch.len() as u64);
                if open.raw > 0 && (open.raw + head.len() + self.scratch.len() > size || open.cost + cost > share) {
                    self.close(open);
                    head.clear();
                } else {
                    self.open = Some(open);
                }
            }
            let open = self.open.get_or_insert_with(|| Block { first: position, rows: 0, version, last: version, data: Arc::default(), raw: 0, packed: false, cost: 0 });
            if head.is_empty() {
                varint(&mut head, version.wrapping_sub(open.last));
                varint(&mut head, self.scratch.len() as u64);
            }
            let data = Arc::make_mut(&mut open.data);
            data.extend_from_slice(&head);
            data.extend_from_slice(&self.scratch);
            let added = head.len() + self.scratch.len();
            (open.rows, open.last, open.raw, open.cost, position) = (open.rows + 1, version, open.raw + added, open.cost + cost, position + 1);
            self.held += cost;
            if self.spare.0.len() <= self.batch {
                self.spare.0.push(line);
            }
        }
        self.prune();
    }

    /// Both limits govern the same store; rows are never split or renumbered when a whole oldest block goes.
    fn prune(&mut self) {
        while self.held > self.budget || self.lines.is_some_and(|limit| self.end - self.floor > limit as u64) {
            if let Some(block) = self.blocks.pop_front().or_else(|| self.open.take()) {
                self.held -= block.cost;
                self.floor = block.first + block.rows;
            } else if let Some((_, line)) = self.pending.pop_front() {
                self.floor += 1;
                if self.spare.0.len() <= self.batch { self.spare.0.push(line); }
            } else {
                break;
            }
            // Readers must not keep the bytes of a block the store no longer holds.
            self.cache.0.borrow_mut().clear();
        }
    }

    /// A full block compressed (kept as it is when that is no smaller) and put with the others, its bytes taking no
    /// more memory than their length (a compressor writes into room for the worst case).
    fn close(&mut self, mut block: Block) {
        let mut packed = Vec::new();
        codec(|codec| codec.compress(&block.data, &mut packed));
        if packed.len() < block.raw {
            (block.data, block.packed) = (Arc::new(packed), true);
        }
        Arc::make_mut(&mut block.data).shrink_to_fit();
        self.blocks.push_back(block);
    }

    /// Everything gone (ED 3, a reset): the next row's position stays where it was.
    pub fn clear(&mut self) {
        self.floor = self.end;
        (self.blocks, self.open, self.held) = (VecDeque::new(), None, 0);
        self.cache.0.borrow_mut().clear();
        for (_, line) in self.pending.drain(..) {
            if self.spare.0.len() <= self.batch {
                self.spare.0.push(line);
            }
        }
    }

    /// Every row, oldest first, taken out (a resize rewraps them); positions go on from the end.
    pub fn take_all(&mut self) -> Vec<Line> {
        let mut out: Vec<Line> = self.blocks.iter().chain(&self.open).flat_map(|block| rows(block, self.bytes(block), block.first)).map(|(.., line)| line).collect();
        out.extend(self.pending.drain(..).map(|(_, line)| line));
        self.clear();
        out
    }

    /// A block's encoded bytes (a full one decompressed, or taken from the blocks decompressed last).
    fn bytes(&self, block: &Block) -> Arc<Vec<u8>> {
        if !block.packed {
            return block.data.clone();
        }
        let mut cache = self.cache.0.borrow_mut();
        if let Some((_, bytes)) = cache.iter().find(|(first, _)| *first == block.first) {
            return bytes.clone();
        }
        let mut raw = Vec::with_capacity(block.raw);
        codec(|codec| codec.decompress(&block.data, block.raw, &mut raw)).expect("a block the scrollback compressed");
        let raw = Arc::new(raw);
        if cache.len() >= CACHED {
            cache.pop_front();
        }
        cache.push_back((block.first, raw.clone()));
        raw
    }

    /// Rows from `position` on: (position, version, line), each line compacted.
    pub fn since(&self, position: u64) -> impl Iterator<Item = (u64, u64, Line)> + '_ {
        let start = position.max(self.floor);
        let first = self.blocks.partition_point(|block| block.first + block.rows <= start);
        let pending = self.end - self.pending.len() as u64;
        let raw = self.pending.iter().enumerate().skip(start.saturating_sub(pending) as usize).map(move |(index, (version, line))| {
            let mut line = line.clone();
            line.compact();
            (pending + index as u64, *version, line)
        });
        self.blocks.range(first..).chain(&self.open).flat_map(move |block| rows(block, self.bytes(block), start)).chain(raw)
    }
}

/// A block's rows, from its encoded `bytes`, from position `start` on (rows before it skipped by their lengths, not
/// decoded).
fn rows(block: &Block, bytes: Arc<Vec<u8>>, start: u64) -> impl Iterator<Item = (u64, u64, Line)> + use<> {
    let (first, end) = (block.first, block.first + block.rows);
    let (mut at, mut position, mut version) = (0, first, block.version);
    std::iter::from_fn(move || {
        let mut r = Reader { data: &bytes, at };
        while position < end {
            version = version.wrapping_add(r.varint()?);
            let length = r.varint()? as usize;
            let line = r.take(length)?;
            (position, at) = (position + 1, r.at);
            if position > start {
                return Some((position - 1, version, decode_line(&mut Reader { data: line, at: 0 })?));
            }
        }
        None
    })
}

#[cfg(test)]
#[path = "scrollback.test.rs"]
mod tests;
