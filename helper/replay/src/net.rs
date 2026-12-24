//! Deterministic userspace model of the bed's fixed delay/rate/independent-loss profiles, in nanoseconds.
//! Each direction has its own serialization queue. This does not reproduce netem's PRNG or timer batching.
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum End { Parent, Child }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flow {
    pub delay: u64,
    /// Bits per second; zero is unlimited.
    pub rate: u64,
    /// Independent loss probability, in millionths.
    pub loss: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub from: End,
    pub sent: u64,
    pub queue: u64,
    pub wire: u64,
    pub arrival: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts { pub sent: u64, pub bytes: u64, pub lost: u64 }

pub struct Net {
    flow: [Flow; 2],
    next: [u64; 2],
    seed: u64,
    serial: u64,
    packets: BTreeMap<(u64, u64), Packet>,
    pub counts: [Counts; 2],
}

impl Net {
    pub fn new(flow: [Flow; 2], seed: u64) -> Self {
        assert!(flow.iter().all(|f| f.loss <= 1_000_000), "a loss probability is at most one");
        Self { flow, next: [0; 2], seed, serial: 0, packets: BTreeMap::new(), counts: [Counts::default(); 2] }
    }

    /// A real emitted UDP/IPv4 datagram, including retries and acknowledgments. Loss is chosen before enqueueing,
    /// as netem does. The rate counts Ethernet(14), IPv4(20), UDP(8), and payload bytes (tc-netem(8)).
    pub fn push(&mut self, now: u64, from: End, bytes: Vec<u8>) {
        let i = from as usize;
        let flow = self.flow[i];
        self.counts[i].sent += 1;
        self.counts[i].bytes += bytes.len() as u64;
        // SplitMix64: a fixed seed also works at zero; each sent packet gets a new independent draw.
        self.seed = self.seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut draw = self.seed;
        draw = (draw ^ (draw >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        draw = (draw ^ (draw >> 27)).wrapping_mul(0x94d049bb133111eb);
        draw ^= draw >> 31;
        if draw % 1_000_000 < u64::from(flow.loss) {
            self.counts[i].lost += 1;
            return;
        }
        let wire = if flow.rate == 0 { 0 } else {
            (u128::from(bytes.len() as u64 + 14 + 20 + 8) * 8 * 1_000_000_000).div_ceil(u128::from(flow.rate))
                .try_into().expect("one datagram's serialization fits the clock")
        };
        let start = now.max(self.next[i]);
        self.next[i] = start.checked_add(wire).expect("serialization clock exhausted");
        let arrival = self.next[i].checked_add(flow.delay).expect("propagation clock exhausted");
        let packet = Packet { from, sent: now, queue: start - now, wire, arrival, bytes };
        assert!(self.packets.insert((arrival, self.serial), packet).is_none(), "a datagram has one queue slot");
        self.serial = self.serial.checked_add(1).expect("datagram sequence exhausted");
    }

    pub fn deadline(&self) -> Option<u64> { self.packets.first_key_value().map(|(&(at, _), _)| at) }

    pub fn take(&mut self, now: u64) -> Vec<Packet> {
        let mut packets = Vec::new();
        for _ in 0..self.packets.len() {
            if self.deadline().is_none_or(|at| at > now) { break }
            packets.push(self.packets.pop_first().expect("a queued datagram is due").1);
        }
        packets
    }
}
