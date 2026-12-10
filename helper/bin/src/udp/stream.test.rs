use super::*;
use crate::udp::fixture::Random;

/// Ranges against a plain set of offsets, under random inserts and removes.
#[test]
fn ranges() {
    let mut r = Random::new(3);
    let (mut ranges, mut plain) = (Ranges::default(), std::collections::BTreeSet::new());
    for _ in 0..20_000 {
        let (a, b) = (r.below(200), r.below(200));
        let (s, e) = (a.min(b), a.max(b));
        if r.chance(500_000) {
            ranges.insert(s, e);
            plain.extend(s..e);
        } else {
            ranges.remove(s, e);
            plain.retain(|x| !(s..e).contains(x));
        }
        let mut expect = Ranges::default();
        for x in &plain {
            expect.insert(*x, x + 1);
        }
        assert_eq!(ranges, expect);
    }
}

/// A stream over a channel that loses, reorders and duplicates chunks: every byte arrives once, in order.
#[test]
fn lossy() {
    for seed in 1..200 {
        let mut r = Random::new(seed);
        let (mut out, mut inn) = (Outgoing::default(), Incoming::new(1 << 12));
        let data: Vec<u8> = (0..20_000).map(|_| r.next() as u8).collect();
        let (mut pushed, mut got) = (0, Vec::new());
        let mut flight: Vec<(u64, Vec<u8>)> = Vec::new();
        for _ in 0..100_000 {
            if pushed < data.len() && r.chance(300_000) {
                let n = (r.below(300) as usize).min(data.len() - pushed);
                out.push(&data[pushed..pushed + n]);
                pushed += n;
            }
            let size = 1 + r.below(500) as usize;
            for (offset, chunk) in out.ranges(size, size, out.floor() + (1 << 12)) {
                out.sent(offset, offset + chunk.len() as u64);
                flight.push((offset, chunk));
            }
            if !flight.is_empty() && r.chance(600_000) {
                let (offset, chunk) = flight.swap_remove(r.below(flight.len() as u64) as usize);
                let end = offset + chunk.len() as u64;
                match r.below(10) {
                    0..3 => out.lost(offset, end),
                    3 => {
                        got.extend(inn.receive(offset, &chunk));
                        got.extend(inn.receive(offset, &chunk));
                        out.acked(offset, end);
                    }
                    _ => {
                        got.extend(inn.receive(offset, &chunk));
                        out.acked(offset, end);
                    }
                }
            }
            assert!(data.starts_with(&got));
            if got.len() == data.len() && pushed == data.len() {
                break;
            }
        }
        assert_eq!(got, data, "seed {seed}");
        assert_eq!((out.floor(), out.pending(), inn.held), (data.len() as u64, 0, BTreeMap::new()), "seed {seed}");
    }
}

/// A range acknowledged after it was given up as lost (a late ack): out of what is to send again, and counted once
/// when its resent copy is acknowledged as well; given up again after that, it is not sent again.
#[test]
fn a_late_ack_of_a_range_given_up_counts_once() {
    let mut out = Outgoing::default();
    out.push(&[1; 100]);
    out.sent(0, 100);
    out.lost(0, 50);
    assert_eq!(out.pending(), 50);
    out.acked(0, 50);
    assert_eq!((out.pending(), out.floor()), (0, 50));
    out.lost(50, 100);
    out.sent(50, 100);
    out.acked(50, 100);
    out.acked(50, 100);
    out.lost(50, 100);
    assert_eq!((out.pending(), out.floor(), out.idle()), (0, 100, true));
}

#[test]
fn incoming_coalesces_segments_and_caps_disjoint_fragments() {
    let mut inn = Incoming::new(1 << 20);
    // Coalesce adjacent out-of-order segments into one.
    assert!(inn.receive(10, b"cd").is_empty());
    assert!(inn.receive(8, b"ab").is_empty());
    assert!(inn.receive(12, b"ef").is_empty());
    assert_eq!(inn.held.len(), 1);
    assert_eq!(inn.buffered(), 6);
    assert_eq!(inn.receive(0, b"01234567"), b"01234567abcdef");
    assert_eq!(inn.buffered(), 0);
    assert_eq!(inn.delivered(), 14);

    // Flood disjoint 1-byte segments beyond MAX_SEGMENTS; map stays bounded and in-order delivery still works.
    for i in 0..(MAX_SEGMENTS + 500) {
        let offset = 14 + 1 + (i as u64) * 2;
        assert!(inn.receive(offset, b"x").is_empty());
    }
    assert!(inn.held.len() <= MAX_SEGMENTS);
    assert_eq!(inn.buffered(), inn.held.values().map(Vec::len).sum::<usize>());
    // In-order byte at offset 14 must still be accepted and delivered immediately.
    let delivered = inn.receive(14, b"A");
    assert_eq!(delivered, b"Ax");
    assert_eq!(inn.buffered(), inn.held.values().map(Vec::len).sum::<usize>());
}
