//! OCB authenticated encryption (RFC 7253) over any 128-bit `Cipher`: nonces of 0 to 15 bytes, tags of 1 to 16
//! bytes, associated data. Works in place; whole blocks go to the cipher in batches so a hardware cipher keeps several
//! in flight. Blocks are handled as `u128` in native byte order (XOR does not care); only doubling and the nonce
//! stretch read them big-endian, as the RFC's bit strings.

use crate::aes::{Block, Cipher};

/// Blocks handed to the cipher per call.
const BATCH: usize = 8;

pub struct Ocb<C> {
    cipher: C,
    tag: usize,
    star: u128,
    dollar: u128,
    /// L_i for every i a message of up to 2^64 blocks can need (ntz(i) < 64).
    l: [u128; 64],
}

impl<C: Cipher> Ocb<C> {
    /// `tag`: tag length in bytes, 1 to 16.
    pub fn new(cipher: C, tag: usize) -> Self {
        assert!((1..=16).contains(&tag), "OCB tag length {tag}");
        let star = encipher(&cipher, 0);
        let dollar = double(star);
        let mut l = [double(dollar); 64];
        for i in 1..64 {
            l[i] = double(l[i - 1]);
        }
        Self { cipher, tag, star, dollar, l }
    }

    /// Tag length in bytes.
    pub fn tag(&self) -> usize {
        self.tag
    }

    /// Encrypts `data` in place; returns the tag block, whose first `tag()` bytes are the RFC's tag.
    pub fn seal(&self, nonce: &[u8], ad: &[u8], data: &mut [u8]) -> Block {
        let (mut offset, mut sum) = (self.offset(nonce), 0u128);
        let (blocks, rest) = data.as_chunks_mut::<16>();
        for (n, batch) in blocks.chunks_mut(BATCH).enumerate() {
            let mut offsets = [0u128; BATCH];
            for (j, block) in batch.iter_mut().enumerate() {
                offset ^= self.l[(n * BATCH + j + 1).trailing_zeros() as usize];
                offsets[j] = offset;
                sum ^= ne(block);
                *block = (ne(block) ^ offset).to_ne_bytes();
            }
            self.cipher.encrypt(batch);
            for (block, offset) in batch.iter_mut().zip(offsets) {
                *block = (ne(block) ^ offset).to_ne_bytes();
            }
        }
        if !rest.is_empty() {
            sum ^= ne(&padded(rest));
            offset ^= self.star;
            let pad = encipher(&self.cipher, offset).to_ne_bytes();
            rest.iter_mut().zip(pad).for_each(|(b, p)| *b ^= p);
        }
        (encipher(&self.cipher, sum ^ offset ^ self.dollar) ^ self.hash(ad)).to_ne_bytes()
    }

    /// Decrypts `data` in place and checks `tag` (constant time). On false, `data` holds garbage.
    pub fn open(&self, nonce: &[u8], ad: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
        let (mut offset, mut sum) = (self.offset(nonce), 0u128);
        let (blocks, rest) = data.as_chunks_mut::<16>();
        for (n, batch) in blocks.chunks_mut(BATCH).enumerate() {
            let mut offsets = [0u128; BATCH];
            for (j, block) in batch.iter_mut().enumerate() {
                offset ^= self.l[(n * BATCH + j + 1).trailing_zeros() as usize];
                offsets[j] = offset;
                *block = (ne(block) ^ offset).to_ne_bytes();
            }
            self.cipher.decrypt(batch);
            for (block, offset) in batch.iter_mut().zip(offsets) {
                *block = (ne(block) ^ offset).to_ne_bytes();
                sum ^= ne(block);
            }
        }
        if !rest.is_empty() {
            offset ^= self.star;
            let pad = encipher(&self.cipher, offset).to_ne_bytes();
            rest.iter_mut().zip(pad).for_each(|(b, p)| *b ^= p);
            sum ^= ne(&padded(rest));
        }
        let full = (encipher(&self.cipher, sum ^ offset ^ self.dollar) ^ self.hash(ad)).to_ne_bytes();
        tag.len() == self.tag && same(&full[..self.tag], tag)
    }

    /// HASH(K, A) of RFC 7253 4.1.
    fn hash(&self, ad: &[u8]) -> u128 {
        let (mut offset, mut sum) = (0u128, 0u128);
        let (blocks, rest) = ad.as_chunks::<16>();
        for (n, batch) in blocks.chunks(BATCH).enumerate() {
            let mut buf = [[0u8; 16]; BATCH];
            for (j, block) in batch.iter().enumerate() {
                offset ^= self.l[(n * BATCH + j + 1).trailing_zeros() as usize];
                buf[j] = (ne(block) ^ offset).to_ne_bytes();
            }
            self.cipher.encrypt(&mut buf[..batch.len()]);
            sum = buf[..batch.len()].iter().fold(sum, |s, b| s ^ ne(b));
        }
        if !rest.is_empty() {
            sum ^= encipher(&self.cipher, ne(&padded(rest)) ^ offset ^ self.star);
        }
        sum
    }

    /// Offset_0 from the nonce (RFC 7253 4.2: Nonce, bottom, Ktop, Stretch).
    fn offset(&self, nonce: &[u8]) -> u128 {
        assert!(nonce.len() <= 15, "OCB nonce of {} bytes", nonce.len());
        let mut n = [0u8; 16];
        n[16 - nonce.len()..].copy_from_slice(nonce);
        n[15 - nonce.len()] |= 1;
        n[0] |= ((self.tag * 8 % 128) << 1) as u8;
        let bottom = (n[15] & 63) as u32;
        n[15] &= 0xc0;
        self.cipher.encrypt(core::slice::from_mut(&mut n));
        let top = u128::from_be_bytes(n);
        let stretch = ((top >> 64) ^ (top >> 56)) as u64;
        let offset = if bottom == 0 { top } else { top << bottom | (stretch >> (64 - bottom)) as u128 };
        u128::from_ne_bytes(offset.to_be_bytes())
    }
}

fn ne(block: &Block) -> u128 {
    u128::from_ne_bytes(*block)
}

fn encipher(cipher: &impl Cipher, x: u128) -> u128 {
    let mut b = [x.to_ne_bytes()];
    cipher.encrypt(&mut b);
    ne(&b[0])
}

/// double() of RFC 7253 section 2: multiplication by x in GF(2^128).
fn double(x: u128) -> u128 {
    let v = u128::from_be_bytes(x.to_ne_bytes());
    u128::from_ne_bytes(((v << 1) ^ ((v >> 127) * 0x87)).to_be_bytes())
}

/// A final partial block followed by a 1 bit and zeros.
fn padded(rest: &[u8]) -> Block {
    let mut b = [0u8; 16];
    b[..rest.len()].copy_from_slice(rest);
    b[rest.len()] = 0x80;
    b
}

/// Equal contents, without an early exit on the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    core::hint::black_box(a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y))) == 0
}

#[cfg(test)]
#[path = "ocb.test.rs"]
mod tests;
