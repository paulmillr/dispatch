use super::*;
use crate::fixture::{Rng, captures, example, example_table};
use crate::transport::Role;

/// The spec's example messages carry the fields its table lists.
#[test]
fn example_messages() {
    let (_, layers) = example();
    let rows = example_table();
    for l in &layers {
        let row = &rows[l.number];
        let (m, _) = decode(&l.message).unwrap();
        assert_eq!((m.base, m.target, m.ack, m.floor), (row.base, row.target, row.ack, row.floor), "datagram {}", l.number);
    }
}

/// Every message in every capture, both directions: decoding then encoding with its own padding gives the same bytes.
#[test]
fn corpus_messages() {
    for c in captures() {
        for side in [Role::Client, Role::Server] {
            for data in c.messages(side) {
                let (m, padding) = decode(&data).unwrap();
                assert!(padding.len() <= 16);
                let mut again = Vec::new();
                encode(&m, padding, &mut again);
                assert_eq!(again, data, "{} {side:?} target {}", c.name, m.target);
            }
        }
    }
}

/// Fields in any order, missing ones zero, unknown ones skipped; another version or a wrong wire type is refused.
#[test]
fn forms() {
    let m = |base, target, ack, floor, diff: &[u8]| Message { base, target, ack, floor, diff: diff.to_vec() };
    let cases: [(&[u8], Result<(Message, &[u8]), Bad>); 5] = [
        (b"\x3a\x01p\x32\x01d\x28\x04\x20\x03\x18\x02\x10\x01\x08\x02", Ok((m(1, 2, 3, 4, b"d"), b"p"))),
        (b"\x08\x02\x45\x00\x00\x00\x00\x58\x01", Ok((m(0, 0, 0, 0, b""), b""))),
        (b"\x08\x03", Err(Bad::Version(3))),
        (b"", Err(Bad::Version(0))),
        (b"\x08\x02\x12\x00", Err(Bad::Malformed)),
    ];
    for (data, expected) in cases {
        assert_eq!(decode(data), expected, "{data:x?}");
    }
}

/// Random messages (numbers of every size, diffs and padding of random length): encoding then decoding gives them back.
#[test]
fn round_trip() {
    let mut rng = Rng(30);
    for _ in 0..2000 {
        let mut n = || rng.next() >> rng.below(64);
        let (base, target, ack, floor) = (n(), n(), n(), n());
        let m = Message { base, target, ack, floor, diff: rng.blob(300) };
        let padding = rng.blob(17);
        let mut data = Vec::new();
        encode(&m, &padding, &mut data);
        assert_eq!(decode(&data), Ok((m, padding.as_slice())));
    }
}
