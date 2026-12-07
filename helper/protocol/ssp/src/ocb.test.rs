use super::*;
use crate::aes::Aes128;
use crate::fixture::{Rng, hex, read, vectors};

#[path = "ocb.plain.rs"]
mod plain;

fn aes(key: &[u8]) -> Aes128 {
    Aes128::new(key.try_into().unwrap()).unwrap()
}

/// Ciphertext followed by the tag.
fn seal(ocb: &Ocb<Aes128>, nonce: &[u8], ad: &[u8], plain: &[u8]) -> Vec<u8> {
    let mut data = plain.to_vec();
    let tag = ocb.seal(nonce, ad, &mut data);
    data.extend(&tag[..ocb.tag()]);
    data
}

/// Every OCB vector of RFC 7253 Appendix A and of OpenSSL: sealing gives the ciphertext and tag, the plain path gives
/// the same, opening gives the plaintext back, and a flipped bit anywhere in ciphertext or tag fails to open (checked
/// for tags of 4 bytes or more: a shorter tag accepts a random forgery with probability 2^-8t, which hundreds of flips
/// would hit).
#[test]
fn vectors_match() {
    for file in ["fixtures/rfc7253.txt", "fixtures/openssl.txt"] {
        let text = read(file);
        for v in vectors(&text, "ocb") {
            let (key, nonce, tag, ad, data, sealed) = (hex(v[0]), hex(v[1]), v[2].parse().unwrap(), hex(v[3]), hex(v[4]), hex(v[5]));
            let ocb = Ocb::new(aes(&key), tag);
            assert_eq!(seal(&ocb, &nonce, &ad, &data), sealed, "{file} {v:?}");
            assert_eq!(plain::seal(&aes(&key), tag, &nonce, &ad, &data), sealed, "{file} {v:?}");
            let opened = |sealed: &[u8]| {
                let (c, t) = sealed.split_at(data.len());
                let mut out = c.to_vec();
                ocb.open(&nonce, &ad, &mut out, t).then_some(out)
            };
            assert_eq!(opened(&sealed), Some(data.clone()), "{file} {v:?}");
            for i in (0..sealed.len()).filter(|_| tag >= 4) {
                let mut bad = sealed.clone();
                bad[i] ^= 1 << (i % 8);
                assert_eq!(opened(&bad), None, "{file} {v:?} byte {i}");
            }
        }
    }
}

/// The iterative test of RFC 7253 Appendix A for each AES-128 tag length it lists.
#[test]
fn iterative() {
    let text = read("fixtures/rfc7253.txt");
    let vs: Vec<_> = vectors(&text, "iter").collect();
    assert_eq!(vs.len(), 3);
    for v in vs {
        let tag: usize = v[0].parse().unwrap();
        let mut key = [0u8; 16];
        key[15] = (tag * 8) as u8;
        let ocb = Ocb::new(aes(&key), tag);
        let nonce = |n: u64| [[0u8; 4].as_slice(), &n.to_be_bytes()].concat();
        let mut c = Vec::new();
        for i in 0..128u64 {
            let s = vec![0u8; i as usize];
            c.extend(seal(&ocb, &nonce(3 * i + 1), &s, &s));
            c.extend(seal(&ocb, &nonce(3 * i + 2), &[], &s));
            c.extend(seal(&ocb, &nonce(3 * i + 3), &s, &[]));
        }
        assert_eq!(seal(&ocb, &nonce(385), &c, &[]), hex(v[1]), "tag {tag}");
    }
}

/// Random keys, nonces of 0 to 15 bytes, every tag length, associated data and plaintexts of every length to 400
/// bytes (several batches): the batched implementation equals the plain one and opens what it sealed.
#[test]
fn matches_plain() {
    let mut rng = Rng(2);
    for len in 0..400 {
        let key = rng.bytes(16);
        let (nonce_len, tag, ad_len) = (rng.below(16) as usize, 1 + rng.below(16) as usize, rng.below(300) as usize);
        let (nonce, ad, data) = (rng.bytes(nonce_len), rng.bytes(ad_len), rng.bytes(len));
        let ocb = Ocb::new(aes(&key), tag);
        let sealed = seal(&ocb, &nonce, &ad, &data);
        assert_eq!(sealed, plain::seal(&aes(&key), tag, &nonce, &ad, &data), "len {len}");
        let (c, t) = sealed.split_at(len);
        let mut out = c.to_vec();
        assert!(ocb.open(&nonce, &ad, &mut out, t));
        assert_eq!(out, data);
    }
}
