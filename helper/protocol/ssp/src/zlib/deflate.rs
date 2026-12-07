//! deflate encoder (RFC 1951): LZ77 over hash chains with lazy matching (zlib's default-level search effort), then each
//! block in whichever of stored, fixed Huffman and dynamic Huffman is shortest. Dynamic code lengths are optimal within
//! 15 bits (7 for the code length code): Moffat and Katajainen's in-place algorithm, package-merge when it would exceed
//! the limit.

use super::{ORDER, codes, fixed};
use std::sync::OnceLock;

const WINDOW: usize = 32768;
const MIN: usize = 3;
const MAX: usize = 258;
/// Search effort, as zlib's default level: candidates tried per position; a quarter of them once the match to beat
/// is `GOOD` long; the match length that ends a search; the length above which the next position is not tried.
const CHAIN: usize = 128;
const GOOD: usize = 8;
const NICE: usize = 128;
const LAZY: usize = 16;
/// Symbols per block, so codes can follow changes in the data.
const BLOCK: usize = 16384;

/// A literal byte (`len` 0) or a match of `len` bytes `dist` back.
#[derive(Clone, Copy)]
struct Symbol {
    len: u16,
    dist: u16,
}

pub(super) fn raw(data: &[u8], out: &mut Vec<u8>) {
    let symbols = matches(data);
    let mut bits = Bits { out, buf: 0, count: 0 };
    let mut at = 0;
    let blocks = symbols.chunks(BLOCK);
    let count = blocks.len().max(1);
    for (i, block) in blocks.chain(symbols.is_empty().then_some(&[][..])).enumerate() {
        let size = block.iter().map(|s| if s.len == 0 { 1 } else { usize::from(s.len) }).sum::<usize>();
        emit(&mut bits, block, &data[at..at + size], i + 1 == count);
        at += size;
    }
    bits.align();
}

/// Hash chains over the input: the newest position (plus one) per hash of its next three bytes, and per position the
/// distance back to the previous one with the same hash (0: none in the window). Distances fit 16 bits, which keeps
/// the chain walk in cache.
struct Chains<'a> {
    data: &'a [u8],
    bits: u32,
    head: Vec<u32>,
    prev: Vec<u16>,
}

impl Chains<'_> {
    fn hash(&self, i: usize) -> usize {
        let d = self.data;
        (u32::from_le_bytes([d[i], d[i + 1], d[i + 2], 0]).wrapping_mul(0x9e37_79b1) >> (32 - self.bits)) as usize
    }

    fn insert(&mut self, i: usize) {
        if i + MIN <= self.data.len() {
            let h = self.hash(i);
            let mask = self.prev.len() - 1;
            let back = (i + 1).wrapping_sub(self.head[h] as usize);
            self.prev[i & mask] = if self.head[h] == 0 || back > WINDOW { 0 } else { back as u16 };
            self.head[h] = i as u32 + 1;
        }
    }

    /// Longest earlier match for position `i` (not yet inserted) longer than `beat`, trying at most `chain`
    /// candidates: (length, distance), length 0 if none.
    fn find(&self, i: usize, beat: usize, chain: usize) -> (usize, usize) {
        let (data, mask) = (self.data, self.prev.len() - 1);
        if i + MIN > data.len() {
            return (0, 0);
        }
        let here = &data[i..(i + MAX).min(data.len())];
        let (mut best, mut back) = (beat.max(MIN - 1), 0);
        if best >= here.len() {
            return (0, 0);
        }
        let mut p = (self.head[self.hash(i)] as usize).wrapping_sub(1);
        for _ in 0..chain {
            if p >= i || i - p > WINDOW {
                break;
            }
            let there = &data[p..p + here.len()];
            // Only a candidate that matches the bytes up to the current best length can beat it: check the start and
            // the four bytes ending there (one load each).
            let tail = |s: &[u8]| u32::from_le_bytes(s[best - 3..best + 1].try_into().unwrap());
            let close = if best >= 3 { tail(there) == tail(here) } else { there[best] == here[best] };
            if close && there[..2] == here[..2] {
                let len = common(there, here);
                if len > best {
                    (best, back) = (len, i - p);
                    if len >= NICE || len == here.len() {
                        break;
                    }
                }
            }
            match self.prev[p & mask] {
                0 => break,
                back => p -= usize::from(back),
            }
        }
        if back == 0 { (0, 0) } else { (best, back) }
    }
}

/// LZ77: the input as literals and matches, each match deferred while the next position has a longer one.
fn matches(data: &[u8]) -> Vec<Symbol> {
    let n = data.len();
    let bits = (n.max(2).ilog2() + 1).clamp(8, 15);
    let mut chains = Chains { data, bits, head: vec![0; 1 << bits], prev: vec![0; n.next_power_of_two().clamp(1, WINDOW)] };
    let literal = |i: usize| Symbol { len: 0, dist: u16::from(data[i]) };
    let mut symbols = Vec::with_capacity(n / 2);
    let mut i = 0;
    while i < n {
        let (mut len, mut back) = chains.find(i, 0, CHAIN);
        chains.insert(i);
        while (MIN..LAZY).contains(&len) && i + 1 < n {
            let next = chains.find(i + 1, len, if len >= GOOD { CHAIN / 4 } else { CHAIN });
            if next.0 <= len {
                break;
            }
            symbols.push(literal(i));
            i += 1;
            chains.insert(i);
            (len, back) = next;
        }
        if len >= MIN {
            symbols.push(Symbol { len: len as u16, dist: back as u16 });
            (i + 1..i + len).for_each(|j| chains.insert(j));
            i += len;
        } else {
            symbols.push(literal(i));
            i += 1;
        }
    }
    symbols
}

/// Length of the common prefix of two slices of equal length.
fn common(a: &[u8], b: &[u8]) -> usize {
    let (wa, ra) = a.as_chunks::<8>();
    let (wb, rb) = b.as_chunks::<8>();
    for (k, (x, y)) in wa.iter().zip(wb).enumerate() {
        let d = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if d != 0 {
            return 8 * k + d.trailing_zeros() as usize / 8;
        }
    }
    8 * wa.len() + ra.iter().zip(rb).take_while(|(x, y)| x == y).count()
}

/// The literal/length part of an LZ77 symbol as (symbol, extra bit count, extra value), and the distance part of a
/// match: the inverse of `length` and `distance` (a value's highest bit picks the group, the next one or two bits the
/// code within it).
fn split(s: Symbol) -> ((usize, u32, u32), (usize, u32, u32)) {
    if s.len == 0 {
        return ((usize::from(s.dist), 0, 0), (usize::MAX, 0, 0));
    }
    let (len, back) = (u32::from(s.len) - 3, u32::from(s.dist) - 1);
    let lit = match len {
        255 => (285, 0, 0),
        0..8 => (257 + len as usize, 0, 0),
        _ => {
            let h = len.ilog2();
            (257 + 4 * (h as usize - 1) + (len >> (h - 2) & 3) as usize, h - 2, len & ((1 << (h - 2)) - 1))
        }
    };
    let dist = match back {
        0..4 => (back as usize, 0, 0),
        _ => {
            let h = back.ilog2();
            (2 * h as usize + (back >> (h - 1) & 1) as usize, h - 1, back & ((1 << (h - 1)) - 1))
        }
    };
    (lit, dist)
}

fn emit(bits: &mut Bits, block: &[Symbol], data: &[u8], last: bool) {
    let (mut lit_freq, mut dist_freq, mut extra) = ([0u32; 286], [0u32; 30], 0usize);
    lit_freq[256] = 1;
    for &s in block {
        let (l, d) = split(s);
        lit_freq[l.0] += 1;
        if d.0 != usize::MAX {
            dist_freq[d.0] += 1;
        }
        extra += (l.1 + d.1) as usize;
    }
    let cost = |lit: &[u8], dist: &[u8]| -> usize {
        let f = |freq: &[u32], len: &[u8]| freq.iter().zip(len).map(|(&f, &l)| f as usize * l as usize).sum::<usize>();
        f(&lit_freq, lit) + f(&dist_freq, dist) + extra
    };
    let (mut lit, mut dist) = ([0u8; 286], [0u8; 30]);
    lengths(&lit_freq, 15, &mut lit);
    lengths(&dist_freq, 15, &mut dist);
    let (header, header_bits) = tree(&lit, &dist);
    static FIXED: OnceLock<([u8; 320], Vec<u16>, Vec<u16>)> = OnceLock::new();
    let (fixed, fixed_lit, fixed_dist) = FIXED.get_or_init(|| (fixed(), codes(&fixed()[..288]), codes(&fixed()[288..])));
    let dynamic_bits = 3 + header_bits + cost(&lit, &dist);
    let fixed_bits = 3 + cost(&fixed[..286], &fixed[288..318]);
    let stored_bits = data.len().div_ceil(65535).max(1) * 40 + 8 * data.len() + 7;
    let last = u32::from(last);
    if stored_bits <= dynamic_bits.min(fixed_bits) {
        let chunks: Vec<&[u8]> = if data.is_empty() { vec![data] } else { data.chunks(65535).collect() };
        let n = chunks.len();
        for (i, chunk) in chunks.into_iter().enumerate() {
            bits.put(if i + 1 == n { last } else { 0 }, 3);
            bits.align();
            let len = chunk.len() as u16;
            bits.out.extend(len.to_le_bytes().into_iter().chain((!len).to_le_bytes()).chain(chunk.iter().copied()));
        }
        return;
    }
    // A code as its lengths and its (bit-reversed) codes.
    type Table<'a> = (&'a [u8], &'a [u16]);
    let dynamic_codes;
    let (lit_table, dist_table): (Table, Table) = if fixed_bits <= dynamic_bits {
        bits.put(last | 1 << 1, 3);
        ((&fixed[..288], fixed_lit), (&fixed[288..], fixed_dist))
    } else {
        bits.put(last | 2 << 1, 3);
        for &(v, n) in &header {
            bits.put(v, n);
        }
        dynamic_codes = (codes(&lit), codes(&dist));
        ((&lit, &dynamic_codes.0), (&dist, &dynamic_codes.1))
    };
    // A symbol's code and its extra bits in one write.
    let put = |bits: &mut Bits, (lens, codes): Table, (symbol, n, value): (usize, u32, u32)| {
        bits.put(u32::from(codes[symbol]) | value << lens[symbol], u32::from(lens[symbol]) + n);
    };
    for &s in block.iter().chain(&[Symbol { len: 0, dist: 256 }]) {
        let (l, d) = split(s);
        put(bits, lit_table, l);
        if d.0 != usize::MAX {
            put(bits, dist_table, d);
        }
    }
}

/// A dynamic block's header after the block type: (value, bit count) pairs, and its total bits.
fn tree(lit: &[u8], dist: &[u8]) -> (Vec<(u32, u32)>, usize) {
    let lits = 257.max(lit.iter().rposition(|&l| l != 0).map_or(0, |p| p + 1));
    let dists = 1.max(dist.iter().rposition(|&l| l != 0).map_or(0, |p| p + 1));
    let all: Vec<u8> = lit[..lits].iter().chain(&dist[..dists]).copied().collect();
    // Run-length code (RFC 1951 3.2.7): (symbol, extra bits, extra value).
    let mut runs = Vec::with_capacity(all.len());
    let mut i = 0;
    while i < all.len() {
        let v = all[i];
        let mut run = all[i..].iter().take_while(|&&x| x == v).count();
        i += run;
        if v != 0 {
            runs.push((usize::from(v), 0, 0));
            run -= 1;
        }
        while run >= 3 {
            let take = match v {
                0 if run >= 11 => run.min(138),
                0 => run.min(10),
                _ => run.min(6),
            };
            runs.push(match (v, take) {
                (0, 11..) => (18, 7, take - 11),
                (0, _) => (17, 3, take - 3),
                _ => (16, 2, take - 3),
            });
            run -= take;
        }
        runs.extend(std::iter::repeat_n((usize::from(v), 0, 0), run));
    }
    let mut freq = [0u32; 19];
    for r in &runs {
        freq[r.0] += 1;
    }
    let mut code_lengths = [0u8; 19];
    lengths(&freq, 7, &mut code_lengths);
    let code = codes(&code_lengths);
    let used = 4.max(ORDER.iter().rposition(|&s| code_lengths[s] != 0).map_or(0, |p| p + 1));
    let mut out = Vec::with_capacity(3 + used + runs.len());
    out.extend([((lits - 257) as u32, 5), ((dists - 1) as u32, 5), ((used - 4) as u32, 4)]);
    out.extend(ORDER[..used].iter().map(|&s| (u32::from(code_lengths[s]), 3)));
    out.extend(runs.into_iter().map(|(s, n, v)| (u32::from(code[s]) | (v as u32) << code_lengths[s], u32::from(code_lengths[s]) + n)));
    let total = out.iter().map(|&(_, n)| n as usize).sum();
    (out, total)
}

/// Huffman code lengths of at most `limit` bits for `freq`, into `len`: 0 for unused symbols, 1 for a lone used one;
/// optimal. Moffat and Katajainen's in-place algorithm on the sorted weights gives the unlimited optimum; when it would
/// exceed `limit` (rare: very skewed frequencies), package-merge gives the limited optimum.
fn lengths(freq: &[u32], limit: usize, len: &mut [u8]) {
    let mut used: Vec<u64> = (0..freq.len()).filter(|&s| freq[s] > 0).map(|s| u64::from(freq[s]) << 16 | s as u64).collect();
    len.fill(0);
    if used.len() < 2 {
        used.iter().for_each(|&k| len[(k & 0xffff) as usize] = 1);
        return;
    }
    used.sort_unstable();
    let n = used.len();
    let mut a: Vec<u64> = used.iter().map(|k| k >> 16).collect();
    // Phase 1: combine weights; a[next] becomes an internal node's weight, and a consumed node's slot its parent.
    a[0] += a[1];
    let (mut root, mut leaf) = (0, 2);
    for next in 1..n - 1 {
        for second in [false, true] {
            let pick_root = leaf >= n || (root < next && a[root] < a[leaf]);
            let weight = if pick_root { a[root] } else { a[leaf] };
            a[next] = if second { a[next] + weight } else { weight };
            if pick_root {
                a[root] = next as u64;
                root += 1;
            } else {
                leaf += 1;
            }
        }
    }
    // Phase 2: internal node depths.
    a[n - 2] = 0;
    for next in (0..n - 2).rev() {
        a[next] = a[a[next] as usize] + 1;
    }
    // Phase 3: how many leaves at each depth (the deepest for the lightest).
    let mut count = vec![0usize; n + 1];
    let (mut avail, mut depth, mut root) = (1usize, 0usize, n as isize - 2);
    while avail > 0 {
        let mut nodes = 0;
        while root >= 0 && a[root as usize] == depth as u64 {
            nodes += 1;
            root -= 1;
        }
        count[depth] += avail - nodes;
        (avail, depth) = (2 * nodes, depth + 1);
    }
    if depth - 1 > limit {
        return merge(&used, limit, len);
    }
    // Shortest codes to the heaviest symbols.
    let mut s = n;
    for (d, &c) in count.iter().enumerate() {
        for _ in 0..c {
            s -= 1;
            len[(used[s] & 0xffff) as usize] = d as u8;
        }
    }
}

/// Package-merge: optimal code lengths of at most `limit` bits for symbols sorted by weight (weight << 16 | symbol).
fn merge(used: &[u64], limit: usize, len: &mut [u8]) {
    let leaves: Vec<u64> = used.iter().map(|k| k >> 16).collect();
    // Each level's list, deepest first, as whether each item is a package (pair of the level below) or a leaf. Leaves
    // and packages are each sorted, so a level is their merge (leaves first on equal weights).
    let mut weights = leaves.clone();
    let mut levels = vec![vec![false; leaves.len()]];
    for _ in 1..limit {
        let packages: Vec<u64> = weights.chunks_exact(2).map(|p| p[0] + p[1]).collect();
        let (mut merged, mut kinds) = (Vec::with_capacity(leaves.len() + packages.len()), Vec::new());
        let (mut l, mut p) = (0, 0);
        while l < leaves.len() || p < packages.len() {
            let leaf = p == packages.len() || (l < leaves.len() && leaves[l] <= packages[p]);
            merged.push(if leaf { leaves[l] } else { packages[p] });
            kinds.push(!leaf);
            (l, p) = if leaf { (l + 1, p) } else { (l, p + 1) };
        }
        weights = merged;
        levels.push(kinds);
    }
    let mut take = 2 * leaves.len() - 2;
    for level in levels.iter().rev() {
        let leaf = level[..take].iter().filter(|p| !**p).count();
        used[..leaf].iter().for_each(|&k| len[(k & 0xffff) as usize] += 1);
        take = 2 * (take - leaf);
    }
}

struct Bits<'a> {
    out: &'a mut Vec<u8>,
    buf: u64,
    count: u32,
}

impl Bits<'_> {
    /// `n` (at most 32) bits of `v`, least significant first.
    fn put(&mut self, v: u32, n: u32) {
        self.buf |= u64::from(v) << self.count;
        self.count += n;
        if self.count >= 32 {
            self.out.extend((self.buf as u32).to_le_bytes());
            self.buf >>= 32;
            self.count -= 32;
        }
    }

    /// Pads with zero bits to a byte boundary and writes out everything.
    fn align(&mut self) {
        let bytes = self.count.div_ceil(8) as usize;
        self.out.extend(&self.buf.to_le_bytes()[..bytes]);
        (self.buf, self.count) = (0, 0);
    }
}

#[cfg(test)]
#[path = "deflate.test.rs"]
mod tests;
