//! The byte-heavy steps, two ways: `plain` (the reference) and the vector path (`find`, `unescape`), which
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
}

#[cfg(test)]
#[path = "simd.test.rs"]
mod tests;
