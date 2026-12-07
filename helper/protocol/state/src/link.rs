//! A seeded lossy link, for the tests of anything synced with this crate: what a datagram link does to what it carries
//! (loses, doubles, holds back, reorders, flips bits), the same from the same seed. No I/O.

use crate::Notify;
use messages::api::{StateChunk, StateHashes};

/// SplitMix64: a seeded, dependency-free source for the random cases.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize { (self.next() % n.max(1) as u64) as usize }
    pub fn chance(&mut self, percent: usize) -> bool { self.below(100) < percent }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> { (0..n).map(|_| self.next() as u8).collect() }
    pub fn shuffle<T>(&mut self, items: &mut [T]) { for i in (1..items.len()).rev() { items.swap(i, self.below(i + 1)) } }
}

/// Percent of the items sent that are lost, doubled, spoiled and held back.
#[derive(Clone, Copy, Debug)]
pub struct Link { pub loss: usize, pub double: usize, pub delay: usize, pub spoil: usize }

impl Link {
    /// What arrives in one round: `items` sent now, each maybe doubled and each copy maybe spoiled, then held back or
    /// lost; a held item comes each round with even odds, so it lands among much newer ones; all in random order.
    pub fn carry<T: Clone>(&self, rng: &mut Rng, items: Vec<T>, late: &mut Vec<T>, spoil: impl Fn(&mut Rng, &mut T)) -> Vec<T> {
        let mut out = Vec::new();
        for item in std::mem::take(late) {
            if rng.chance(50) { out.push(item) } else { late.push(item) }
        }
        for item in items {
            for _ in 0..1 + usize::from(rng.chance(self.double)) {
                let mut item = item.clone();
                if rng.chance(self.spoil) { spoil(rng, &mut item) }
                if rng.chance(self.delay) { late.push(item) } else if !rng.chance(self.loss) { out.push(item) }
            }
        }
        rng.shuffle(&mut out);
        out
    }
}

/// A flipped bit in a chunk or a hash reply: what a broken link or sender looks like to a receiver.
pub fn spoil(rng: &mut Rng, notify: &mut Notify) {
    match notify {
        Notify::Chunk(StateChunk { data, .. }) | Notify::Hashes(StateHashes { hashes: data, .. }) if !data.is_empty() => {
            let at = rng.below(data.len());
            data[at] ^= 1 << rng.below(8)
        }
        _ => {}
    }
}
