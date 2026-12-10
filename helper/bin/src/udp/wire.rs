//! A packet's plaintext: flags (what compressed the body: deflate, zstd, or nothing), the body's length (varint), the
//! body (frames, see frame.rs), padding up to a size bucket (randomized by Conn before encryption). Each body is compressed on its own (no state shared
//! between datagrams: any subset of them decodes). `pack` puts the longest prefix of the frames offered that fits the
//! room left.

use crate::udp::frame::{Reader, varint};
use zstd::Zstd;
use ssp::codec::Codec;
use ssp::zlib::Zlib;

/// Flags: the codec that compressed the body (none: it is as it is). A receiver reads each, whatever it sends with: the
/// codec is a layer either side may replace.
pub const ZSTD: u8 = 2;

/// The codecs a side has: the one it sends with (by its flag), and all it reads.
/// Zstd contexts (~200 KB) are allocated lazily on first use so unauthenticated epoch probes allocate none.
pub struct Codecs {
    send: u8,
    zstd: Option<Zstd>,
}

impl Codecs {
    pub fn new(send: u8) -> Codecs {
        Codecs { send, zstd: None }
    }

    fn zstd(&mut self) -> &mut Zstd {
        self.zstd.get_or_insert_with(Zstd::new)
    }

    fn compress(&mut self, body: &[u8], out: &mut Vec<u8>) {
        if self.send == ZSTD { self.zstd().compress(body, out) } else { Zlib.compress(body, out) }
    }

    fn decompress(&mut self, flags: u8, data: &[u8], out: &mut Vec<u8>) -> Option<()> {
        if flags == ZSTD { self.zstd().decompress(data, LIMIT, out) } else { Zlib.decompress(data, LIMIT, out).ok() }
    }
}
/// The spec's padding increment, after compression, bounded by the working MTU.
const BUCKET: usize = 128;
/// A body never decompresses to more than this (a datagram's raw frames are a few KB at most).
pub const LIMIT: usize = 1 << 16;

/// The smallest bucket holding `size`, at most `budget`.
pub fn bucket(size: usize, budget: usize) -> usize {
    size.max(1).div_ceil(BUCKET).saturating_mul(BUCKET).min(budget)
}

/// Plaintext from a body, compressed when that is smaller; with `pad`, padded so that plaintext + `overhead` is a bucket
/// (when it fits the budget).
pub fn seal(body: &[u8], codecs: &mut Codecs, overhead: usize, budget: usize, pad: bool) -> Vec<u8> {
    let mut squeezed = Vec::new();
    let tried = compressible(body) && (codecs.compress(body, &mut squeezed), true).1;
    let (flags, data) = if tried && squeezed.len() < body.len() { (codecs.send, &squeezed[..]) } else { (0, body) };
    let mut out = vec![flags];
    varint(&mut out, &(data.len() as u64));
    out.extend(data);
    if pad {
        padded(&mut out, overhead, budget);
    }
    out
}

/// Whether `body` may compress: its bytes' entropy is under 7.5 bits of 8 (already compressed data, a file's or an
/// image's, is near 8: compressing it again costs the sender's time and gains nothing).
fn compressible(body: &[u8]) -> bool {
    let mut counts = [0u32; 256];
    for byte in body {
        counts[usize::from(*byte)] += 1;
    }
    let n = body.len() as f64;
    let bits: f64 = counts.iter().filter(|c| **c > 0).map(|c| f64::from(*c) / n).map(|p| -p * p.log2()).sum();
    bits < 7.5
}

/// Zero padding up to the bucket of plaintext + `overhead`.
fn padded(out: &mut Vec<u8>, overhead: usize, budget: usize) {
    let size = bucket(out.len() + overhead, budget).saturating_sub(overhead).max(out.len());
    out.resize(size, 0);
}

/// The body of a plaintext; None when malformed.
pub fn open(plain: &[u8], codecs: &mut Codecs) -> Option<Vec<u8>> {
    let r = &mut Reader::new(plain);
    let flags = r.u8()?;
    let n = usize::try_from(r.varint()?).ok()?;
    let data = r.take(n)?;
    if flags == 0 {
        return Some(data.to_vec());
    }
    let mut body = Vec::new();
    codecs.decompress(flags, data, &mut body)?;
    Some(body)
}

/// The longest prefix of `frames` (encoded) whose sealed plaintext fits the budget less the overhead, and how many
/// that is: frames that fit uncompressed are certain, more are tried by compressing (below). When the frames offered
/// do not compress at all (a file's compressed bytes), the longest that fits uncompressed.
pub fn pack(frames: &[Vec<u8>], codecs: &mut Codecs, overhead: usize, budget: usize, pad: bool) -> (Vec<u8>, usize) {
    let room = budget.saturating_sub(overhead);
    // Raw sizes bound the search: a prefix whose raw size fits is certain (3 bytes of header at most); one more than
    // 16 times the room is beyond any compression these frames see, and a body never grows past what a receiver
    // decompresses (`LIMIT`).
    let mut raw = vec![0];
    for frame in frames {
        let total = raw[raw.len() - 1] + frame.len();
        if total > (16 * room).min(LIMIT) {
            break;
        }
        raw.push(total);
    }
    let up = |limit: usize| raw.partition_point(|r| *r <= limit).saturating_sub(1);
    // `fit` frames fit for certain, `fail` frames are known not to.
    let (mut fit, mut fail, mut best) = (up(room.saturating_sub(3)), raw.len(), None);
    // Each count tried costs a compression: the whole bound first (it often fits: a flood of one row compresses a
    // hundredfold), then twice the count the ratio just measured puts at the room (close: frames compress alike), then
    // halving what is left.
    let mut guess = raw.len() - 1;
    for tries in 0..64 {
        if fail <= fit + 1 {
            break;
        }
        let n = if tries < 3 { guess.clamp(fit + 1, fail - 1) } else { fit + (fail - fit) / 2 };
        let plain = seal(&frames[..n].concat(), codecs, overhead, budget, false);
        guess = up(raw[n] * room / plain.len());
        if plain.len() <= room {
            (fit, best) = (n, Some(plain));
        } else if plain.len() > raw[n] {
            // It does not compress at all (a file's bytes often): only what fits raw fits.
            break;
        } else {
            fail = n;
        }
    }
    let mut plain = best.unwrap_or_else(|| seal(&frames[..fit].concat(), codecs, overhead, budget, false));
    if pad {
        padded(&mut plain, overhead, budget);
    }
    (plain, fit)
}

/// A datagram's epoch (varint, in the clear) and the rest.
pub fn epoch(datagram: &[u8]) -> Option<(u64, &[u8])> {
    let r = &mut Reader::new(datagram);
    let epoch = r.varint()?;
    Some((epoch, r.rest()))
}

pub fn epoch_len(epoch: u64) -> usize {
    let mut out = Vec::new();
    varint(&mut out, &epoch);
    out.len()
}

#[cfg(test)]
#[path = "wire.test.rs"]
mod tests;
