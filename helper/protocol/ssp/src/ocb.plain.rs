//! OCB-ENCRYPT of RFC 7253 written as literally as the RFC states it: one block per cipher call, bit strings as byte
//! arrays, L_i recomputed by repeated doubling. It is the plain path the tests and the benchmark compare `Ocb` with;
//! it shares no code with it beyond the cipher.

use super::{Block, Cipher};

fn enc(cipher: &impl Cipher, x: Block) -> Block {
    let mut b = [x];
    cipher.encrypt(&mut b);
    b[0]
}

fn xor(a: Block, b: Block) -> Block {
    core::array::from_fn(|i| a[i] ^ b[i])
}

fn double(s: Block) -> Block {
    let mut d: Block = core::array::from_fn(|i| s[i] << 1 | s.get(i + 1).map_or(0, |n| n >> 7));
    d[15] ^= if s[0] & 0x80 != 0 { 0x87 } else { 0 };
    d
}

fn l(cipher: &impl Cipher, i: u32) -> Block {
    (0..i + 2).fold(enc(cipher, [0; 16]), |l, _| double(l))
}

fn pad(part: &[u8]) -> Block {
    core::array::from_fn(|i| if i < part.len() { part[i] } else if i == part.len() { 0x80 } else { 0 })
}

fn hash(cipher: &impl Cipher, a: &[u8]) -> Block {
    let (mut sum, mut offset) = ([0; 16], [0; 16]);
    let mut blocks = a.chunks_exact(16);
    for (i, block) in (1u32..).zip(&mut blocks) {
        offset = xor(offset, l(cipher, i.trailing_zeros()));
        sum = xor(sum, enc(cipher, xor(block.try_into().unwrap(), offset)));
    }
    let rest = blocks.remainder();
    if !rest.is_empty() {
        sum = xor(sum, enc(cipher, xor(pad(rest), xor(offset, enc(cipher, [0; 16])))));
    }
    sum
}

/// Ciphertext followed by the `tag`-byte tag.
pub fn seal(cipher: &impl Cipher, tag: usize, nonce: &[u8], a: &[u8], p: &[u8]) -> Vec<u8> {
    let mut n = [0u8; 16];
    n[16 - nonce.len()..].copy_from_slice(nonce);
    n[15 - nonce.len()] |= 1;
    n[0] |= ((tag * 8 % 128) << 1) as u8;
    let bottom = (n[15] & 63) as usize;
    n[15] &= 0xc0;
    let top = enc(cipher, n);
    let stretch: Vec<u8> = top.iter().copied().chain((0..8).map(|i| top[i] ^ top[i + 1])).collect();
    let bit = |i: usize| stretch[i / 8] >> (7 - i % 8) & 1;
    let mut offset: Block = core::array::from_fn(|i| (0..8).fold(0, |b, j| b << 1 | bit(bottom + 8 * i + j)));
    let mut checksum = [0u8; 16];
    let mut out = Vec::new();
    let mut blocks = p.chunks_exact(16);
    for (i, block) in (1u32..).zip(&mut blocks) {
        let block: Block = block.try_into().unwrap();
        offset = xor(offset, l(cipher, i.trailing_zeros()));
        out.extend(xor(offset, enc(cipher, xor(block, offset))));
        checksum = xor(checksum, block);
    }
    let rest = blocks.remainder();
    let star = enc(cipher, [0; 16]);
    let dollar = double(star);
    if !rest.is_empty() {
        offset = xor(offset, star);
        let pad_block = enc(cipher, offset);
        out.extend(rest.iter().zip(pad_block).map(|(x, y)| x ^ y));
        checksum = xor(checksum, pad(rest));
    }
    let full = xor(enc(cipher, xor(xor(checksum, offset), dollar)), hash(cipher, a));
    out.extend(&full[..tag]);
    out
}
