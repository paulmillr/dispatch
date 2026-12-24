use super::*;
use crate::fixture::Random;

fn encoded(members: &[u64]) -> Vec<u8> {
    let mut out = Vec::new();
    encode(members, &mut out);
    out
}

/// Whole encodings: the smallest of the three wins, ties to the earlier tag.
#[test]
fn smallest() {
    let cases: [(&[u64], &[u8]); 6] = [
        (&[], &[RUNS]),
        (&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], &[RUNS, 10]),
        (&[1, 2, 3, 5], &[BITMAP, 0b1_0111]),
        (&[200], &[DELTAS, 0xc8, 0x01]),
        (&[2, 3, 4, 100, 101, 102, 103], &[RUNS, 0, 1, 3, 95, 4]),
        (&[1, 3, 5, 7, 9, 11, 13, 15], &[BITMAP, 0b0101_0101, 0b0101_0101]),
    ];
    for (members, bytes) in cases {
        assert_eq!(encoded(members), bytes, "{members:?}");
        assert_eq!(decode(bytes, 256).as_deref(), Some(members));
    }
}

/// Random sets of every density: each decodes to itself and is as short as its shortest encoding.
#[test]
fn round_trip() {
    let mut r = Random::new(5);
    for _ in 0..20_000 {
        let density = r.below(1_000_001);
        let members: Vec<u64> = (1..=256).filter(|_| r.chance(density)).collect();
        let out = encoded(&members);
        assert_eq!(decode(&out, 256), Some(members.clone()));
        let shortest = [RUNS, DELTAS, BITMAP].map(|tag| {
            let mut v = vec![tag];
            write(tag, &members, &mut v);
            v.len()
        });
        assert_eq!(out.len(), *shortest.iter().min().unwrap());
    }
}

/// Any bytes: no panic, and what decodes is ascending, positive and within the limit.
#[test]
fn malformed() {
    let mut r = Random::new(9);
    for _ in 0..100_000 {
        let data: Vec<u8> = (0..r.below(12)).map(|_| r.next() as u8 % 4 * 64 + r.below(3) as u8).collect();
        if let Some(members) = decode(&data, 64) {
            assert!(members.windows(2).all(|w| w[0] < w[1]) && members.iter().all(|m| (1..=64).contains(m)), "{data:?} {members:?}");
        }
    }
}

/// `runs` reads the same members as `decode`, as runs of consecutive ones, from every encoding.
#[test]
fn runs_are_the_members() {
    let mut r = Random::new(7);
    for _ in 0..20_000 {
        let density = r.below(1_000_001);
        let members: Vec<u64> = (1..=256).filter(|_| r.chance(density)).collect();
        for tag in [RUNS, DELTAS, BITMAP] {
            let mut bytes = vec![tag];
            write(tag, &members, &mut bytes);
            let expanded: Vec<u64> = runs(&bytes, 256).unwrap().iter().flat_map(|(first, last)| *first..=*last).collect();
            assert_eq!(expanded, members);
            assert!(runs(&bytes, 256).unwrap().windows(2).all(|w| w[0].1 + 1 < w[1].0), "runs are apart");
        }
    }
}

#[test]
fn bitmap_rejects_excess_bytes_and_bits_and_joins_runs_across_bytes() {
    assert_eq!(runs(&[BITMAP, 0xff, 0], 8), None);
    assert_eq!(decode(&[BITMAP, 0, 2], 9), None);
    assert_eq!(runs(&[BITMAP, 0xf3, 0xff, 0x05], 19), Some(vec![(1, 2), (5, 17), (19, 19)]));
}
