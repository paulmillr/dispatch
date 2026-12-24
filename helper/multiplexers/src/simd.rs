//! The byte-heavy steps, two ways: `plain` (the reference) and the vector path (`find`, `unescape`, `base64`), which
//! uses SSE2 on x86_64 and NEON on aarch64 (both always present there) and is plain elsewhere. Vectors take 16 bytes
//! at a time; what is left at the end goes the plain way. `positions` and `splitn` are built on `find`'s.
use crate::Error;

/// Index of the first byte equal to `a` or `b`.
#[inline]
pub fn find(hay: &[u8], a: u8, b: u8) -> Option<usize> {
    let mut at = 0;
    for _ in 0..hay.len() / 16 {
        let found = vector::find(&hay[at..at + 16], a, b);
        if found != 0 {
            return Some(at + found.trailing_zeros() as usize);
        }
        at += 16;
    }
    plain::find(&hay[at..], a, b).map(|index| at + index)
}

/// Every index of a byte in `set`, in order: 16 bytes are looked at together, then each hit taken.
pub fn positions(hay: &[u8], set: [u8; 4]) -> impl Iterator<Item = usize> + '_ {
    let blocks = hay
        .chunks_exact(16)
        .enumerate()
        .flat_map(move |(index, block)| {
            let mut hits =
                vector::find(block, set[0], set[1]) | vector::find(block, set[2], set[3]);
            std::iter::from_fn(move || {
                let bit = (hits != 0).then(|| hits.trailing_zeros() as usize)?;
                hits &= hits - 1;
                Some(index * 16 + bit)
            })
        });
    let tail = hay.len() / 16 * 16;
    blocks.chain((tail..hay.len()).filter(move |at| set.contains(&hay[*at])))
}

/// `data` cut at every `byte` into at most `n` pieces, the last holding the rest: `slice::splitn` through `find`.
pub fn splitn(data: &[u8], n: usize, byte: u8) -> impl Iterator<Item = &[u8]> {
    let mut rest = Some(data);
    (1..=n).map_while(move |count| {
        let data = rest?;
        let end = find(data, byte, byte).filter(|_| count < n);
        rest = end.map(|end| &data[end + 1..]);
        Some(&data[..end.unwrap_or(data.len())])
    })
}

/// tmux control mode's escaping of pane output: `\ooo` (three octal digits) is one byte; appended to `out`. On
/// error nothing is appended.
pub fn unescape(src: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    let start = out.len();
    // Output is never longer than input: write into reserved room, 16 bytes at a time, then set the length.
    out.reserve(src.len() + 16);
    let (mut from, mut to) = (0, start);
    for _ in 0..src.len() {
        if from + 16 > src.len() {
            break;
        }
        // SAFETY: `to <= start + from` and the room reserved is `src.len() + 16` past `start`.
        let slashes =
            unsafe { vector::copy(src.as_ptr().add(from), out.as_mut_ptr().add(to), b'\\') };
        if slashes == 0 {
            (from, to) = (from + 16, to + 16);
            continue;
        }
        let run = slashes.trailing_zeros() as usize;
        let Some(&[_, a, b, c]) = src.get(from + run..from + run + 4) else {
            return Err(Error::Malformed);
        };
        // Three octal digits, the first at most 3 (a byte): digits below '0' wrap to large values.
        let [a, b, c] = [a, b, c].map(|digit| digit.wrapping_sub(b'0'));
        if a > 3 || (b | c) > 7 {
            return Err(Error::Malformed);
        }
        let byte = a << 6 | b << 3 | c;
        // SAFETY: as above; one byte after the run.
        unsafe { *out.as_mut_ptr().add(to + run) = byte };
        (from, to) = (from + run + 4, to + run + 1);
    }
    // SAFETY: every byte up to `to` was written above.
    unsafe { out.set_len(to) };
    plain::unescape(&src[from..], out).inspect_err(|_| out.truncate(start))
}

/// Standard base64 with padding, appended to `out`. On error nothing is appended.
pub fn base64(src: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    if !src.len().is_multiple_of(4) {
        return Err(Error::Malformed);
    }
    let start = out.len();
    // The last group may hold padding: it goes the plain way.
    let blocks = src.len().saturating_sub(4) / 16;
    out.reserve(blocks * 12 + 4);
    let mut to = start;
    for block in 0..blocks {
        // SAFETY: 16 bytes are read inside `src`; 12 (plus 4 scratch) written inside the reserved room.
        if !unsafe { vector::base64(src.as_ptr().add(block * 16), out.as_mut_ptr().add(to)) } {
            return Err(Error::Malformed);
        }
        to += 12;
    }
    // SAFETY: every byte up to `to` was written above.
    unsafe { out.set_len(to) };
    plain::base64(&src[blocks * 16..], out).inspect_err(|_| out.truncate(start))
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding (small inputs: typed bytes).
pub fn encode(src: &[u8], out: &mut Vec<u8>) {
    for chunk in src.chunks(3) {
        let value = chunk.iter().enumerate().fold(0u32, |value, (index, byte)| {
            value | u32::from(*byte) << (16 - 8 * index)
        });
        for index in 0..4 {
            out.push(if index <= chunk.len() {
                ALPHABET[(value >> (18 - 6 * index) & 63) as usize]
            } else {
                b'='
            });
        }
    }
}

pub mod plain {
    use crate::Error;

    #[inline]
    pub fn find(hay: &[u8], a: u8, b: u8) -> Option<usize> {
        hay.iter().position(|byte| *byte == a || *byte == b)
    }
    /// Three octal digits as a byte.
    pub(super) fn octal(digits: Option<&[u8]>) -> Option<u8> {
        let digits =
            digits.filter(|digits| digits.iter().all(|digit| (b'0'..=b'7').contains(digit)))?;
        u8::try_from(
            digits
                .iter()
                .fold(0u16, |value, digit| value * 8 + u16::from(digit - b'0')),
        )
        .ok()
    }
    pub fn unescape(src: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let start = out.len();
        let mut at = 0;
        for _ in 0..src.len() {
            let run = find(&src[at..], b'\\', b'\\').unwrap_or(src.len() - at);
            out.extend_from_slice(&src[at..at + run]);
            at += run;
            if at == src.len() {
                break;
            }
            let Some(value) = octal(src.get(at + 1..at + 4)) else {
                out.truncate(start);
                return Err(Error::Malformed);
            };
            out.push(value);
            at += 4;
        }
        Ok(())
    }
    /// Each byte's value in the alphabet, 255 for none.
    const SEXTETS: [u8; 256] = {
        let mut table = [255u8; 256];
        let mut index = 0;
        while index < 64 {
            table[super::ALPHABET[index] as usize] = index as u8;
            index += 1;
        }
        table
    };
    fn sextet(byte: u8) -> Option<u32> {
        Some(SEXTETS[byte as usize])
            .filter(|value| *value < 64)
            .map(u32::from)
    }
    pub fn base64(src: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if !src.len().is_multiple_of(4) {
            return Err(Error::Malformed);
        }
        let start = out.len();
        let groups = src.len() / 4;
        for (index, group) in src.chunks(4).enumerate() {
            let padding = if index + 1 == groups {
                group.iter().rev().take_while(|b| **b == b'=').count()
            } else {
                0
            };
            let value = group[..4 - padding.min(2)]
                .iter()
                .enumerate()
                .try_fold(0u32, |value, (place, byte)| {
                    Some(value | sextet(*byte)? << (18 - 6 * place))
                });
            match value.filter(|_| padding <= 2) {
                Some(value) => out.extend_from_slice(&value.to_be_bytes()[1..4 - padding]),
                None => {
                    out.truncate(start);
                    return Err(Error::Malformed);
                }
            }
        }
        Ok(())
    }
}

#[cfg(target_arch = "x86_64")]
mod vector {
    use core::arch::x86_64::*;

    /// Bit i set when byte i of the 16 equals `a` or `b`.
    #[inline(always)]
    pub fn find(block: &[u8], a: u8, b: u8) -> u32 {
        // SAFETY: SSE2 is part of x86_64; `block` holds 16 bytes.
        unsafe {
            let bytes = _mm_loadu_si128(block.as_ptr().cast());
            let hits = _mm_or_si128(
                _mm_cmpeq_epi8(bytes, _mm_set1_epi8(a as i8)),
                _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b as i8)),
            );
            _mm_movemask_epi8(hits) as u32
        }
    }
    /// Copies 16 bytes and says where `byte` is among them.
    /// SAFETY: 16 bytes readable at `from`, writable at `to`.
    #[inline(always)]
    pub unsafe fn copy(from: *const u8, to: *mut u8, byte: u8) -> u32 {
        unsafe {
            let bytes = _mm_loadu_si128(from.cast());
            _mm_storeu_si128(to.cast(), bytes);
            _mm_movemask_epi8(_mm_cmpeq_epi8(bytes, _mm_set1_epi8(byte as i8))) as u32
        }
    }
    /// 16 base64 letters (no padding) as 12 bytes, written with 4 scratch bytes after; false when one is no letter.
    /// SAFETY: 16 bytes readable at `from`, 16 writable at `to`.
    #[inline(always)]
    pub unsafe fn base64(from: *const u8, to: *mut u8) -> bool {
        unsafe {
            let c = _mm_loadu_si128(from.cast());
            let within = |low: u8, high: u8| {
                _mm_and_si128(
                    _mm_cmpgt_epi8(c, _mm_set1_epi8(low as i8 - 1)),
                    _mm_cmplt_epi8(c, _mm_set1_epi8(high as i8 + 1)),
                )
            };
            // Each class adds its offset: A-Z -65, a-z -71, 0-9 +4, '+' +19, '/' +16.
            let classes = [
                (within(b'A', b'Z'), -65i8),
                (within(b'a', b'z'), -71),
                (within(b'0', b'9'), 4),
                (within(b'+', b'+'), 19),
                (within(b'/', b'/'), 16),
            ];
            let (mut valid, mut offset) = (_mm_setzero_si128(), _mm_setzero_si128());
            for (mask, add) in classes {
                valid = _mm_or_si128(valid, mask);
                offset = _mm_or_si128(offset, _mm_and_si128(mask, _mm_set1_epi8(add)));
            }
            if _mm_movemask_epi8(valid) != 0xffff {
                return false;
            }
            // Bytes a b c d per 32-bit lane (a lowest) -> a<<18 | b<<12 | c<<6 | d.
            let sextets = _mm_add_epi8(c, offset);
            let even = _mm_and_si128(sextets, _mm_set1_epi16(0x00ff));
            let pairs = _mm_or_si128(_mm_slli_epi16(even, 6), _mm_srli_epi16(sextets, 8));
            let words = _mm_or_si128(
                _mm_slli_epi32(_mm_and_si128(pairs, _mm_set1_epi32(0xffff)), 12),
                _mm_srli_epi32(pairs, 16),
            );
            let mut lanes = [0u32; 4];
            _mm_storeu_si128(lanes.as_mut_ptr().cast(), words);
            for (index, lane) in lanes.iter().enumerate() {
                to.add(index * 3)
                    .cast::<u32>()
                    .write_unaligned((lane << 8).swap_bytes());
            }
            true
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod vector {
    use core::arch::aarch64::*;

    /// Bit i set when byte i of the 16 equals `a` or `b`.
    #[inline(always)]
    pub fn find(block: &[u8], a: u8, b: u8) -> u32 {
        // SAFETY: NEON is part of aarch64; `block` holds 16 bytes.
        unsafe {
            let bytes = vld1q_u8(block.as_ptr());
            mask(vorrq_u8(
                vceqq_u8(bytes, vdupq_n_u8(a)),
                vceqq_u8(bytes, vdupq_n_u8(b)),
            ))
        }
    }
    /// 0xff/0x00 lanes as a 16-bit mask, bit i for lane i.
    #[inline(always)]
    unsafe fn mask(lanes: uint8x16_t) -> u32 {
        unsafe {
            let bits = vandq_u8(
                lanes,
                vld1q_u8([1u8, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128].as_ptr()),
            );
            u32::from(vaddv_u8(vget_low_u8(bits))) | u32::from(vaddv_u8(vget_high_u8(bits))) << 8
        }
    }
    /// SAFETY: 16 bytes readable at `from`, writable at `to`.
    #[inline(always)]
    pub unsafe fn copy(from: *const u8, to: *mut u8, byte: u8) -> u32 {
        unsafe {
            let bytes = vld1q_u8(from);
            vst1q_u8(to, bytes);
            mask(vceqq_u8(bytes, vdupq_n_u8(byte)))
        }
    }
    /// 16 base64 letters (no padding) as 12 bytes, written with 4 scratch bytes after; false when one is no letter.
    /// SAFETY: 16 bytes readable at `from`, 16 writable at `to`.
    #[inline(always)]
    pub unsafe fn base64(from: *const u8, to: *mut u8) -> bool {
        unsafe {
            let c = vld1q_u8(from);
            let within = |low: u8, high: u8| {
                vandq_u8(vcgeq_u8(c, vdupq_n_u8(low)), vcleq_u8(c, vdupq_n_u8(high)))
            };
            let classes = [
                (within(b'A', b'Z'), 191u8),
                (within(b'a', b'z'), 185),
                (within(b'0', b'9'), 4),
                (within(b'+', b'+'), 19),
                (within(b'/', b'/'), 16),
            ];
            let (mut valid, mut offset) = (vdupq_n_u8(0), vdupq_n_u8(0));
            for (lanes, add) in classes {
                valid = vorrq_u8(valid, lanes);
                offset = vorrq_u8(offset, vandq_u8(lanes, vdupq_n_u8(add)));
            }
            if vminvq_u8(valid) == 0 {
                return false;
            }
            let sextets = vreinterpretq_u32_u8(vaddq_u8(c, offset));
            let even = vandq_u32(sextets, vdupq_n_u32(0x00ff_00ff));
            let odd = vandq_u32(vshrq_n_u32(sextets, 8), vdupq_n_u32(0x00ff_00ff));
            let pairs = vorrq_u32(vshlq_n_u32(even, 6), odd);
            let words = vorrq_u32(
                vshlq_n_u32(vandq_u32(pairs, vdupq_n_u32(0xffff)), 12),
                vshrq_n_u32(pairs, 16),
            );
            let mut lanes = [0u32; 4];
            vst1q_u32(lanes.as_mut_ptr(), words);
            for (index, lane) in lanes.iter().enumerate() {
                to.add(index * 3)
                    .cast::<u32>()
                    .write_unaligned((lane << 8).swap_bytes());
            }
            true
        }
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod vector {
    pub fn find(block: &[u8], a: u8, b: u8) -> u32 {
        block
            .iter()
            .enumerate()
            .filter(|(_, x)| **x == a || **x == b)
            .fold(0, |m, (i, _)| m | 1 << i)
    }
    pub unsafe fn copy(from: *const u8, to: *mut u8, byte: u8) -> u32 {
        let block = unsafe { core::slice::from_raw_parts(from, 16) };
        unsafe { core::ptr::copy_nonoverlapping(from, to, 16) };
        find(block, byte, byte)
    }
    pub unsafe fn base64(from: *const u8, to: *mut u8) -> bool {
        let mut out = Vec::new();
        let ok = super::plain::base64(unsafe { core::slice::from_raw_parts(from, 16) }, &mut out)
            .is_ok();
        unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), to, out.len()) };
        ok
    }
}

#[cfg(test)]
#[path = "simd.test.rs"]
mod tests;
