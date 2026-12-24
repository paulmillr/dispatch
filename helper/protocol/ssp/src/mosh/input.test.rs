use super::*;
use crate::fixture::Rng;

fn bytes(b: &[u8]) -> Item {
    Item::Bytes(b.to_vec())
}

/// Items of a state: key runs merged, every resize its own item; `since` keeps the last of consecutive resizes.
#[test]
fn items_and_since() {
    let mut s = Input::default();
    s.keys(b"ab");
    s.resize(80, 24);
    s.resize(100, 30);
    s.keys(b"c");
    s.keys(b"d");
    s.resize(0, 7);
    assert_eq!(s.items(0), [bytes(b"ab"), Item::Resize(80, 24), Item::Resize(100, 30), bytes(b"cd"), Item::Resize(1, 7)]);
    assert_eq!(s.since(0), [bytes(b"ab"), Item::Resize(100, 30), bytes(b"cd"), Item::Resize(1, 7)]);
    assert_eq!(s.since(1), [bytes(b"b"), Item::Resize(100, 30), bytes(b"cd"), Item::Resize(1, 7)]);
    assert_eq!((s.since(7), s.len()), (vec![], 7));
}

/// A client's states sent as diffs from random earlier states, delivered in random order (only to bases the server
/// holds, as the engine does): every state the server builds has exactly the client's events, and memory is only what
/// the oldest state still in use needs. `size` predicts each diff's length.
#[test]
fn diffs_between_logs() {
    let mut rng = Rng(20);
    for round in 0..200 {
        let mut client = Input::default();
        let mut states = vec![client.clone()];
        for _ in 0..1 + rng.below(30) {
            if rng.below(4) == 0 {
                client.resize(1 + rng.below(300) as u16, 1 + rng.below(100) as u16);
            } else {
                client.keys(&rng.blob(5));
            }
            states.push(client.clone());
        }
        let mut server: Vec<Option<Input>> = vec![None; states.len()];
        server[0] = Some(Input::default());
        for _ in 0..4 * states.len() {
            let target = rng.below(states.len() as u64) as usize;
            let held: Vec<usize> = (0..target).filter(|&b| server[b].is_some()).collect();
            let Some(&base) = held.get(rng.below(held.len().max(1) as u64) as usize) else { continue };
            let mut diff = Vec::new();
            states[target].diff(&states[base], &mut diff);
            assert_eq!(states[target].size(states[base].len()), diff.len());
            let mut built = server[base].clone().unwrap();
            built.apply(&diff).unwrap();
            server[target] = Some(built);
        }
        for (i, s) in server.iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|s| (i, s))) {
            assert_eq!((s.len(), s.items(0)), (states[i].len(), states[i].items(0)), "round {round} state {i}");
        }
        let newest = server.iter().flatten().max_by_key(|s| s.len()).unwrap();
        newest.floor();
        assert_eq!(newest.log.borrow().events.len(), 0);
        assert_eq!(newest.since(0), vec![]);
    }
}

/// A diff that disagrees with events already held, or whose base is no longer kept, does not apply.
#[test]
fn inconsistent() {
    let (mut a, mut b) = (Input::default(), Input::default());
    a.keys(b"ab");
    b.keys(b"axy");
    let mut held = Input::default();
    let diff = |s: &Input| {
        let mut d = Vec::new();
        s.diff(&Input::default(), &mut d);
        d
    };
    let base = held.clone();
    held.apply(&diff(&a)).unwrap();
    let mut other = base.clone();
    assert_eq!(other.apply(&diff(&b)), Err(Invalid));
    held.floor();
    let mut old = base;
    assert_eq!(old.apply(&diff(&a)), Err(Invalid));
    let mut bad = held.clone();
    assert_eq!(bad.apply(b"\x0a\x02\x1a\x00"), Err(Invalid));
}

/// The key translator (spec 9.2): arrows in `ESC O` form become `ESC [` unless cursor key mode is on, but only after
/// an ESC that arrived as an ordinary byte (not right after an ESC or after `ESC O`); a lone `ESC O` waits for the
/// next byte; everything else passes; feeding byte by byte gives the same output.
#[test]
fn keys() {
    let cases: [(&[u8], bool, &[u8]); 9] = [
        (b"\x1bOA\x1bOB\x1bOC\x1bOD", false, b"\x1b[A\x1b[B\x1b[C\x1b[D"),
        (b"\x1bOA\x1bOD", true, b"\x1bOA\x1bOD"),
        (b"\x1bOP\x1bOH", false, b"\x1bOP\x1bOH"),
        (b"\x1b[1;5A", false, b"\x1b[1;5A"),
        (b"\x1bO", false, b"\x1b"),
        (b"\x1bO\x1bOA", false, b"\x1bO\x1bOA"),
        (b"\x1b\x1bOA", false, b"\x1b\x1bOA"),
        (b"OA\x1bxOA", false, b"OA\x1bxOA"),
        (b"hi\r\x7f\x03", false, b"hi\r\x7f\x03"),
    ];
    for (input, cursor, expected) in cases {
        let (mut whole, mut bytewise) = (Vec::new(), Vec::new());
        Keys::default().translate(input, cursor, &mut whole);
        let mut k = Keys::default();
        input.iter().for_each(|b| k.translate(&[*b], cursor, &mut bytewise));
        assert_eq!((whole.as_slice(), bytewise.as_slice()), (expected, expected), "{input:x?}");
    }
    // What a stock mosh-server 1.4.0 hands its application for these keys (differential case K1).
    let stock: [(&[u8], &[u8]); 3] = [
        (b"\x1b\x1bOAa", b"\x1b\x1bOAa"),
        (b"\x1bO\x1bOAa", b"\x1bO\x1bOAa"),
        (b"\x1bOAa", b"\x1b[Aa"),
    ];
    for (typed, read) in stock {
        let mut out = Vec::new();
        Keys::default().translate(typed, false, &mut out);
        assert_eq!(out, read, "{typed:x?}");
    }
    let mut k = Keys::default();
    let mut out = Vec::new();
    k.translate(b"\x1bO", false, &mut out);
    k.translate(b"C", false, &mut out);
    assert_eq!(out, b"\x1b[C");
}
