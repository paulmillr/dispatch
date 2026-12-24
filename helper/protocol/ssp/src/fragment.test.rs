use super::*;
use crate::fixture::Rng;

fn pieces(id: u64, message: &[u8], size: usize) -> Vec<(u64, u16, bool, Vec<u8>)> {
    split(id, message, size).unwrap().map(|f| (f.id, f.index, f.last, f.data.to_vec())).collect()
}

/// Splitting: every piece but the last is full, an empty message is one empty piece, and more than 2^15 pieces is
/// refused; each piece's encoding decodes back to it.
#[test]
fn splits() {
    assert_eq!(pieces(1, b"", 4), [(1, 0, true, vec![])]);
    assert_eq!(pieces(2, b"abcdefgh", 4), [(2, 0, false, b"abcd".to_vec()), (2, 1, true, b"efgh".to_vec())]);
    assert_eq!(pieces(3, b"abcdefghi", 4), [(3, 0, false, b"abcd".to_vec()), (3, 1, false, b"efgh".to_vec()), (3, 2, true, b"i".to_vec())]);
    assert!(split(4, &[0; PIECES], 1).is_some() && split(4, &[0; PIECES + 1], 1).is_none());
    for f in split(u64::MAX - 1, &[7; 100], 30).unwrap() {
        let mut out = Vec::new();
        f.encode(&mut out);
        assert_eq!((out.len(), Fragment::decode(&out)), (HEADER + f.data.len(), Some(f)));
    }
    assert_eq!(Fragment::decode(&[0; 9]), None);
}

/// Messages of random sizes, split at random sizes, delivered piece by piece in random order with random duplicates,
/// several messages interleaved (as many as there are slots): every message comes out whole, and nothing else does.
#[test]
fn reassembles_interleaved() {
    let mut rng = Rng(10);
    for round in 0..300 {
        let slots = 1 + rng.below(4) as usize;
        let messages: Vec<Vec<u8>> = (0..slots).map(|_| rng.blob(3000)).collect();
        let size = 1 + rng.below(700) as usize;
        let mut queue: Vec<Fragment> = messages.iter().enumerate().flat_map(|(i, m)| split(100 + i as u64, m, size).unwrap()).collect();
        let dups: Vec<Fragment> = queue.iter().filter(|_| rng.below(4) == 0).copied().collect();
        queue.extend(dups);
        for i in (1..queue.len()).rev() {
            queue.swap(i, rng.below(i as u64 + 1) as usize);
        }
        let mut a = Assembler::new(slots, 1 << 20);
        let mut done: Vec<Vec<u8>> = queue.into_iter().filter_map(|f| a.add(f).unwrap()).collect();
        done.sort();
        done.dedup();
        let mut expected = messages.clone();
        expected.sort();
        expected.dedup();
        assert_eq!(done, expected, "round {round}");
    }
}

/// A piece of a message not held starts it, older or newer, replacing the partial message touched longest ago when
/// every slot is taken (spec 4.3): with one slot exactly a stock receiver, which loses both of two interleaved
/// messages; with two, both complete; and an older message arriving after a newer partial one completes.
#[test]
fn slots() {
    let (a, b) = ([1u8; 20], [2u8; 20]);
    let order = |slots| {
        let (pa, pb): (Vec<_>, Vec<_>) = (split(1, &a, 10).unwrap().collect(), split(2, &b, 10).unwrap().collect());
        let mut asm = Assembler::new(slots, 100);
        [pa[0], pb[0], pa[1], pb[1]].into_iter().filter_map(|f| asm.add(f).unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(order(1), Vec::<Vec<u8>>::new());
    assert_eq!(order(2), [a.to_vec(), b.to_vec()]);
    for slots in [1, 2] {
        let mut asm = Assembler::new(slots, 100);
        let newer: Vec<Vec<u8>> = (0..slots as u64).map(|k| vec![k as u8; 20]).collect();
        let pieces: Vec<Fragment> = newer.iter().enumerate().map(|(k, m)| split(10 + k as u64, m, 10).unwrap().next().unwrap()).collect();
        assert!(pieces.into_iter().all(|f| asm.add(f) == Ok(None)));
        let old: Vec<Option<Vec<u8>>> = split(3, b"old", 10).unwrap().map(|f| asm.add(f).unwrap()).collect();
        assert_eq!(old, [Some(b"old".to_vec())], "slots {slots}");
    }
}

/// Pieces that contradict what is held drop the partial message: different contents under one index, a piece past
/// the last, a last piece before a held one (stock aborts on the first and third), and growing past the limit. A
/// later last piece with a higher index is no contradiction: it moves the end, as in stock.
#[test]
fn inconsistent() {
    let f = |index, last, data: &'static [u8]| Fragment { id: 5, index, last, data };
    let cases: [(&[Fragment], Fragment); 4] = [
        (&[f(0, false, b"ab")], f(0, false, b"ac")),
        (&[f(2, true, b"ab")], f(3, false, b"ab")),
        (&[f(3, false, b"ab")], f(2, true, b"ab")),
        (&[f(0, false, b"abcdefgh")], f(1, false, b"abc")),
    ];
    for (held, bad) in cases {
        let mut a = Assembler::new(1, 10);
        assert!(held.iter().all(|h| a.add(*h) == Ok(None)));
        assert_eq!(a.add(bad), Err(Inconsistent), "{held:?} {bad:?}");
        // The partial message is gone: its other pieces start over.
        assert_eq!(a.add(f(0, true, b"z")), Ok(Some(b"z".to_vec())));
    }
}

/// A later last piece with a higher index moves the end of the message (spec 4.3).
#[test]
fn end_moves() {
    let f = |index, last, data: &'static [u8]| Fragment { id: 5, index, last, data };
    let mut a = Assembler::new(1, 100);
    let got: Vec<_> = [f(0, false, b"a"), f(2, true, b"c"), f(3, true, b"d"), f(1, false, b"b")].into_iter().map(|p| a.add(p)).collect();
    assert_eq!(got, [Ok(None), Ok(None), Ok(None), Ok(Some(b"abcd".to_vec()))]);
}

/// A stock receiver (spec 4.3): one message in progress, which a piece of any other id discards; a piece already
/// held is ignored.
fn stock(queue: &[Fragment]) -> Vec<Vec<u8>> {
    let (mut cur, mut out): (Vec<Fragment>, Vec<Vec<u8>>) = (Vec::new(), Vec::new());
    for f in queue {
        if cur.first().is_some_and(|c| c.id != f.id) {
            cur.clear();
        }
        if !cur.iter().any(|c| c.index == f.index) {
            cur.push(*f);
        }
        let Some(end) = cur.iter().find(|c| c.last).map(|c| c.index) else { continue };
        if (0..=end).all(|i| cur.iter().any(|c| c.index == i)) {
            cur.sort_by_key(|c| c.index);
            out.push(cur.drain(..).flat_map(|c| c.data.to_vec()).collect());
        }
    }
    out
}

/// Streams of successive messages with pieces lost, duplicated (copies arriving any time later) and swapped with
/// near neighbours, against the stock model: one slot completes exactly what stock completes, in the same order;
/// more slots complete every message stock completes, at least as many times.
#[test]
fn stock_superset() {
    let mut rng = Rng(11);
    for round in 0..500 {
        let messages: Vec<Vec<u8>> = (0..8).map(|_| rng.blob(60)).collect();
        let size = 1 + rng.below(20) as usize;
        let mut queue: Vec<Fragment> = Vec::new();
        for f in messages.iter().enumerate().flat_map(|(i, m)| split(i as u64, m, size).unwrap()) {
            if rng.below(8) != 0 {
                queue.push(f);
            }
        }
        for i in (0..queue.len()).rev() {
            if rng.below(8) == 0 {
                let (at, f) = (i + 1 + rng.below((queue.len() - i) as u64) as usize, queue[i]);
                queue.insert(at, f);
            }
        }
        for _ in 0..queue.len() / 3 {
            let i = rng.below(queue.len() as u64) as usize;
            let j = (i + 1 + rng.below(3) as usize).min(queue.len() - 1);
            queue.swap(i, j);
        }
        let model = stock(&queue);
        for slots in 1..5 {
            let mut a = Assembler::new(slots, 1 << 20);
            let mut got: Vec<Vec<u8>> = queue.iter().filter_map(|f| a.add(*f).unwrap()).collect();
            if slots == 1 {
                assert_eq!(got, model, "round {round}");
            }
            for m in &model {
                let k = got.iter().position(|g| g == m).unwrap_or_else(|| panic!("round {round} slots {slots}"));
                got.swap_remove(k);
            }
        }
    }
}

#[test]
fn empty_fragments_must_end_the_message() {
    let mut a = Assembler::new(1, 16);
    for index in (0..100).rev() {
        assert_eq!(a.add(Fragment { id: 1, index, last: false, data: &[] }), Err(Inconsistent));
    }
    assert!(a.partial.is_empty());
    assert_eq!(a.add(Fragment { id: 1, index: 0, last: true, data: &[] }), Ok(Some(vec![])));
}

#[test]
fn small_out_of_order_pieces_use_their_payload_budget_once() {
    let mut asm = Assembler::new(1, 4096);
    let bytes = (0..4096).map(|i| i as u8).collect::<Vec<_>>();
    for piece in split(1, &bytes, 1).unwrap().collect::<Vec<_>>().into_iter().rev() {
        let result = asm.add(piece).unwrap();
        if piece.index == 0 { assert_eq!(result, Some(bytes.clone())); }
        else { assert_eq!(asm.add(piece), Ok(None)); }
    }
}
