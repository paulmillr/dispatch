use super::*;
use crate::fixture::Rng;

/// Optimal length-limited code lengths by package-merge (an independent reference: slow, simple, exact).
fn optimal(freq: &[u32], limit: usize) -> Vec<u8> {
    let mut leaves: Vec<(u64, usize)> = (0..freq.len()).filter(|&s| freq[s] > 0).map(|s| (u64::from(freq[s]), s)).collect();
    let mut len = vec![0u8; freq.len()];
    if leaves.len() < 2 {
        leaves.iter().for_each(|&(_, s)| len[s] = 1);
        return len;
    }
    leaves.sort();
    let mut weights: Vec<u64> = leaves.iter().map(|l| l.0).collect();
    let mut levels = vec![vec![false; leaves.len()]];
    for _ in 1..limit {
        let mut merged: Vec<(u64, bool)> = leaves.iter().map(|l| (l.0, false)).collect();
        merged.extend(weights.chunks_exact(2).map(|p| (p[0] + p[1], true)));
        merged.sort_by_key(|m| m.0);
        weights = merged.iter().map(|m| m.0).collect();
        levels.push(merged.into_iter().map(|m| m.1).collect());
    }
    let mut take = 2 * leaves.len() - 2;
    for level in levels.iter().rev() {
        let leaf = level[..take].iter().filter(|p| !**p).count();
        leaves[..leaf].iter().for_each(|&(_, s)| len[s] += 1);
        take = 2 * (take - leaf);
    }
    len
}

/// Code lengths for random and adversarial (Fibonacci, so unlimited codes run far past the limit) frequencies: within
/// the limit, zero exactly for unused symbols, a complete code (Kraft sum exactly 1), and as cheap as the optimum.
#[test]
fn code_lengths() {
    let mut rng = Rng(40);
    let fib: Vec<u32> = (0..40).scan((1u32, 1u32), |s, _| { let v = s.0; *s = (s.1, s.0.saturating_add(s.1)); Some(v) }).collect();
    let (mut clipped, mut rounds) = (0, 0);
    for round in 0..3000 {
        let (size, limit) = [(286, 15), (30, 15), (19, 7)][round % 3];
        let freq: Vec<u32> = (0..size).map(|i| match round % 4 {
            0 => (rng.below(4) == 0) as u32 * rng.below(1000) as u32,
            1 => rng.below(3) as u32,
            2 => fib[i % fib.len()] * (rng.below(2) as u32),
            _ => (rng.next() >> rng.below(64)) as u32 >> 8,
        }).collect();
        let mut len = vec![0u8; size];
        lengths(&freq, limit, &mut len);
        let used = freq.iter().filter(|&&f| f > 0).count();
        let kraft: u64 = len.iter().filter(|&&l| l > 0).map(|&l| 1u64 << (limit - l as usize)).sum();
        let cost = |len: &[u8]| freq.iter().zip(len).map(|(&f, &l)| u64::from(f) * u64::from(l)).sum::<u64>();
        assert!(len.iter().zip(&freq).all(|(&l, &f)| (l == 0) == (f == 0) && usize::from(l) <= limit), "round {round}");
        assert!(used < 2 || kraft == 1 << limit, "round {round}: incomplete code");
        assert_eq!(cost(&len), cost(&optimal(&freq, limit)), "round {round}");
        clipped += (used >= 2 && optimal(&freq, used.min(64)).iter().any(|&l| usize::from(l) > limit)) as usize;
        rounds += 1;
    }
    assert!(clipped > 100 && clipped < rounds, "{clipped} of {rounds} rounds needed the limit");
}
