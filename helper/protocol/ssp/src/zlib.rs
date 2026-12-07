//! zlib (RFC 1950) around deflate (RFC 1951). `inflate` is a complete decoder with an output limit (no decompression
//! bombs); `deflate` is an LZ77 + Huffman compressor whose output any standard inflater reads; Adler-32 runs 16 bytes
//! per step on SSSE3 or NEON. The length and distance code tables of RFC 1951 3.2.5 are computed from their regular
//! shape, not listed.

mod deflate;
mod inflate;

pub use crate::codec::Error;
use crate::codec::Codec;

/// zlib as a `Codec` (mosh mode's).
pub struct Zlib;

impl Codec for Zlib {
    fn compress(&self, data: &[u8], out: &mut Vec<u8>) {
        deflate(data, out);
    }

    fn decompress(&self, data: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        inflate(data, limit, out)
    }
}

/// Decompresses one zlib stream, appending to `out`; fails with `Limit` rather than let `out` grow by more than
/// `limit` bytes, and with `Invalid` on anything else wrong (header, deflate data, checksum, bytes after the end, a
/// preset dictionary).
pub fn inflate(data: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<(), Error> {
    let [cmf, flg, ..] = *data else { return Err(Error::Invalid) };
    if cmf & 15 != 8 || cmf >> 4 > 7 || (u16::from(cmf) << 8 | u16::from(flg)) % 31 != 0 || flg & 0x20 != 0 {
        return Err(Error::Invalid);
    }
    let start = out.len();
    let used = 2 + inflate::raw(&data[2..], limit, out)?;
    match data[used..] {
        [a, b, c, d] if u32::from_be_bytes([a, b, c, d]) == adler32(&out[start..]) => Ok(()),
        _ => Err(Error::Invalid),
    }
}

/// Decompresses one gzip member (RFC 1952: the header with any optional fields, deflate data, CRC-32 and the length),
/// appending to `out`, within `limit` as `inflate`. The length must match and nothing may follow; the CRC is not
/// checked (the app's helper payloads are checked by their SHA-256, as upstream's GzipMember leaves it).
pub fn gunzip(data: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<(), Error> {
    let [0x1f, 0x8b, 8, flags, _, _, _, _, _, _, ..] = *data else { return Err(Error::Invalid) };
    let mut start = 10;
    if flags & 4 != 0 {
        let extra = data.get(start..start + 2).ok_or(Error::Invalid)?;
        start += 2 + usize::from(u16::from_le_bytes([extra[0], extra[1]]));
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            start += 1 + data.get(start..).and_then(|rest| rest.iter().position(|&b| b == 0)).ok_or(Error::Invalid)?;
        }
    }
    if flags & 2 != 0 { start += 2; }
    let first = out.len();
    let used = start + inflate::raw(data.get(start..).ok_or(Error::Invalid)?, limit, out)?;
    match data[used..] {
        [_, _, _, _, a, b, c, d] if u32::from_le_bytes([a, b, c, d]) == (out.len() - first) as u32 => Ok(()),
        _ => Err(Error::Invalid),
    }
}

/// Compresses `data` as one zlib stream (header `78 9c`, the default-level marker), appending to `out`.
pub fn deflate(data: &[u8], out: &mut Vec<u8>) {
    out.extend([0x78, 0x9c]);
    deflate::raw(data, out);
    out.extend(adler32(data).to_be_bytes());
}

const MOD: u32 = 65521;
/// The most bytes whose sums cannot overflow 32 bits before the modulo (zlib's NMAX).
const RUN: usize = 5552;

/// Adler-32 (RFC 1950 8.2): 16 bytes per step on SSSE3 (x86-64, when the CPU has it) or NEON (aarch64), else plain.
pub fn adler32(data: &[u8]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("ssse3") {
        // Safety: the CPU has SSSE3.
        return blocks(data, |b| unsafe { simd::sums(b) });
    }
    #[cfg(target_arch = "aarch64")]
    return blocks(data, simd::sums);
    #[allow(unreachable_code)]
    adler32_plain(data)
}

/// Adler-32, a byte at a time.
pub fn adler32_plain(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for run in data.chunks(RUN) {
        for &x in run {
            a += u32::from(x);
            b += a;
        }
        (a, b) = (a % MOD, b % MOD);
    }
    b << 16 | a
}

/// Adler-32 over runs of whole 16-byte blocks (sums from `sums`: the bytes, the running byte sum before each block,
/// and the bytes weighted 16..1 within their block), then the last bytes one at a time.
#[allow(dead_code)]
fn blocks(data: &[u8], sums: impl Fn(&[[u8; 16]]) -> (u64, u64, u64)) -> u32 {
    let (mut a, mut b) = (1u64, 0u64);
    for run in data.chunks(RUN / 16 * 16) {
        let (whole, rest) = run.as_chunks::<16>();
        let (bytes, before, weighted) = sums(whole);
        b = (b + 16 * whole.len() as u64 * a + 16 * before + weighted) % u64::from(MOD);
        a = (a + bytes) % u64::from(MOD);
        for &x in rest {
            a += u64::from(x);
            b += a;
        }
        (a, b) = (a % u64::from(MOD), b % u64::from(MOD));
    }
    (b << 16 | a) as u32
}

#[cfg(target_arch = "x86_64")]
mod simd {
    use core::arch::x86_64::*;

    #[target_feature(enable = "ssse3")]
    pub fn sums(blocks: &[[u8; 16]]) -> (u64, u64, u64) {
        let (zero, ones) = (_mm_setzero_si128(), _mm_set1_epi16(1));
        let weights = _mm_setr_epi8(16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1);
        let (mut bytes, mut before, mut weighted) = (zero, zero, zero);
        for block in blocks {
            // Safety: 16 readable bytes, unaligned load.
            let v = unsafe { _mm_loadu_si128(block.as_ptr().cast()) };
            before = _mm_add_epi32(before, bytes);
            bytes = _mm_add_epi32(bytes, _mm_sad_epu8(v, zero));
            weighted = _mm_add_epi32(weighted, _mm_madd_epi16(_mm_maddubs_epi16(v, weights), ones));
        }
        let total = |x: __m128i| {
            let lanes: [u32; 4] = unsafe { core::mem::transmute(x) };
            lanes.iter().map(|&l| u64::from(l)).sum::<u64>()
        };
        (total(bytes), total(before), total(weighted))
    }
}

#[cfg(target_arch = "aarch64")]
mod simd {
    use core::arch::aarch64::*;

    pub fn sums(blocks: &[[u8; 16]]) -> (u64, u64, u64) {
        let weights: [u8; 16] = core::array::from_fn(|i| 16 - i as u8);
        // Safety: NEON is part of every aarch64 target; the loads read 16 bytes each.
        unsafe {
            let w = vld1q_u8(weights.as_ptr());
            let (mut bytes, mut before, mut weighted) = (vdupq_n_u32(0), vdupq_n_u32(0), vdupq_n_u32(0));
            for block in blocks {
                let v = vld1q_u8(block.as_ptr());
                before = vaddq_u32(before, bytes);
                bytes = vpadalq_u16(bytes, vpaddlq_u8(v));
                let products = vmlal_u8(vmull_u8(vget_low_u8(v), vget_low_u8(w)), vget_high_u8(v), vget_high_u8(w));
                weighted = vpadalq_u16(weighted, products);
            }
            let total = |x: uint32x4_t| u64::from(vaddvq_u32(x));
            (total(bytes), total(before), total(weighted))
        }
    }
}

/// Length code `257 + i` (i < 29): base length and extra bits. Lengths 3..10 one per code, then four codes per extra
/// bit; 258 has its own code.
fn length(i: usize) -> (usize, u32) {
    match i {
        28 => (258, 0),
        0..8 => (3 + i, 0),
        _ => (3 + ((4 + i % 4) << (i / 4 - 1)), (i / 4 - 1) as u32),
    }
}

/// Distance code `i` (i < 30): base distance and extra bits. Distances 1..4 one per code, then two codes per extra bit.
fn distance(i: usize) -> (usize, u32) {
    match i {
        0..4 => (1 + i, 0),
        _ => (1 + ((2 + i % 2) << (i / 2 - 1)), (i / 2 - 1) as u32),
    }
}

/// Canonical Huffman codes for code lengths (RFC 1951 3.2.2), bit-reversed because deflate sends codes most significant
/// bit first into a least-significant-bit-first stream. Unused symbols (length 0) get 0.
fn codes(lengths: &[u8]) -> Vec<u16> {
    let mut count = [0u16; 16];
    for &l in lengths {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let mut next = [0u16; 16];
    for bits in 1..16 {
        next[bits] = (next[bits - 1] + count[bits - 1]) << 1;
    }
    lengths.iter().map(|&l| {
        let code = next[l as usize];
        next[l as usize] += 1;
        if l == 0 { 0 } else { code.reverse_bits() >> (16 - l) }
    }).collect()
}

/// Code lengths of the fixed Huffman codes (RFC 1951 3.2.6): 288 literal/length codes, then 32 distance codes.
fn fixed() -> [u8; 320] {
    core::array::from_fn(|i| match i {
        0..144 => 8,
        144..256 => 9,
        256..280 => 7,
        280..288 => 8,
        _ => 5,
    })
}

/// Order in which a dynamic block lists the code length code's lengths (RFC 1951 3.2.7).
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

#[cfg(test)]
#[path = "zlib.test.rs"]
mod tests;
