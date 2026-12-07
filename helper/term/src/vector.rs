//! The loops over bytes and cells that the time goes to (and kitty graphics payloads' strings), a vector at a time: SSE2 on x86-64, NEON on aarch64 (both
//! always present, so nothing is detected at run time). The compiler does not vectorize them itself at Dispatch's
//! release setting (`opt-level = "s"`). `plain` has the same loops one item at a time (other targets, and the tests
//! compare the two on every input). A cell is two words: its text, then its attr and width (cell.rs `words`).

/// How many bytes at the start of `bytes` are printable ASCII (0x20..=0x7F).
#[inline]
pub fn ascii(bytes: &[u8]) -> usize {
    let mut at = 0;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: each load reads 16 bytes inside `bytes`.
    unsafe {
        use std::arch::x86_64::*;
        while at + 16 <= bytes.len() {
            let v = _mm_loadu_si128(bytes.as_ptr().add(at).cast());
            // As signed bytes, printable ASCII is exactly what is above 0x1F (0x80 and up are negative).
            let good = _mm_movemask_epi8(_mm_cmpgt_epi8(v, _mm_set1_epi8(0x1F))) as u32;
            if good != 0xFFFF {
                return at + (!good).trailing_zeros() as usize;
            }
            at += 16;
        }
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: each load reads 16 bytes inside `bytes`.
    unsafe {
        use std::arch::aarch64::*;
        while at + 16 <= bytes.len() {
            let v = vreinterpretq_s8_u8(vld1q_u8(bytes.as_ptr().add(at)));
            if vminvq_u8(vcgtq_s8(v, vdupq_n_s8(0x1F))) == 0 {
                break;
            }
            at += 16;
        }
    }
    at + plain::ascii(&bytes[at..])
}

/// How many bytes at the start of `bytes` are not C0 controls (0x20 and up).
#[inline]
pub fn text(bytes: &[u8]) -> usize {
    let mut at = 0;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: each load reads 16 bytes inside `bytes`.
    unsafe {
        use std::arch::x86_64::*;
        while at + 16 <= bytes.len() {
            let v = _mm_loadu_si128(bytes.as_ptr().add(at).cast());
            let good = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_max_epu8(v, _mm_set1_epi8(0x20)), v)) as u32;
            if good != 0xFFFF {
                return at + (!good).trailing_zeros() as usize;
            }
            at += 16;
        }
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: each load reads 16 bytes inside `bytes`.
    unsafe {
        use std::arch::aarch64::*;
        while at + 16 <= bytes.len() {
            if vminvq_u8(vcgeq_u8(vld1q_u8(bytes.as_ptr().add(at)), vdupq_n_u8(0x20))) == 0 {
                break;
            }
            at += 16;
        }
    }
    at + plain::text(&bytes[at..])
}

/// How many bytes at the start of `bytes` an SOS, PM or APC string takes as they are: not CAN, SUB or ESC (they end it)
/// and below 0x80 (C1 controls act; Ghostty's table drops the rest).
#[inline]
pub fn string(bytes: &[u8]) -> usize {
    let mut at = 0;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: each load reads 16 bytes inside `bytes`.
    unsafe {
        use std::arch::x86_64::*;
        while at + 16 <= bytes.len() {
            let v = _mm_loadu_si128(bytes.as_ptr().add(at).cast());
            let is = |byte: i8| _mm_cmpeq_epi8(v, _mm_set1_epi8(byte));
            let ends = (_mm_movemask_epi8(_mm_or_si128(_mm_or_si128(is(0x18), is(0x1A)), is(0x1B))) | _mm_movemask_epi8(v)) as u32;
            if ends != 0 {
                return at + ends.trailing_zeros() as usize;
            }
            at += 16;
        }
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: each load reads 16 bytes inside `bytes`.
    unsafe {
        use std::arch::aarch64::*;
        while at + 16 <= bytes.len() {
            let v = vld1q_u8(bytes.as_ptr().add(at));
            let is = |byte: u8| vceqq_u8(v, vdupq_n_u8(byte));
            if vmaxvq_u8(vorrq_u8(vorrq_u8(is(0x18), is(0x1A)), vorrq_u8(is(0x1B), vcgeq_u8(v, vdupq_n_u8(0x80))))) != 0 {
                break;
            }
            at += 16;
        }
    }
    at + plain::string(&bytes[at..])
}

/// Whether any word of `words` has a bit of `mask` set (two masks: one for each word of a cell).
#[inline]
pub fn any(words: &[[u32; 2]], mask: [u32; 2]) -> bool {
    let mut at = 0;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: each load reads two cells inside `words`.
    unsafe {
        use std::arch::x86_64::*;
        let (mut acc, mut more) = (_mm_setzero_si128(), _mm_setzero_si128());
        let load = |at: usize| _mm_loadu_si128(words.as_ptr().add(at).cast());
        // Two chains of ORs, eight cells a turn.
        while at + 8 <= words.len() {
            acc = _mm_or_si128(acc, _mm_or_si128(load(at), load(at + 2)));
            more = _mm_or_si128(more, _mm_or_si128(load(at + 4), load(at + 6)));
            at += 8;
        }
        while at + 2 <= words.len() {
            acc = _mm_or_si128(acc, load(at));
            at += 2;
        }
        acc = _mm_or_si128(acc, more);
        let mask = _mm_set_epi32(mask[1] as i32, mask[0] as i32, mask[1] as i32, mask[0] as i32);
        if _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_and_si128(acc, mask), _mm_setzero_si128())) != 0xFFFF {
            return true;
        }
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: each load reads two cells inside `words`.
    unsafe {
        use std::arch::aarch64::*;
        let mut acc = vdupq_n_u32(0);
        while at + 2 <= words.len() {
            acc = vorrq_u32(acc, vld1q_u32(words.as_ptr().add(at).cast()));
            at += 2;
        }
        let mask = vld1q_u32([mask[0], mask[1], mask[0], mask[1]].as_ptr());
        if vmaxvq_u32(vandq_u32(acc, mask)) != 0 {
            return true;
        }
    }
    plain::any(&words[at..], mask)
}

/// Each word pair of `words` made (a byte of `bytes`, `rest`): ASCII written into cells.
#[inline]
pub fn fill(words: &mut [[u32; 2]], bytes: &[u8], rest: u32) {
    let count = words.len().min(bytes.len());
    let (words, bytes) = (&mut words[..count], &bytes[..count]);
    let mut at = 0;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: each load reads 16 bytes inside `bytes`, each store writes two cells inside `words`.
    unsafe {
        use std::arch::x86_64::*;
        let (zero, rest) = (_mm_setzero_si128(), _mm_set1_epi32(rest as i32));
        // Four code points (each byte widened to 32 bits) into four cells.
        let four = |out: *mut __m128i, text: __m128i| {
            _mm_storeu_si128(out, _mm_unpacklo_epi32(text, rest));
            _mm_storeu_si128(out.add(1), _mm_unpackhi_epi32(text, rest));
        };
        while at + 16 <= bytes.len() {
            let v = _mm_loadu_si128(bytes.as_ptr().add(at).cast());
            let out = words.as_mut_ptr().add(at).cast::<__m128i>();
            let (low, high) = (_mm_unpacklo_epi8(v, zero), _mm_unpackhi_epi8(v, zero));
            four(out, _mm_unpacklo_epi16(low, zero));
            four(out.add(2), _mm_unpackhi_epi16(low, zero));
            four(out.add(4), _mm_unpacklo_epi16(high, zero));
            four(out.add(6), _mm_unpackhi_epi16(high, zero));
            at += 16;
        }
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: each load reads 16 bytes inside `bytes`, each store writes four cells inside `words`.
    unsafe {
        use std::arch::aarch64::*;
        let rest = vdupq_n_u32(rest);
        while at + 16 <= bytes.len() {
            let v = vld1q_u8(bytes.as_ptr().add(at));
            let out = words.as_mut_ptr().add(at).cast::<u32>();
            let (low, high) = (vmovl_u8(vget_low_u8(v)), vmovl_u8(vget_high_u8(v)));
            vst2q_u32(out, uint32x4x2_t(vmovl_u16(vget_low_u16(low)), rest));
            vst2q_u32(out.add(8), uint32x4x2_t(vmovl_u16(vget_high_u16(low)), rest));
            vst2q_u32(out.add(16), uint32x4x2_t(vmovl_u16(vget_low_u16(high)), rest));
            vst2q_u32(out.add(24), uint32x4x2_t(vmovl_u16(vget_high_u16(high)), rest));
            at += 16;
        }
    }
    plain::fill(&mut words[at..], &bytes[at..], rest);
}

/// The same, an item at a time.
pub mod plain {
    pub fn ascii(bytes: &[u8]) -> usize {
        bytes.iter().position(|byte| !(0x20..0x80).contains(byte)).unwrap_or(bytes.len())
    }

    pub fn text(bytes: &[u8]) -> usize {
        bytes.iter().position(|byte| *byte < 0x20).unwrap_or(bytes.len())
    }

    pub fn string(bytes: &[u8]) -> usize {
        bytes.iter().position(|byte| matches!(byte, 0x18 | 0x1A | 0x1B) || *byte >= 0x80).unwrap_or(bytes.len())
    }

    pub fn any(words: &[[u32; 2]], mask: [u32; 2]) -> bool {
        words.iter().any(|word| word[0] & mask[0] != 0 || word[1] & mask[1] != 0)
    }

    pub fn fill(words: &mut [[u32; 2]], bytes: &[u8], rest: u32) {
        for (word, byte) in words.iter_mut().zip(bytes) {
            *word = [u32::from(*byte), rest];
        }
    }
}

#[cfg(test)]
#[path = "vector.test.rs"]
mod tests;
