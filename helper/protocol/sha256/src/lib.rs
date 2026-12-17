// SHA-256 (FIPS 180-4), shared by the definitions build and protocol runtime. Whole blocks use CPU SHA
// instructions when available; the portable implementation remains available for comparison.

/// A SHA-256 digest.
pub type Hash = [u8; 32];

const IV: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

/// Incremental SHA-256, retaining only the unfinished block. Clone saves an independent checkpoint;
/// finalization consumes the state.
#[derive(Clone)]
pub struct State {
    words: [u32; 8],
    tail: [u8; 64],
    length: u64,
    compress: fn(&mut [u32; 8], &[u8]),
}

impl State {
    /// Empty state using CPU SHA instructions when available.
    pub fn new() -> Self { Self::using(compress) }

    /// Empty state using the portable comparison path.
    pub fn plain() -> Self { Self::using(plain::compress) }

    fn using(compress: fn(&mut [u32; 8], &[u8])) -> Self {
        Self { words: IV, tail: [0; 64], length: 0, compress }
    }

    /// Append bytes in their original order; empty updates leave the digest unchanged.
    pub fn update(&mut self, mut bytes: &[u8]) {
        let used = (self.length % 64) as usize;
        self.length = self.length.checked_add(u64::try_from(bytes.len()).expect("SHA-256 length fits u64")).expect("SHA-256 length fits u64");
        if used > 0 {
            let count = bytes.len().min(64 - used);
            self.tail[used..used + count].copy_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if used + count < 64 { return }
            (self.compress)(&mut self.words, &self.tail);
        }
        let whole = bytes.len() / 64 * 64;
        (self.compress)(&mut self.words, &bytes[..whole]);
        self.tail[..bytes.len() - whole].copy_from_slice(&bytes[whole..]);
    }

    /// The digest of all appended bytes, with the standard SHA-256 padding.
    pub fn finish(self) -> Hash {
        let (tail, end) = tail(&self.tail[..(self.length % 64) as usize], self.length);
        let mut words = self.words;
        (self.compress)(&mut words, &tail[..end]);
        finish(words)
    }
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
    0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
    0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// `blocks` (whole 64-byte blocks) into `state`, by the CPU's instructions when it has them.
fn compress(state: &mut [u32; 8], blocks: &[u8]) {
    #[cfg(target_arch = "x86_64")]
    if x86::available() {
        // SAFETY: the features the function needs are there.
        return unsafe { x86::compress(state, blocks) };
    }
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("sha2") {
        // SAFETY: as above.
        return unsafe { arm::compress(state, blocks) };
    }
    plain::compress(state, blocks)
}

/// The SHA-256 of `data` (`compress`: how blocks go in).
fn digest(data: &[u8], compress: fn(&mut [u32; 8], &[u8])) -> Hash {
    let mut state = IV;
    let whole = data.len() / 64 * 64;
    compress(&mut state, &data[..whole]);
    let (tail, end) = tail(&data[whole..], u64::try_from(data.len()).expect("SHA-256 length fits u64"));
    compress(&mut state, &tail[..end]);
    finish(state)
}

fn tail(rest: &[u8], length: u64) -> ([u8; 128], usize) {
    // The rest, 0x80, zeros, the length in bits: one or two blocks.
    assert_eq!(rest.len() as u64, length % 64, "SHA-256 unfinished block matches byte count");
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let end = if rest.len() < 56 { 64 } else { 128 };
    tail[end - 8..end].copy_from_slice(&length.checked_mul(8).expect("SHA-256 bit length fits u64").to_be_bytes());
    (tail, end)
}

fn finish(state: [u32; 8]) -> Hash {
    let mut out = [0u8; 32];
    for (bytes, word) in out.chunks_exact_mut(4).zip(state) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// The SHA-256 of `data`.
pub fn hash(data: &[u8]) -> Hash {
    digest(data, compress)
}

/// Hash independent inputs in order. Output storage must have the same length as `data`.
/// Up to eight inputs use AVX2 together on x86 CPUs without SHA instructions when lane occupancy pays for it.
pub fn batch(data: &[&[u8]], out: &mut [Hash]) {
    assert_eq!(data.len(), out.len(), "SHA-256 batch has one output per input");
    #[cfg(target_arch = "x86_64")]
    let vector = !x86::available() && std::arch::is_x86_feature_detected!("avx2");
    for (data, out) in data.chunks(8).zip(out.chunks_mut(8)) {
        #[cfg(target_arch = "x86_64")]
        if vector {
            let (sum, max) = data.iter().map(|data| data.len()/64 + 1 + usize::from(data.len()%64 >= 56))
                .fold((0usize, 0usize), |(sum, max), blocks| (sum.saturating_add(blocks), max.max(blocks)));
            // Measurements put eight-lane vector cost near two scalar lanes. Avoid mostly idle lanes.
            if sum > max.saturating_mul(2) {
                let mut inputs = [&[][..]; 8];
                inputs[..data.len()].copy_from_slice(data);
                let mut hashes = [[0; 32]; 8];
                // SAFETY: AVX2 is available; missing inputs occupy independent empty lanes.
                unsafe { avx2::batch(&inputs, &mut hashes) };
                out.copy_from_slice(&hashes[..out.len()]);
                continue;
            }
        }
        for (data, out) in data.iter().zip(out) {
            *out = hash(data);
        }
    }
}

pub mod plain {
    use super::K;

    pub(super) fn compress(state: &mut [u32; 8], blocks: &[u8]) {
        for block in blocks.chunks_exact(64) {
            let mut w = [0u32; 64];
            for (index, word) in block.chunks_exact(4).enumerate() {
                w[index] = u32::from_be_bytes(word.try_into().unwrap());
            }
            for index in 16..64 {
                let (a, b) = (w[index - 15], w[index - 2]);
                let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3;
                let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10;
                w[index] = w[index - 16].wrapping_add(s0).wrapping_add(w[index - 7]).wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
            // Rotate the roles of the eight working words, rather than moving all eight every round.
            macro_rules! round {
                ($a:ident,$b:ident,$c:ident,$d:ident,$e:ident,$f:ident,$g:ident,$h:ident,$at:expr) => {{
                    let s1 = $e.rotate_right(6) ^ $e.rotate_right(11) ^ $e.rotate_right(25);
                    let choose = $g ^ ($e & ($f ^ $g));
                    let t1 = $h.wrapping_add(s1).wrapping_add(choose).wrapping_add(K[$at]).wrapping_add(w[$at]);
                    let s0 = $a.rotate_right(2) ^ $a.rotate_right(13) ^ $a.rotate_right(22);
                    let majority = ($a & $b) ^ ($c & ($a ^ $b));
                    $d = $d.wrapping_add(t1);
                    $h = t1.wrapping_add(s0).wrapping_add(majority);
                }};
            }
            for i in (0..64).step_by(8) {
                round!(a,b,c,d,e,f,g,h,i + 0);
                round!(h,a,b,c,d,e,f,g,i + 1);
                round!(g,h,a,b,c,d,e,f,i + 2);
                round!(f,g,h,a,b,c,d,e,i + 3);
                round!(e,f,g,h,a,b,c,d,i + 4);
                round!(d,e,f,g,h,a,b,c,i + 5);
                round!(c,d,e,f,g,h,a,b,i + 6);
                round!(b,c,d,e,f,g,h,a,i + 7);
            }
            let v = [a, b, c, d, e, f, g, h];
            for (each, add) in state.iter_mut().zip(v) {
                *each = each.wrapping_add(add);
            }
        }
    }

    /// The SHA-256 of `data` one round at a time.
    pub fn hash(data: &[u8]) -> super::Hash {
        super::digest(data, compress)
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::K;
    use std::arch::x86_64::*;

    pub fn available() -> bool {
        std::arch::is_x86_feature_detected!("sha") && std::arch::is_x86_feature_detected!("ssse3") && std::arch::is_x86_feature_detected!("sse4.1")
    }

    /// Intel's SHA extensions: the state as ABEF and CDGH, four rounds per two `sha256rnds2`, the schedule by
    /// `sha256msg1`/`sha256msg2`.
    #[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
    pub unsafe fn compress(state: &mut [u32; 8], blocks: &[u8]) {
        // SAFETY: loads and stores within `state`, `K` and each 64-byte block.
        unsafe {
            let swap = _mm_set_epi64x(0x0c0d0e0f08090a0b, 0x0405060700010203);
            let dcba = _mm_shuffle_epi32(_mm_loadu_si128(state.as_ptr().cast()), 0xB1);
            let efgh = _mm_shuffle_epi32(_mm_loadu_si128(state.as_ptr().add(4).cast()), 0x1B);
            let (mut abef, mut cdgh) = (_mm_alignr_epi8(dcba, efgh, 8), _mm_blend_epi16(efgh, dcba, 0xF0));
            for block in blocks.chunks_exact(64) {
                let (saved, more) = (abef, cdgh);
                let mut w = [0, 1, 2, 3].map(|at| _mm_shuffle_epi8(_mm_loadu_si128(block.as_ptr().add(16 * at).cast()), swap));
                for at in 0..16 {
                    let words = _mm_add_epi32(w[at % 4], _mm_loadu_si128(K.as_ptr().add(4 * at).cast()));
                    cdgh = _mm_sha256rnds2_epu32(cdgh, abef, words);
                    abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_shuffle_epi32(words, 0x0E));
                    if at < 12 {
                        let next = _mm_add_epi32(_mm_sha256msg1_epu32(w[at % 4], w[(at + 1) % 4]), _mm_alignr_epi8(w[(at + 3) % 4], w[(at + 2) % 4], 4));
                        w[at % 4] = _mm_sha256msg2_epu32(next, w[(at + 3) % 4]);
                    }
                }
                (abef, cdgh) = (_mm_add_epi32(abef, saved), _mm_add_epi32(cdgh, more));
            }
            let feba = _mm_shuffle_epi32(abef, 0x1B);
            let dchg = _mm_shuffle_epi32(cdgh, 0xB1);
            _mm_storeu_si128(state.as_mut_ptr().cast(), _mm_blend_epi16(feba, dchg, 0xF0));
            _mm_storeu_si128(state.as_mut_ptr().add(4).cast(), _mm_alignr_epi8(dchg, feba, 8));
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use super::{Hash, IV, K, finish, tail};
    use std::arch::x86_64::*;

    /// Each vector word contains the same SHA word from eight independent inputs.
    #[target_feature(enable = "avx2")]
    pub unsafe fn batch(data: &[&[u8]; 8], out: &mut [Hash; 8]) {
        // SAFETY: all vector loads/stores are within fixed eight-word arrays; input slices select full blocks.
        unsafe {
            macro_rules! r { ($x:expr, $n:expr) => { _mm256_or_si256(_mm256_srli_epi32($x, $n), _mm256_slli_epi32($x, 32-$n)) }; }
            let tails = data.map(|bytes| tail(&bytes[bytes.len() / 64 * 64..], u64::try_from(bytes.len()).expect("SHA-256 length fits u64")));
            let whole = data.map(|data| data.len() / 64);
            let count: [usize; 8] = std::array::from_fn(|i| whole[i] + tails[i].1 / 64);
            let mut state = IV.map(|word| _mm256_set1_epi32(word as i32));
            for at in 0..*count.iter().max().unwrap() {
                let blocks: [&[u8]; 8] = std::array::from_fn(|i| {
                    if at < whole[i] { &data[i][at*64..at*64+64] }
                    else if at < count[i] { &tails[i].0[(at-whole[i])*64..(at-whole[i])*64+64] }
                    else { &tails[i].0[..64] }
                });
                let mut w = [_mm256_setzero_si256(); 64];
                for (at, word) in w[..16].iter_mut().enumerate() {
                    let lanes = blocks.map(|block| u32::from_be_bytes(block[at*4..at*4+4].try_into().unwrap()));
                    *word = _mm256_loadu_si256(lanes.as_ptr().cast());
                }
                for i in 16..64 {
                    let (a, b) = (w[i-15], w[i-2]);
                    let s0 = _mm256_xor_si256(_mm256_xor_si256(r!(a, 7), r!(a, 18)), _mm256_srli_epi32(a, 3));
                    let s1 = _mm256_xor_si256(_mm256_xor_si256(r!(b, 17), r!(b, 19)), _mm256_srli_epi32(b, 10));
                    w[i] = _mm256_add_epi32(_mm256_add_epi32(w[i-16], s0), _mm256_add_epi32(w[i-7], s1));
                }
                let mut v = state;
                for i in 0..64 {
                    let s1 = _mm256_xor_si256(_mm256_xor_si256(r!(v[4], 6), r!(v[4], 11)), r!(v[4], 25));
                    let choose = _mm256_xor_si256(_mm256_and_si256(v[4], v[5]), _mm256_andnot_si256(v[4], v[6]));
                    let t1 = _mm256_add_epi32(_mm256_add_epi32(_mm256_add_epi32(v[7], s1), choose), _mm256_add_epi32(_mm256_set1_epi32(K[i] as i32), w[i]));
                    let s0 = _mm256_xor_si256(_mm256_xor_si256(r!(v[0], 2), r!(v[0], 13)), r!(v[0], 22));
                    let majority = _mm256_xor_si256(_mm256_xor_si256(_mm256_and_si256(v[0], v[1]), _mm256_and_si256(v[0], v[2])), _mm256_and_si256(v[1], v[2]));
                    v = [_mm256_add_epi32(t1, _mm256_add_epi32(s0, majority)), v[0], v[1], v[2], _mm256_add_epi32(v[3], t1), v[4], v[5], v[6]];
                }
                let active = count.map(|count| if at < count { -1i32 } else { 0 });
                let mask = _mm256_loadu_si256(active.as_ptr().cast());
                for (state, word) in state.iter_mut().zip(v) {
                    *state = _mm256_add_epi32(*state, _mm256_and_si256(word, mask));
                }
            }
            let mut words = [[0u32; 8]; 8];
            for (out, state) in words.iter_mut().zip(state) {
                _mm256_storeu_si256(out.as_mut_ptr().cast(), state);
            }
            for (i, out) in out.iter_mut().enumerate() {
                *out = finish(std::array::from_fn(|j| words[j][i]));
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod arm {
    use super::K;
    use std::arch::aarch64::*;

    /// The SHA2 extension: four rounds per `sha256h`/`sha256h2`, the schedule by `sha256su0`/`sha256su1`.
    #[target_feature(enable = "sha2")]
    pub unsafe fn compress(state: &mut [u32; 8], blocks: &[u8]) {
        // SAFETY: loads and stores within `state`, `K` and each 64-byte block.
        unsafe {
            let (mut abcd, mut efgh) = (vld1q_u32(state.as_ptr()), vld1q_u32(state.as_ptr().add(4)));
            for block in blocks.chunks_exact(64) {
                let (saved, more) = (abcd, efgh);
                let mut w = [0, 1, 2, 3].map(|at| vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(block.as_ptr().add(16 * at)))));
                for at in 0..16 {
                    let words = vaddq_u32(w[at % 4], vld1q_u32(K.as_ptr().add(4 * at)));
                    let before = abcd;
                    abcd = vsha256hq_u32(abcd, efgh, words);
                    efgh = vsha256h2q_u32(efgh, before, words);
                    if at < 12 {
                        w[at % 4] = vsha256su1q_u32(vsha256su0q_u32(w[at % 4], w[(at + 1) % 4]), w[(at + 2) % 4], w[(at + 3) % 4]);
                    }
                }
                (abcd, efgh) = (vaddq_u32(abcd, saved), vaddq_u32(efgh, more));
            }
            vst1q_u32(state.as_mut_ptr(), abcd);
            vst1q_u32(state.as_mut_ptr().add(4), efgh);
        }
    }
}
