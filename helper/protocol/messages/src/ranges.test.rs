use super::*;

/// splitmix64.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Sets of every shape (dense, sparse, alternating, huge runs) come back as written, each in no more bytes than as
/// runs alone, the complement chosen when it is smaller.
#[test]
fn round_trip() {
    let mut state = 7;
    for k in 0..2000 {
        let n = [1, 64, 4096, 1 << 20, u64::MAX][k % 5];
        let p = [1, 10, 50, 90, 99][k / 5 % 5];
        let mut runs: Runs = Vec::new();
        let mut at = next(&mut state) % 64;
        for _ in 0..next(&mut state) % 40 {
            let len = if next(&mut state) % 8 == 0 { next(&mut state) % 5000 + 1 } else { next(&mut state) % 4 + 1 };
            let gap = if next(&mut state) % 100 < p { 0 } else { next(&mut state) % 30 };
            if at.saturating_add(len).saturating_add(gap) >= n {
                break;
            }
            match runs.last_mut() {
                Some(r) if r.0 + r.1 == at => r.1 += len,
                _ => runs.push((at, len)),
            }
            at += len + gap + 1;
        }
        let mut out = Vec::new();
        encode(&runs, n, &mut out);
        assert_eq!(read(&out, n), Some(runs.clone()), "{runs:?} in {n}: {out:?}");
        let mut plain = Vec::new();
        for (i, (s, l)) in runs.iter().enumerate() {
            wire::varint(&mut plain, if i == 0 { s << 1 } else { s - runs[i - 1].0 - runs[i - 1].1 });
            wire::varint(&mut plain, *l);
        }
        assert!(out.len() <= plain.len(), "{runs:?}");
    }
    // The empty set is no bytes; the whole universe one run; an almost complete one its complement.
    let encoded = |runs: &[(u64, u64)], n| {
        let mut out = Vec::new();
        encode(runs, n, &mut out);
        out
    };
    assert_eq!(encoded(&[], 4096), Vec::<u8>::new());
    assert_eq!(encoded(&[(0, 4096)], 4096), [0, 0x90, 0x00, 0x10]);
    assert_eq!(encoded(&[(0, 100), (101, 3995)], 4096), [0x80, 201, 1]);
}

/// What a reader refuses: three zeros, a mask whose last byte is zero, a position at or past the universe, positions
/// past 2^64, a cut.
#[test]
fn refused() {
    for (bytes, n) in [
        (vec![0, 0, 0, 0], 100),
        (vec![0, 0, 2, 1, 0], 100),
        (vec![0, 5], 4),
        (vec![8, 1], 4),
        (vec![0, 0, 1, 0xff], 4),
        (vec![0xf0, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1, 0xf0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1], u64::MAX),
        (vec![0, 0, 0], 100),
        (vec![0], 100),
    ] {
        assert_eq!(read(&bytes, n), None, "{bytes:?}");
    }
    // A mask and a list, read.
    assert_eq!(read(&[10, 0, 1, 6], 100), Some(vec![(5, 1), (7, 2)]));
    assert_eq!(read(&[10, 0, 0, 2, 1, 0], 100), Some(vec![(5, 1), (7, 2)]));
}

/// Whole-set round trips near both the folded lead's limit and the u64 universe's end.
#[test]
fn boundaries() {
    let half = 1u64 << 63;
    for (n, runs) in [
        (0, vec![]),
        (u64::MAX, vec![(0, u64::MAX)]),
        (u64::MAX, vec![(0, 1), (u64::MAX - 1, 1)]),
        (u64::MAX, vec![(u64::MAX - 1, 1)]),
        (half + 2, vec![(0, half), (half + 1, 1)]),
        (u64::MAX, vec![(half, u64::MAX - half)]),
        (u64::MAX, vec![(0, half)]),
        (u64::MAX, vec![(half - 1, 1)]),
        (u64::MAX, vec![(0, u64::MAX - 1)]),
    ] {
        let mut bytes = Vec::new();
        encode(&runs, n, &mut bytes);
        assert_eq!(read(&bytes, n), Some(runs.clone()), "{runs:?} in {n}");
        let mut field = Vec::new();
        wire::bytes(&mut field, &bytes);
        assert_eq!(take(&mut Cursor::new(&field), n), Some(runs));
    }
}

/// Run, mask and list segments reaching the universe boundary: validate before merging any positions.
#[test]
fn segments_at_end() {
    for polarity in [0, 1] {
        for (prefix, suffix, valid) in [
            (u64::MAX - 1, vec![0, 1], true),
            (u64::MAX - 1, vec![0, 2], false),
            (u64::MAX, vec![0, 1], false),
            (u64::MAX - 1, vec![0, 0, 1, 1], false),
            (u64::MAX, vec![0, 0, 1, 1], false),
            (u64::MAX - 1, vec![0, 0, 0, 1, 0], false),
            (u64::MAX, vec![0, 0, 0, 1, 0], false),
        ] {
            let mut bytes = Vec::new();
            for number in [polarity, prefix].into_iter().chain(suffix) { wire::varint(&mut bytes, number); }
            let expected = valid.then(|| if polarity == 0 { vec![(0, u64::MAX)] } else { vec![] });
            assert_eq!(read(&bytes, u64::MAX), expected);
            let mut field = Vec::new();
            wire::bytes(&mut field, &bytes);
            assert_eq!(take(&mut Cursor::new(&field), u64::MAX), expected);
        }
    }
}
