//! deflate decoder (RFC 1951). A Huffman code decodes through a table indexed by the next bits; each entry carries
//! the literal, or a length or distance base with its extra bit count, so a match is two lookups after one refill.
//! Codes longer than the table (rare by construction) decode canonically bit by bit. Input past the end reads as zero
//! bits and a stream that ever consumes one is invalid, so no read needs its own bounds check. Output goes into room
//! made ahead of time, so a match copies 8 bytes per step.

use super::{Error, ORDER, distance, fixed, length};
use std::sync::OnceLock;

/// Entry: value << 16 | kind | extra bits << 4 | code length (0: not in the table).
const LITERAL: u32 = 0;
const MATCH: u32 = 1 << 8;
const END: u32 = 2 << 8;
const BAD: u32 = 3 << 8;
const KIND: u32 = 3 << 8;
/// Bytes a match may write past its end (copies go 8 at a time).
const SLACK: usize = 8;

fn entry(kind: u32, value: usize, extra: u32) -> u32 {
    (value as u32) << 16 | kind | extra << 4
}

fn literal_length(symbol: usize) -> u32 {
    match symbol {
        0..256 => entry(LITERAL, symbol, 0),
        256 => END,
        257..286 => {
            let (base, extra) = length(symbol - 257);
            entry(MATCH, base, extra)
        }
        _ => BAD,
    }
}

fn dist(symbol: usize) -> u32 {
    match symbol {
        0..30 => {
            let (base, extra) = distance(symbol);
            entry(MATCH, base, extra)
        }
        _ => BAD,
    }
}

struct Bits<'a> {
    data: &'a [u8],
    /// Bytes moved into `buf`, counting the zero bytes past the end.
    pos: usize,
    buf: u64,
    count: u32,
}

impl Bits<'_> {
    /// At least 56 bits in `buf`: 8 bytes at once while they last (bits above `count` already hold the next bytes,
    /// so loading them again changes nothing), then a byte at a time, zero past the end.
    fn refill(&mut self) {
        if let Some(word) = self.data.get(self.pos..self.pos + 8) {
            self.buf |= u64::from_le_bytes(word.try_into().unwrap()) << self.count;
            self.pos += (63 - self.count as usize) >> 3;
            self.count |= 56;
        } else {
            while self.count < 56 {
                self.buf |= u64::from(self.data.get(self.pos).copied().unwrap_or(0)) << self.count;
                self.pos += 1;
                self.count += 8;
            }
        }
    }

    fn consume(&mut self, n: u32) {
        self.buf >>= n;
        self.count -= n;
    }

    /// `n` bits already in the buffer.
    fn bits(&mut self, n: u32) -> usize {
        let v = (self.buf & ((1 << n) - 1)) as usize;
        self.consume(n);
        v
    }

    fn take(&mut self, n: u32) -> usize {
        self.refill();
        self.bits(n)
    }

    /// Whole bytes consumed so far.
    fn used(&self) -> usize {
        self.pos - self.count as usize / 8
    }

    /// Consumed bits that were past the end of the input.
    fn overrun(&self) -> bool {
        self.pos * 8 - self.count as usize > self.data.len() * 8
    }
}

/// A Huffman code for decoding, through a table of `N` entries (a power of two).
struct Code<const N: usize> {
    /// Next log2(N) bits -> entry; 0 for codes longer than that and for unused bit patterns.
    fast: [u32; N],
    count: [u16; 16],
    /// Symbols in canonical order.
    symbols: [u16; 288],
    map: fn(usize) -> u32,
}

impl<const N: usize> Code<N> {
    /// Fails on an over-subscribed code, and on an incomplete one unless it has at most one code (RFC 1951 allows a
    /// single one-bit distance code; zlib also allows it for the other codes). The table fills by doubling: after
    /// the codes of each length are placed in its first 2^length entries, those are copied to the next 2^length.
    fn new(lengths: &[u8], map: fn(usize) -> u32) -> Result<Self, Error> {
        // Four histograms, so repeated lengths do not wait on each other's increments.
        let mut counts = [[0u16; 16]; 4];
        for (i, &l) in lengths.iter().enumerate() {
            counts[i % 4][usize::from(l)] += 1;
        }
        let mut count: [u16; 16] = core::array::from_fn(|l| counts.iter().map(|c| c[l]).sum());
        count[0] = 0;
        let mut left = 1i32;
        for &c in &count[1..] {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err(Error::Invalid);
            }
        }
        if left > 0 && count.iter().sum::<u16>() > 1 {
            return Err(Error::Invalid);
        }
        let mut offset = [0u16; 16];
        for l in 1..16 {
            offset[l] = offset[l - 1] + count[l - 1];
        }
        let mut code = Self { fast: [0; N], count, symbols: [0; 288], map };
        for (symbol, &l) in lengths.iter().enumerate().filter(|(_, l)| **l != 0) {
            code.symbols[usize::from(offset[usize::from(l)])] = symbol as u16;
            offset[usize::from(l)] += 1;
        }
        let (mut next, mut placed) = (0u32, 0usize);
        for (l, &n) in count.iter().enumerate().take(N.ilog2() as usize + 1).skip(1) {
            code.fast.copy_within(..1 << (l - 1), 1 << (l - 1));
            for &symbol in &code.symbols[placed..placed + usize::from(n)] {
                code.fast[(next.reverse_bits() >> (32 - l)) as usize] = map(usize::from(symbol)) | l as u32;
                next += 1;
            }
            placed += usize::from(n);
            next <<= 1;
        }
        Ok(code)
    }

    #[inline]
    fn decode(&self, bits: &mut Bits) -> u32 {
        let e = self.fast[(bits.buf as usize) & (N - 1)];
        if e & 15 != 0 {
            bits.consume(e & 15);
            return e;
        }
        self.long(bits)
    }

    /// A code longer than the table: canonical decoding, a bit at a time.
    #[cold]
    fn long(&self, bits: &mut Bits) -> u32 {
        let (mut code, mut first, mut index) = (0usize, 0usize, 0usize);
        for len in 1..16 {
            code |= (bits.buf >> (len - 1) & 1) as usize;
            let count = usize::from(self.count[len]);
            if code - first < count {
                bits.consume(len as u32);
                return (self.map)(usize::from(self.symbols[index + code - first]));
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        BAD
    }
}

/// The output: `buf[..n]` written, room made ahead of `n`, at most `end` bytes.
struct Out<'a> {
    buf: &'a mut Vec<u8>,
    n: usize,
    start: usize,
    end: usize,
}

impl Out<'_> {
    /// Room for `len` more bytes (and the copy slack), within the limit.
    fn room(&mut self, len: usize) -> Result<(), Error> {
        if self.n + len > self.end {
            return Err(Error::Limit);
        }
        if self.buf.len() < self.n + len + SLACK {
            let grown = (2 * self.buf.len()).max(self.n + len + SLACK).min(self.end.saturating_add(SLACK));
            self.buf.resize(grown, 0);
        }
        Ok(())
    }

    /// `len` bytes from `back` bytes back (made room for); the source may overlap what is being written.
    fn copy(&mut self, back: usize, len: usize) {
        let (buf, n) = (&mut *self.buf, self.n);
        if back >= 8 {
            for k in (0..len).step_by(8) {
                buf.copy_within(n + k - back..n + k - back + 8, n + k);
            }
        } else if back == 1 {
            let b = buf[n - 1];
            buf[n..n + len].fill(b);
        } else {
            for k in n..n + len {
                buf[k] = buf[k - back];
            }
        }
        self.n += len;
    }
}

/// Decodes a raw deflate stream into `out` (at most `limit` more bytes); returns the input bytes it used.
pub(super) fn raw(data: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<usize, Error> {
    static FIXED: OnceLock<(Code<512>, Code<32>)> = OnceLock::new();
    let start = out.len();
    let end = start.saturating_add(limit);
    out.resize((start + 4 * data.len() + 64).min(end.saturating_add(SLACK)), 0);
    let mut out = Out { buf: out, n: start, start, end };
    let mut bits = Bits { data, pos: 0, buf: 0, count: 0 };
    let result = (|| loop {
        let last = bits.take(1);
        match bits.take(2) {
            0 => stored(&mut bits, &mut out)?,
            1 => {
                let (lit, dist) = FIXED.get_or_init(|| {
                    let f = fixed();
                    (Code::new(&f[..288], literal_length).unwrap(), Code::new(&f[288..], dist).unwrap())
                });
                inflate(&mut bits, lit, dist, &mut out)?
            }
            2 => {
                let (lit, dist) = dynamic(&mut bits)?;
                inflate(&mut bits, &lit, &dist, &mut out)?
            }
            _ => return Err(Error::Invalid),
        }
        if bits.overrun() {
            return Err(Error::Invalid);
        }
        if last == 1 {
            return Ok(bits.used());
        }
    })();
    let n = out.n;
    out.buf.truncate(n);
    result
}

fn stored(bits: &mut Bits, out: &mut Out) -> Result<(), Error> {
    let at = bits.used();
    *bits = Bits { data: bits.data, pos: at, buf: 0, count: 0 };
    let header = bits.data.get(at..at + 4).ok_or(Error::Invalid)?;
    let len = usize::from(u16::from_le_bytes([header[0], header[1]]));
    if u16::from_le_bytes([header[2], header[3]]) != !(len as u16) {
        return Err(Error::Invalid);
    }
    let block = bits.data.get(at + 4..at + 4 + len).ok_or(Error::Invalid)?;
    out.room(len)?;
    out.buf[out.n..out.n + len].copy_from_slice(block);
    out.n += len;
    bits.pos = at + 4 + len;
    Ok(())
}

/// The literal/length and distance codes of a dynamic block's header (RFC 1951 3.2.7).
fn dynamic(bits: &mut Bits) -> Result<(Code<1024>, Code<256>), Error> {
    let (lits, dists, lens) = (257 + bits.take(5), 1 + bits.take(5), 4 + bits.take(4));
    if lits > 286 || dists > 30 {
        return Err(Error::Invalid);
    }
    let mut code_lengths = [0u8; 19];
    for &i in &ORDER[..lens] {
        code_lengths[i] = bits.take(3) as u8;
    }
    let code = Code::<128>::new(&code_lengths, |s| entry(LITERAL, s, 0))?;
    let (mut lengths, mut n) = ([0u8; 316], 0);
    while n < lits + dists {
        bits.refill();
        let e = code.decode(bits);
        let (value, repeat) = match (e >> 16) as usize {
            _ if e & KIND == BAD => return Err(Error::Invalid),
            16 if n == 0 => return Err(Error::Invalid),
            16 => (lengths[n - 1], 3 + bits.bits(2)),
            17 => (0, 3 + bits.bits(3)),
            18 => (0, 11 + bits.bits(7)),
            l => (l as u8, 1),
        };
        if n + repeat > lits + dists {
            return Err(Error::Invalid);
        }
        lengths[n..n + repeat].fill(value);
        n += repeat;
    }
    if lengths[256] == 0 || bits.overrun() {
        return Err(Error::Invalid);
    }
    Ok((Code::new(&lengths[..lits], literal_length)?, Code::new(&lengths[lits..n], dist)?))
}

/// The symbols of one Huffman-coded block, up to its end-of-block code. One refill per symbol covers a whole match
/// (at most 15 + 5 + 15 + 13 bits).
fn inflate<const L: usize, const D: usize>(bits: &mut Bits, lit: &Code<L>, dist: &Code<D>, out: &mut Out) -> Result<(), Error> {
    loop {
        bits.refill();
        let e = lit.decode(bits);
        match e & KIND {
            LITERAL => {
                out.room(1)?;
                out.buf[out.n] = (e >> 16) as u8;
                out.n += 1;
                // More literals while the buffer still holds a whole code (literal runs need no refill).
                while bits.count >= 15 {
                    let e = lit.fast[(bits.buf as usize) & (L - 1)];
                    if e & KIND != LITERAL || e & 15 == 0 {
                        break;
                    }
                    bits.consume(e & 15);
                    out.room(1)?;
                    out.buf[out.n] = (e >> 16) as u8;
                    out.n += 1;
                }
            }
            MATCH => {
                let len = (e >> 16) as usize + bits.bits(e >> 4 & 15);
                let d = dist.decode(bits);
                if d & KIND != MATCH {
                    return Err(Error::Invalid);
                }
                let back = (d >> 16) as usize + bits.bits(d >> 4 & 15);
                if back > out.n - out.start {
                    return Err(Error::Invalid);
                }
                out.room(len)?;
                out.copy(back, len);
            }
            END => return Ok(()),
            _ => return Err(Error::Invalid),
        }
        if bits.pos > bits.data.len() && bits.overrun() {
            return Err(Error::Invalid);
        }
    }
}
