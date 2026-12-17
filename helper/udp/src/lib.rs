//! Core UDP transport protocol: AES-128-OCB datagrams, framing, acks, pacing, streams, and loss recovery.
pub mod conn;
pub mod flight;
pub mod frame;
pub mod key;
pub mod pace;
pub mod set;
pub mod stream;
pub mod way;
pub mod wire;

#[cfg(test)]
pub mod fixture {
    #[derive(Clone, Debug)]
    pub struct Random(u64);

    impl Random {
        pub fn new(seed: u64) -> Self {
            let z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            Random((z ^ (z >> 31)).max(1))
        }
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        pub fn below(&mut self, n: u64) -> u64 { self.next() % n.max(1) }
        pub fn chance(&mut self, p: u64) -> bool { self.below(1_000_000) < p }
    }
}
