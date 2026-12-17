//! The session key and the keys of its epochs. Each client incarnation takes the next epoch and encrypts under
//! `derive(key, epoch)`, as AES-GCM-SIV derives a key per nonce (RFC 8452 section 4: the first 8 bytes of
//! AES_K(LE32(0) || N) and of AES_K(LE32(1) || N), N the epoch as 12 little-endian bytes). Sequence numbers then restart
//! at 0 under a fresh key, so no (key, nonce) pair repeats even when a client restarts and resumes.

use ssp::aes::{Aes128, Block, Cipher, Unsupported};
use ssp::ocb::Ocb;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key(pub Block);

/// AES counter-mode bytes for packet padding, under a key separate from datagram encryption and epoch derivation.
pub struct Padding { aes: Aes128, counter: u64 }

impl Padding {
    pub fn fill(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8 * 16) {
            let mut blocks = [[0u8; 16]; 8];
            for block in &mut blocks {
                block[..8].copy_from_slice(&self.counter.to_le_bytes());
                self.counter = self.counter.checked_add(1).expect("padding counter exhausted");
            }
            self.aes.encrypt(&mut blocks);
            for (to, from) in chunk.iter_mut().zip(blocks.iter().flatten()) { *to = *from }
        }
    }
}

impl Key {
    pub fn padding(&self, epoch: u64, role: ssp::transport::Role) -> Result<Padding, Unsupported> {
        // The domain differs from derive's LE32(0/1); each epoch and direction has its own counter stream.
        let mut block = *b"PAD\0\0\0\0\0\0\0\0\0\0\0\0\0";
        block[4..12].copy_from_slice(&epoch.to_le_bytes());
        block[12] = u8::from(role == ssp::transport::Role::Server);
        Aes128::new(&self.0)?.encrypt(std::slice::from_mut(&mut block));
        Ok(Padding { aes: Aes128::new(&block)?, counter: 0 })
    }
    /// The text form (32 hexadecimal digits).
    pub fn parse(text: &str) -> Option<Key> {
        let text = text.trim().as_bytes();
        if text.len() != 32 {
            return None;
        }
        let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        let mut key = [0u8; 16];
        for (i, pair) in text.chunks(2).enumerate() {
            key[i] = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Some(Key(key))
    }

    /// A fresh key from the system's randomness.
    pub fn random() -> std::io::Result<Key> {
        use std::io::Read;
        let mut key = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut key)?;
        Ok(Key(key))
    }

    pub fn derive(&self, epoch: u64) -> Result<Key, Unsupported> {
        let aes = Aes128::new(&self.0)?;
        let mut blocks = [[0u8; 16]; 2];
        for (i, block) in blocks.iter_mut().enumerate() {
            block[..4].copy_from_slice(&(i as u32).to_le_bytes());
            block[4..12].copy_from_slice(&epoch.to_le_bytes());
        }
        aes.encrypt(&mut blocks);
        let mut key = [0u8; 16];
        key[..8].copy_from_slice(&blocks[0][..8]);
        key[8..].copy_from_slice(&blocks[1][..8]);
        Ok(Key(key))
    }

    /// The AEAD of an epoch: AES-128-OCB, 16-byte tags.
    pub fn aead(&self, epoch: u64) -> Result<Ocb<Aes128>, Unsupported> {
        Ok(Ocb::new(Aes128::new(&self.derive(epoch)?.0)?, 16))
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

#[cfg(test)]
#[path = "key.test.rs"]
mod tests;
