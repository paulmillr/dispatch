//! The public key of an Ed25519 seed (RFC 8032, 5.1.5): what key inspection shows for a key the app made, and the
//! public half of the key file the engine reads at each login. The phone asks CryptoKit (`platform.rs`); everywhere
//! else has no engine and no system library for it (the helper's tests and replay on a Mac or Linux), so the curve is
//! written out here, and is not part of the phone's build. No signing, no verifying: SSH's are the engine's.
//!
//! Written from RFC 8032 and FIPS 180-4, not ported. Every step takes the same time whatever the seed (no branch and
//! no table index depends on it) and the copies of the seed made on the way are wiped.

/// The public key of `seed`. None: CryptoKit refused it (the phone only).
pub(crate) fn public(seed: &[u8; 32]) -> Option<[u8; 32]> {
    #[cfg(target_os = "ios")]
    { super::platform::ed25519_public(seed) }
    #[cfg(not(target_os = "ios"))]
    { Some(curve::public(seed)) }
}

#[cfg(not(target_os = "ios"))]
mod curve {
    use crate::transport::zero;

    /// SHA-512 (FIPS 180-4, 6.4). The constants are the first 64 bits of the fractional parts of the square roots (the
    /// start) and cube roots (each round) of the first primes.
    pub(super) fn sha512(message: &[u8]) -> [u8; 64] {
        const ROUND: [u64; 80] = [
            0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
            0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
            0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
            0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
            0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
            0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
            0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
            0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
            0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
            0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
            0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
            0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
            0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
            0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
            0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
            0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
            0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
            0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
            0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
            0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
        ];
        let mut state: [u64; 8] = [0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
                                   0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179];
        // The message, a 1 bit, zeros, and its length in bits, to a whole number of 128-byte blocks.
        let mut padded = Vec::with_capacity(message.len() + 144);
        padded.extend_from_slice(message);
        padded.push(0x80);
        while padded.len() % 128 != 112 { padded.push(0); }
        padded.extend_from_slice(&(message.len() as u128 * 8).to_be_bytes());
        let mut words = [0u64; 80];
        for block in padded.chunks_exact(128) {
            for (word, bytes) in words.iter_mut().zip(block.chunks_exact(8)) { *word = u64::from_be_bytes(bytes.try_into().unwrap()); }
            for index in 16..80 {
                let (early, late) = (words[index - 15], words[index - 2]);
                let small0 = early.rotate_right(1) ^ early.rotate_right(8) ^ (early >> 7);
                let small1 = late.rotate_right(19) ^ late.rotate_right(61) ^ (late >> 6);
                words[index] = words[index - 16].wrapping_add(small0).wrapping_add(words[index - 7]).wrapping_add(small1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
            for index in 0..80 {
                let big1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
                let choose = (e & f) ^ (!e & g);
                let first = h.wrapping_add(big1).wrapping_add(choose).wrapping_add(ROUND[index]).wrapping_add(words[index]);
                let big0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
                let majority = (a & b) ^ (a & c) ^ (b & c);
                (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(first), c, b, a, first.wrapping_add(big0.wrapping_add(majority)));
            }
            for (value, add) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) { *value = value.wrapping_add(add); }
        }
        zero(&mut padded);
        for word in words.iter_mut() { unsafe { std::ptr::write_volatile(word, 0) } }
        let mut out = [0; 64];
        for (bytes, value) in out.chunks_exact_mut(8).zip(state) { bytes.copy_from_slice(&value.to_be_bytes()); }
        for value in state.iter_mut() { unsafe { std::ptr::write_volatile(value, 0) } }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        out
    }

    const MASK: u64 = (1 << 51) - 1;

    /// A number modulo 2^255 - 19, as five 51-bit limbs, least significant first. Every operation returns limbs below
    /// 2^51 + 2^6, so sums of two never overflow and products of two fit `u128`.
    #[derive(Clone, Copy)]
    struct Field([u64; 5]);

    impl Field {
        const ZERO: Field = Field([0; 5]);
        const ONE: Field = Field([1, 0, 0, 0, 0]);

        /// A small number.
        const fn small(value: u64) -> Field { Field([value, 0, 0, 0, 0]) }

        /// 255 bits, least significant byte first (the top bit of the last byte is not part of the number).
        fn decode(bytes: &[u8; 32]) -> Field {
            let (mut limbs, mut index, mut bits, mut pending) = ([0u64; 5], 0, 0u32, 0u128);
            for byte in bytes {
                pending |= u128::from(*byte) << bits;
                bits += 8;
                if bits >= 51 && index < 5 {
                    limbs[index] = pending as u64 & MASK;
                    (pending, bits, index) = (pending >> 51, bits - 51, index + 1);
                }
            }
            Field(limbs)
        }

        /// The number below 2^255 - 19, least significant byte first.
        fn encode(self) -> [u8; 32] {
            let mut limbs = self.0;
            // Whether the value (below 2^255 + 2^204) reaches 2^255 - 19: the carry out of the value plus 19.
            let mut over = (limbs[0] + 19) >> 51;
            for limb in &limbs[1..] { over = (limb + over) >> 51; }
            // Then the value minus 2^255 - 19: plus 19, without the bit 255 the carries reach.
            limbs[0] += 19 * over;
            let mut carry = 0;
            for limb in limbs.iter_mut() { *limb += carry; carry = *limb >> 51; *limb &= MASK; }
            let (mut out, mut index, mut bits, mut pending) = ([0u8; 32], 0, 0u32, 0u128);
            for limb in limbs {
                pending |= u128::from(limb) << bits;
                bits += 51;
                while bits >= 8 { out[index] = pending as u8; (pending, bits, index) = (pending >> 8, bits - 8, index + 1); }
            }
            out[31] = pending as u8;
            out
        }

        /// Limbs below 2^63 brought below 2^51 + 2^6: what overflows the top limb comes back at the bottom times 19
        /// (2^255 is 19 modulo 2^255 - 19).
        fn carried(mut limbs: [u64; 5]) -> Field {
            for _ in 0..2 {
                let mut carry = 0;
                for limb in limbs.iter_mut() { *limb += carry; carry = *limb >> 51; *limb &= MASK; }
                limbs[0] += 19 * carry;
            }
            Field(limbs)
        }

        fn add(self, other: Field) -> Field {
            Field::carried(std::array::from_fn(|index| self.0[index] + other.0[index]))
        }

        /// Minus `other`, plus twice the modulus first so no limb goes below zero.
        fn sub(self, other: Field) -> Field {
            const TWICE: [u64; 5] = [(1 << 52) - 38, (1 << 52) - 2, (1 << 52) - 2, (1 << 52) - 2, (1 << 52) - 2];
            Field::carried(std::array::from_fn(|index| self.0[index] + TWICE[index] - other.0[index]))
        }

        fn mul(self, other: Field) -> Field {
            let [a0, a1, a2, a3, a4] = self.0.map(u128::from);
            let [b0, b1, b2, b3, b4] = other.0.map(u128::from);
            // Limb products that land at 2^255 or above wrap to the bottom times 19.
            let mut wide = [
                a0 * b0 + 19 * (a1 * b4 + a2 * b3 + a3 * b2 + a4 * b1),
                a0 * b1 + a1 * b0 + 19 * (a2 * b4 + a3 * b3 + a4 * b2),
                a0 * b2 + a1 * b1 + a2 * b0 + 19 * (a3 * b4 + a4 * b3),
                a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + 19 * (a4 * b4),
                a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0,
            ];
            let mut carry = 0;
            for limb in wide.iter_mut() { *limb += carry; carry = *limb >> 51; *limb &= u128::from(MASK); }
            wide[0] += 19 * carry;
            wide[1] += wide[0] >> 51;
            wide[0] &= u128::from(MASK);
            Field::carried(wide.map(|limb| limb as u64))
        }

        /// 1 / self: self to the power 2^255 - 21 (Fermat). The exponent is public: every bit is 1 but bits 2 and 4.
        fn invert(self) -> Field {
            let mut result = Field::ONE;
            for bit in (0..255).rev() {
                result = result.mul(result);
                if bit != 2 && bit != 4 { result = result.mul(self); }
            }
            result
        }

        /// `yes` when `bit` is 1, `no` when it is 0, without a branch.
        fn choose(bit: u64, yes: Field, no: Field) -> Field {
            let mask = 0u64.wrapping_sub(bit);
            Field(std::array::from_fn(|index| (yes.0[index] & mask) | (no.0[index] & !mask)))
        }
    }

    /// A point of edwards25519 in extended coordinates (x = X/Z, y = Y/Z, T = XY/Z).
    #[derive(Clone, Copy)]
    struct Point { x: Field, y: Field, z: Field, t: Field }

    impl Point {
        /// The sum, by the formula of RFC 8032, 5.1.4, which holds for every pair of points (equal ones too).
        fn add(&self, other: &Point, twice_d: Field) -> Point {
            let a = self.y.sub(self.x).mul(other.y.sub(other.x));
            let b = self.y.add(self.x).mul(other.y.add(other.x));
            let c = self.t.mul(twice_d).mul(other.t);
            let d = self.z.add(self.z).mul(other.z);
            let (e, f, g, h) = (b.sub(a), d.sub(c), d.add(c), b.add(a));
            Point { x: e.mul(f), y: g.mul(h), z: f.mul(g), t: e.mul(h) }
        }
    }

    /// RFC 8032, 5.1.5: hash the seed, clear and set the fixed bits of its first half, multiply the base point by that
    /// number and encode the result (y, with the lowest bit of x on top).
    pub(super) fn public(seed: &[u8; 32]) -> [u8; 32] {
        // The curve's d = -121665/121666, and its base point: y = 4/5, x the even root (RFC 8032, 5.1).
        let d = Field::ZERO.sub(Field::small(121665)).mul(Field::small(121666).invert());
        let twice_d = d.add(d);
        let x = Field::decode(&[0x1a, 0xd5, 0x25, 0x8f, 0x60, 0x2d, 0x56, 0xc9, 0xb2, 0xa7, 0x25, 0x95, 0x60, 0xc7, 0x2c, 0x69,
                                0x5c, 0xdc, 0xd6, 0xfd, 0x31, 0xe2, 0xa4, 0xc0, 0xfe, 0x53, 0x6e, 0xcd, 0xd3, 0x36, 0x69, 0x21]);
        let y = Field::small(4).mul(Field::small(5).invert());
        let base = Point { x, y, z: Field::ONE, t: x.mul(y) };

        let mut hash = sha512(seed);
        hash[0] &= 248;
        hash[31] = hash[31] & 127 | 64;
        // Double, add the base point, and keep the sum only when the bit is set: the same work for every bit.
        let mut result = Point { x: Field::ZERO, y: Field::ONE, z: Field::ONE, t: Field::ZERO };
        for index in (0..256).rev() {
            let bit = u64::from(hash[index / 8] >> (index % 8) & 1);
            let doubled = result.add(&result, twice_d);
            let added = doubled.add(&base, twice_d);
            result = Point { x: Field::choose(bit, added.x, doubled.x), y: Field::choose(bit, added.y, doubled.y),
                             z: Field::choose(bit, added.z, doubled.z), t: Field::choose(bit, added.t, doubled.t) };
        }
        zero(&mut hash);
        let inverse = result.z.invert();
        let mut out = result.y.mul(inverse).encode();
        out[31] |= (result.x.mul(inverse).encode()[0] & 1) << 7;
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn hex(text: &str) -> Vec<u8> {
            (0..text.len()).step_by(2).map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap()).collect()
        }

        /// FIPS 180-4's "abc", the empty message, and one longer than a block (hashlib's digest of bytes 0 to 199).
        #[test]
        fn sha512_gives_the_published_digests() {
            let longer: Vec<u8> = (0..200).collect();
            for (message, digest) in [
                (&b""[..], "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"),
                (&b"abc"[..], "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"),
                (&longer[..], "986058e9895e2c2ab8f9e8cbdf801db12a44842a56a91d5a4e87b1fc98b293722c4664142e42c3c551ff898646268cd92b84ed230b8c94bed7798d4f27cd7465"),
            ] {
                assert_eq!(sha512(message).to_vec(), hex(digest));
            }
        }

        /// RFC 8032, 7.1, tests 1 to 3, and the fixture key every test logs in with (test/keys/make.py derives it
        /// with its own arithmetic).
        #[test]
        fn a_seeds_public_key_is_the_one_rfc_8032_gives() {
            for (seed, key) in [
                ("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60", "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"),
                ("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb", "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"),
                ("c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7", "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025"),
                ("0000000000000000000000000000000000000000000000000000000000000002", "7422b9887598068e32c4448a949adb290d0f4e35b9e01b0ee5f1a1e600fe2674"),
            ] {
                assert_eq!(public(hex(seed)[..].try_into().unwrap()).to_vec(), hex(key), "{seed}");
            }
        }

        /// Numbers at the edges of the field keep their value through arithmetic and encoding.
        #[test]
        fn field_numbers_encode_as_the_least_residue() {
            let modulus = { let mut bytes = [0xff; 32]; bytes[0] = 0xed; bytes[31] = 0x7f; bytes };
            let below = { let mut bytes = modulus; bytes[0] = 0xec; bytes };
            assert_eq!(Field::decode(&modulus).encode(), [0; 32]);
            assert_eq!(Field::decode(&below).encode(), below);
            assert_eq!(Field::decode(&below).add(Field::ONE).encode(), [0; 32]);
            assert_eq!(Field::ZERO.sub(Field::ONE).encode(), below);
            assert_eq!(Field::decode(&below).mul(Field::decode(&below)).encode(), Field::ONE.encode());
            let seven = Field::small(7);
            assert_eq!(seven.mul(seven.invert()).encode(), Field::ONE.encode());
            assert_eq!(Field::choose(1, seven, Field::ONE).encode(), seven.encode());
            assert_eq!(Field::choose(0, seven, Field::ONE).encode(), Field::ONE.encode());
        }
    }
}
