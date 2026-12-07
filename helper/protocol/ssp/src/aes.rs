//! AES-128 on the CPU's AES instructions (AES-NI on x86-64, the ARMv8 AES extension on aarch64), behind `Cipher`.
//! There is no software fallback: a table-based AES leaks its key through cache timing, so without the instructions
//! `Aes128::new` fails. The key schedule runs on the same instructions (SubWord is one AES round on a word repeated in
//! every column), so no step anywhere looks up a table by a secret index.

/// One 16-byte block.
pub type Block = [u8; 16];

/// A 128-bit block cipher. Batches let an implementation keep several blocks in flight; the mode code above it only
/// sees this interface.
pub trait Cipher {
    fn encrypt(&self, blocks: &mut [Block]);
    fn decrypt(&self, blocks: &mut [Block]);
}

/// The CPU has no AES instructions (or the architecture has no implementation here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported;

/// Expanded AES-128 key: encryption round keys and the equivalent inverse cipher's round keys (FIPS-197 5.3.5).
#[derive(Clone)]
pub struct Aes128 {
    enc: [Block; 11],
    dec: [Block; 11],
}

impl Aes128 {
    pub fn new(key: &Block) -> Result<Self, Unsupported> {
        if !hw::available() {
            return Err(Unsupported);
        }
        // FIPS-197 5.2 on little-endian words (byte 0 of a word is its low byte, so RotWord is a right rotation).
        let mut w = [0u32; 44];
        for (i, word) in key.chunks_exact(4).enumerate() {
            w[i] = u32::from_le_bytes(word.try_into().unwrap());
        }
        let mut rcon = 1u32;
        for i in 4..44 {
            let mut t = w[i - 1];
            if i % 4 == 0 {
                // Safety: `available` said the instructions exist.
                t = unsafe { hw::sub_word(t) }.rotate_right(8) ^ rcon;
                rcon = (rcon << 1) ^ ((rcon >> 7) * 0x11b);
            }
            w[i] = w[i - 4] ^ t;
        }
        let mut enc = [[0u8; 16]; 11];
        for (r, key) in enc.iter_mut().enumerate() {
            for (c, word) in key.chunks_exact_mut(4).enumerate() {
                word.copy_from_slice(&w[4 * r + c].to_le_bytes());
            }
        }
        let mut dec = [[0u8; 16]; 11];
        for (r, key) in dec.iter_mut().enumerate() {
            *key = enc[10 - r];
            if r % 10 != 0 {
                // Safety: as above.
                *key = unsafe { hw::inv_mix(key) };
            }
        }
        Ok(Self { enc, dec })
    }
}

impl Cipher for Aes128 {
    fn encrypt(&self, blocks: &mut [Block]) {
        // Safety: an `Aes128` only exists after `available` returned true.
        unsafe { hw::encrypt(&self.enc, blocks) }
    }

    fn decrypt(&self, blocks: &mut [Block]) {
        // Safety: as above.
        unsafe { hw::decrypt(&self.dec, blocks) }
    }
}

/// Blocks per batch: enough independent rounds to hide the AES instruction latency on current cores.
const LANES: usize = 8;

#[cfg(target_arch = "x86_64")]
mod hw {
    use super::{Block, LANES};
    use core::arch::x86_64::*;

    pub fn available() -> bool {
        std::is_x86_feature_detected!("aes")
    }

    #[target_feature(enable = "aes")]
    pub fn sub_word(w: u32) -> u32 {
        _mm_cvtsi128_si32(_mm_aesenclast_si128(_mm_set1_epi32(w as i32), _mm_setzero_si128())) as u32
    }

    #[target_feature(enable = "aes")]
    pub fn inv_mix(key: &Block) -> Block {
        store(_mm_aesimc_si128(load(key)))
    }

    #[target_feature(enable = "aes")]
    pub fn encrypt(keys: &[Block; 11], blocks: &mut [Block]) {
        let k = keys.each_ref().map(load);
        let (chunks, rest) = blocks.as_chunks_mut::<LANES>();
        for chunk in chunks {
            enc(&k, chunk);
        }
        for block in rest.as_chunks_mut::<1>().0 {
            enc(&k, block);
        }
    }

    #[target_feature(enable = "aes")]
    pub fn decrypt(keys: &[Block; 11], blocks: &mut [Block]) {
        let k = keys.each_ref().map(load);
        let (chunks, rest) = blocks.as_chunks_mut::<LANES>();
        for chunk in chunks {
            dec(&k, chunk);
        }
        for block in rest.as_chunks_mut::<1>().0 {
            dec(&k, block);
        }
    }

    #[target_feature(enable = "aes")]
    #[inline]
    fn enc<const N: usize>(k: &[__m128i; 11], blocks: &mut [Block; N]) {
        let mut s = blocks.map(|b| _mm_xor_si128(load(&b), k[0]));
        for key in &k[1..10] {
            for x in &mut s {
                *x = _mm_aesenc_si128(*x, *key);
            }
        }
        for (b, x) in blocks.iter_mut().zip(s) {
            *b = store(_mm_aesenclast_si128(x, k[10]));
        }
    }

    #[target_feature(enable = "aes")]
    #[inline]
    fn dec<const N: usize>(k: &[__m128i; 11], blocks: &mut [Block; N]) {
        let mut s = blocks.map(|b| _mm_xor_si128(load(&b), k[0]));
        for key in &k[1..10] {
            for x in &mut s {
                *x = _mm_aesdec_si128(*x, *key);
            }
        }
        for (b, x) in blocks.iter_mut().zip(s) {
            *b = store(_mm_aesdeclast_si128(x, k[10]));
        }
    }

    #[inline(always)]
    fn load(b: &Block) -> __m128i {
        // Safety: 16 readable bytes, unaligned load.
        unsafe { _mm_loadu_si128(b.as_ptr().cast()) }
    }

    #[inline(always)]
    fn store(x: __m128i) -> Block {
        let mut b = [0u8; 16];
        // Safety: 16 writable bytes, unaligned store.
        unsafe { _mm_storeu_si128(b.as_mut_ptr().cast(), x) };
        b
    }
}

#[cfg(target_arch = "aarch64")]
mod hw {
    use super::{Block, LANES};
    use core::arch::aarch64::*;

    pub fn available() -> bool {
        std::arch::is_aarch64_feature_detected!("aes")
    }

    #[target_feature(enable = "aes")]
    pub fn sub_word(w: u32) -> u32 {
        vgetq_lane_u32::<0>(vreinterpretq_u32_u8(vaeseq_u8(vreinterpretq_u8_u32(vdupq_n_u32(w)), vdupq_n_u8(0))))
    }

    #[target_feature(enable = "aes")]
    pub fn inv_mix(key: &Block) -> Block {
        store(vaesimcq_u8(load(key)))
    }

    #[target_feature(enable = "aes")]
    pub fn encrypt(keys: &[Block; 11], blocks: &mut [Block]) {
        let k = keys.each_ref().map(load);
        let (chunks, rest) = blocks.as_chunks_mut::<LANES>();
        for chunk in chunks {
            enc(&k, chunk);
        }
        for block in rest.as_chunks_mut::<1>().0 {
            enc(&k, block);
        }
    }

    #[target_feature(enable = "aes")]
    pub fn decrypt(keys: &[Block; 11], blocks: &mut [Block]) {
        let k = keys.each_ref().map(load);
        let (chunks, rest) = blocks.as_chunks_mut::<LANES>();
        for chunk in chunks {
            dec(&k, chunk);
        }
        for block in rest.as_chunks_mut::<1>().0 {
            dec(&k, block);
        }
    }

    // AESE is AddRoundKey + SubBytes + ShiftRows, so the round key comes first and the last one is a plain XOR.
    #[target_feature(enable = "aes")]
    #[inline]
    fn enc<const N: usize>(k: &[uint8x16_t; 11], blocks: &mut [Block; N]) {
        let mut s = blocks.map(|b| load(&b));
        for key in &k[..9] {
            for x in &mut s {
                *x = vaesmcq_u8(vaeseq_u8(*x, *key));
            }
        }
        for (b, x) in blocks.iter_mut().zip(s) {
            *b = store(veorq_u8(vaeseq_u8(x, k[9]), k[10]));
        }
    }

    #[target_feature(enable = "aes")]
    #[inline]
    fn dec<const N: usize>(k: &[uint8x16_t; 11], blocks: &mut [Block; N]) {
        let mut s = blocks.map(|b| load(&b));
        for key in &k[..9] {
            for x in &mut s {
                *x = vaesimcq_u8(vaesdq_u8(*x, *key));
            }
        }
        for (b, x) in blocks.iter_mut().zip(s) {
            *b = store(veorq_u8(vaesdq_u8(x, k[9]), k[10]));
        }
    }

    #[inline(always)]
    fn load(b: &Block) -> uint8x16_t {
        // Safety: 16 readable bytes.
        unsafe { vld1q_u8(b.as_ptr()) }
    }

    #[inline(always)]
    fn store(x: uint8x16_t) -> Block {
        let mut b = [0u8; 16];
        // Safety: 16 writable bytes.
        unsafe { vst1q_u8(b.as_mut_ptr(), x) };
        b
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod hw {
    use super::Block;

    pub fn available() -> bool {
        false
    }

    pub unsafe fn sub_word(_: u32) -> u32 {
        unreachable!()
    }

    pub unsafe fn inv_mix(_: &Block) -> Block {
        unreachable!()
    }

    pub unsafe fn encrypt(_: &[Block; 11], _: &mut [Block]) {
        unreachable!()
    }

    pub unsafe fn decrypt(_: &[Block; 11], _: &mut [Block]) {
        unreachable!()
    }
}

#[cfg(test)]
#[path = "aes.test.rs"]
mod tests;
