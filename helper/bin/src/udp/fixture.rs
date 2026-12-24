//! Deterministic random inputs for the transport tests.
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

/// One direction of a simulated path, as netem shapes one (helper/bed/cases.json): a bottleneck of `rate` bytes a
/// second (0: none) holding at most `limit` datagrams, then `delay` ms plus up to `jitter`; by chance (per million) a
/// datagram is lost, duplicated, or reordered (it skips the delay's second half, overtaking those before it).
#[derive(Clone, Copy, Debug)]
pub struct Shape { pub delay: u64, pub jitter: u64, pub rate: u64, pub limit: usize, pub loss: u64, pub duplicate: u64, pub reorder: u64 }

impl Shape {
    pub const fn delay(delay: u64) -> Shape { Shape { delay, jitter: 0, rate: 0, limit: 1000, loss: 0, duplicate: 0, reorder: 0 } }
    pub const fn rate(self, bits: u64) -> Shape { Shape { rate: bits / 8, ..self } }
    pub const fn loss(self, loss: u64) -> Shape { Shape { loss, ..self } }
}

/// Two lanes over a simulated path, on a simulated clock: side 0 the viewer, side 1 the server. Each step every side
/// sends what it has due, then the next event (a deadline, an arrival, or the script's) is taken; what each side
/// opened is kept with its time.
pub struct Path {
    pub shape: [Shape; 2],
    random: Random,
    /// When each bottleneck is free again (µs), and when each datagram queued there leaves it.
    free: [u64; 2],
    queued: [std::collections::VecDeque<u64>; 2],
    /// Datagrams on the way: (arrival ms, order) to (receiving side, bytes).
    flying: std::collections::BTreeMap<(u64, u64), (usize, Vec<u8>)>,
    serial: u64,
    /// Bytes and datagrams each side sent (before loss).
    pub sent: [(u64, u64); 2],
    /// Steps on which a side's deadline was now and it sent nothing, nothing arrived and the script did nothing: the
    /// lanes woke for nothing (a spin when it repeats).
    pub idle: u64,
    pub now: u64,
}

impl Path {
    pub fn new(shape: [Shape; 2], seed: u64) -> Path {
        Path { shape, random: Random::new(seed), free: [0; 2], queued: Default::default(), flying: Default::default(), serial: 0, sent: [(0, 0); 2], idle: 0, now: 0 }
    }

    fn send(&mut self, from: usize, datagrams: Vec<Vec<u8>>) {
        let (now, shape) = (self.now, self.shape[from]);
        for datagram in datagrams {
            self.sent[from].0 += datagram.len() as u64;
            self.sent[from].1 += 1;
            let mut leaves = now * 1000;
            if shape.rate > 0 {
                let queue = &mut self.queued[from];
                queue.retain(|at| *at > now * 1000);
                if queue.len() >= shape.limit { continue; }
                self.free[from] = self.free[from].max(now * 1000) + datagram.len() as u64 * 1_000_000 / shape.rate;
                leaves = self.free[from];
                queue.push_back(leaves);
            }
            if self.random.chance(shape.loss) { continue; }
            let jitter = if shape.jitter > 0 { self.random.below(shape.jitter + 1) } else { 0 };
            let delay = if self.random.chance(shape.reorder) { shape.delay / 2 } else { shape.delay + jitter };
            let copies = if self.random.chance(shape.duplicate) { 2 } else { 1 };
            for copy in 0..copies {
                self.serial += 1;
                self.flying.insert((leaves.div_ceil(1000) + delay + copy, self.serial), (1 - from, datagram.clone()));
            }
        }
    }

    /// Runs until `until` (ms). `script` is called at the start, whenever something arrived and when it asked to be,
    /// with the time, both sides and what each opened so far; it returns when it next wants a turn (whenever it was called). Returns what each
    /// side opened, with when.
    pub fn run(&mut self, sides: [&mut crate::udp::Lanes; 2], until: u64, mut script: impl FnMut(u64, [&mut crate::udp::Lanes; 2], &[Vec<(u64, messages::api::Envelope)>; 2]) -> Option<u64>) -> [Vec<(u64, messages::api::Envelope)>; 2] {
        let [viewer, server] = sides;
        let mut got: [Vec<(u64, messages::api::Envelope)>; 2] = Default::default();
        let (mut turn, mut arrived) = (Some(self.now), false);
        while self.now < until {
            let mut acted = false;
            if arrived || turn.is_some_and(|at| at <= self.now) {
                viewer.queue.now = self.now;
                server.queue.now = self.now;
                turn = script(self.now, [&mut *viewer, &mut *server], &got);
                acted = true;
            }
            for side in 0..2 {
                let lanes = if side == 0 { &mut *viewer } else { &mut *server };
                let datagrams = lanes.datagrams(self.now).unwrap();
                acted |= !datagrams.is_empty();
                self.send(side, datagrams);
            }
            arrived = false;
            while let Some(entry) = self.flying.first_entry().filter(|e| e.key().0 <= self.now) {
                let (to, datagram) = entry.remove();
                let lanes = if to == 0 { &mut *viewer } else { &mut *server };
                let envelopes = lanes.open(self.now, &datagram).unwrap().0;
                arrived |= !envelopes.is_empty();
                got[to].extend(envelopes.into_iter().map(|e| (self.now, e)));
                acted = true;
            }
            if arrived { continue; }
            let next = [viewer.deadline(self.now), server.deadline(self.now), self.flying.keys().next().map(|k| k.0), turn, Some(until)]
                .into_iter().flatten().min().unwrap();
            if next <= self.now {
                if !acted { self.idle += 1; self.now += 1; }
            } else { self.now = next; }
        }
        got
    }
}
