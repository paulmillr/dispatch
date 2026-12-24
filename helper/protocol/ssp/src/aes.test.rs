use super::*;
use crate::fixture::{Rng, hex, read, vectors};

fn blocks(bytes: &[u8]) -> Vec<Block> {
    bytes.chunks(16).map(|c| c.try_into().unwrap()).collect()
}

/// Every `aes` vector (RFC 7253's L_* = E_K(0), OpenSSL's ECB): encryption gives the ciphertext, decryption gives the
/// plaintext back.
#[test]
fn vectors_match() {
    for file in ["fixtures/rfc7253.txt", "fixtures/openssl.txt"] {
        let text = read(file);
        for v in vectors(&text, "aes") {
            let aes = Aes128::new(&hex(v[0]).try_into().unwrap()).unwrap();
            let mut data = blocks(&hex(v[1]));
            aes.encrypt(&mut data);
            assert_eq!(data.concat(), hex(v[2]), "{file} {v:?}");
            aes.decrypt(&mut data);
            assert_eq!(data.concat(), hex(v[1]), "{file} {v:?}");
        }
    }
}

/// A batch gives what the same blocks give one at a time, for every batch size up to three full lane groups.
#[test]
fn batches_match_single_blocks() {
    let mut rng = Rng(1);
    let aes = Aes128::new(&rng.bytes(16).try_into().unwrap()).unwrap();
    for n in 0..3 * LANES + 2 {
        let plain = blocks(&rng.bytes(16 * n));
        let mut batch = plain.clone();
        aes.encrypt(&mut batch);
        let single: Vec<Block> = plain.iter().map(|b| {
            let mut one = [*b];
            aes.encrypt(&mut one);
            one[0]
        }).collect();
        assert_eq!(batch, single);
        aes.decrypt(&mut batch);
        assert_eq!(batch, plain);
    }
}
