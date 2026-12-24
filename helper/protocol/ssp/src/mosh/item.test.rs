use super::*;
use crate::fixture::{captures, example};
use crate::mosh::message;
use crate::transport::Role;

/// The diffs of the spec's example messages decode to the items section 16 describes.
#[test]
fn example_diffs() {
    let (_, layers) = example();
    let diffs: Vec<Vec<Item>> = layers.iter().map(|l| decode(&message::decode(&l.message).unwrap().0.diff).unwrap()).collect();
    let host = b"\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[?25l\x1b[K\n\x1b[K\n\x1b[K\n\x1b[K\n\x1b[K\x1b[1;1H\x1b[?25h\x1b[0m\x1b[?2004l\x1b[?1003l\x1b[?1002l\x1b[?1001l\x1b[?1000l\x1b[?1004l\x1b[?1015l\x1b[?1006l\x1b[?1005l";
    assert_eq!(diffs, [
        vec![Item::Resize(20, 5)],
        vec![Item::Resize(20, 5), Item::Bytes(host.to_vec())],
        vec![Item::Bytes(b"hi".to_vec())],
        vec![Item::Echo(4), Item::Bytes(b"hi".to_vec())],
        vec![],
    ]);
}

/// Every diff in every capture, both directions: decoding then encoding gives the same bytes.
#[test]
fn corpus_diffs() {
    let mut count = 0;
    for c in captures() {
        for side in [Role::Client, Role::Server] {
            for m in c.messages(side) {
                let diff = message::decode(&m).unwrap().0.diff;
                let mut again = Vec::new();
                encode(&decode(&diff).unwrap(), &mut again);
                assert_eq!(again, diff, "{} {side:?}", c.name);
                count += 1;
            }
        }
    }
    assert!(count > 1000, "{count}");
}

/// Items with several kinds count as the first of bytes, resize, echo; empty items are skipped; repeated scalars keep
/// the last value; wrong wire types and sizes outside 1..=4096 are malformed.
#[test]
fn forms() {
    let item = |body: &[u8]| [&[0x0a, body.len() as u8][..], body].concat();
    let cases: Vec<(Vec<u8>, Result<Vec<Item>, Malformed>)> = vec![
        (item(b"\x1a\x04\x28\x14\x30\x05\x12\x03\x22\x01x"), Ok(vec![Item::Bytes(b"x".to_vec())])),
        (item(b"\x3a\x02\x40\x07\x1a\x04\x28\x14\x30\x05"), Ok(vec![Item::Resize(20, 5)])),
        (item(b""), Ok(vec![])),
        (item(b"\x12\x00"), Ok(vec![Item::Bytes(vec![])])),
        (item(b"\x3a\x04\x40\x07\x40\x09"), Ok(vec![Item::Echo(9)])),
        (item(b"\x1a\x02\x28\x14"), Err(Malformed)),
        (item(b"\x1a\x04\x28\x00\x30\x05"), Err(Malformed)),
        (item(b"\x1a\x06\x28\x80\x80\x04\x30\x05"), Err(Malformed)),
        (item(b"\x10\x01"), Err(Malformed)),
        (b"\x08\x01".to_vec(), Err(Malformed)),
        (b"\x10\x01".to_vec(), Ok(vec![])),
    ];
    for (diff, expected) in cases {
        assert_eq!(decode(&diff), expected, "{diff:x?}");
    }
}

#[test]
fn resize_limits_apply_to_both_dimensions_and_their_product() {
    for (cols, rows, valid) in [(4096, 64, true), (65, 4096, false), (4096, 4096, false), (65535, 65535, false)] {
        let mut diff = Vec::new();
        encode(&[Item::Resize(cols, rows)], &mut diff);
        assert_eq!(decode(&diff).is_ok(), valid);
    }
}
