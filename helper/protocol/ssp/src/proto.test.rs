use super::*;
use crate::fixture::{Rng, example};

fn decode(data: &[u8]) -> Result<Vec<(u32, Value<'_>)>, Malformed> {
    Fields(data).collect()
}

fn encode(fields: &[(u32, Value)]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(field, value) in fields {
        match value {
            Value::Varint(v) => uint(&mut out, field, v),
            Value::Bytes(b) => bytes(&mut out, field, b),
            Value::Other => unreachable!(),
        }
    }
    out
}

/// The spec's example messages: the fields section 16 lists, and re-encoding gives the same bytes.
#[test]
fn example_messages() {
    let (_, layers) = example();
    let shown: Vec<_> = layers.iter().map(|l| (l.number, decode(&l.message).unwrap())).collect();
    fn fields<'a>(base: u64, target: u64, ack: u64, floor: u64, diff: &'a [u8], padding: &'a [u8]) -> Vec<(u32, Value<'a>)> {
        let numbers = [2, base, target, ack, floor].map(Value::Varint);
        let mut f: Vec<(u32, Value)> = (1..).zip(numbers).collect();
        f.extend([(6, Value::Bytes(diff)), (7, Value::Bytes(padding))]);
        f
    }
    let max = u64::MAX;
    assert_eq!(shown, [
        (0, fields(0, 1, 0, 0, b"\x0a\x06\x1a\x04\x28\x14\x30\x05", b"\x07\x14\xcd\x1f\x92\x13")),
        (1, fields(0, 1, 1, 0, &layers[1].message[13..156], b"\x7b")),
        (5, fields(2, 4, 2, 2, b"\x0a\x06\x12\x04\x22\x02hi", b"\x09\x5b\xdd\xd7\xeb\x9e\x07")),
        (7, fields(2, 4, 4, 2, b"\x0a\x04\x3a\x02\x40\x04\x0a\x06\x12\x04\x22\x02hi", b"\x4e\xa6\x76\x43")),
        (18, fields(8, max, 10, 8, b"", b"\x4e\xe4\x66\x85\x70\x7b\x9f\x19\x3f")),
    ]);
    for l in &layers {
        assert_eq!(encode(&decode(&l.message).unwrap()), l.message, "datagram {}", l.number);
    }
}

/// Random messages of varint and bytes fields survive encode then decode; the length helpers agree with the writer.
#[test]
fn round_trip() {
    let mut rng = Rng(3);
    for _ in 0..2000 {
        let data: Vec<Vec<u8>> = (0..rng.below(8)).map(|_| { let n = rng.below(300) as usize; rng.bytes(n) }).collect();
        let fields: Vec<(u32, Value)> = data.iter().map(|d| {
            let field = 1 + rng.below((1 << 29) - 1) as u32;
            let v = rng.next() >> rng.below(64);
            (field, if rng.below(2) == 0 { Value::Varint(v) } else { Value::Bytes(d) })
        }).collect();
        let bytes = encode(&fields);
        assert_eq!(decode(&bytes), Ok(fields.clone()));
        let lens: usize = fields.iter().map(|&(f, v)| match v {
            Value::Varint(v) => varint_len(u64::from(f) << 3) + varint_len(v),
            Value::Bytes(b) => bytes_len(f, b.len()),
            Value::Other => 0,
        }).sum();
        assert_eq!(lens, bytes.len());
    }
}

/// Every kind of malformed input, and the fixed kinds passed as `Other`.
#[test]
fn malformed() {
    let cases: [(&[u8], Result<Vec<(u32, Value)>, Malformed>); 12] = [
        (b"", Ok(vec![])),
        (b"\x08\x96\x01", Ok(vec![(1, Value::Varint(150))])),
        (b"\x08\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01", Ok(vec![(1, Value::Varint(u64::MAX))])),
        (b"\x08\xff\xff\xff\xff\xff\xff\xff\xff\xff\x02", Err(Malformed)),
        (b"\x08\xff\xff\xff\xff\xff\xff\xff\xff\xff\x81\x00", Err(Malformed)),
        (b"\x08\x96", Err(Malformed)),
        (b"\x12\x03ab", Err(Malformed)),
        (b"\x09\x01\x02\x03\x04\x05\x06\x07\x08\x15\x01\x02\x03\x04\x18\x01", Ok(vec![(1, Value::Other), (2, Value::Other), (3, Value::Varint(1))])),
        (b"\x0b\x0c", Err(Malformed)),
        (b"\x0e\x00", Err(Malformed)),
        (b"\x00\x00", Err(Malformed)),
        (b"\x80\x80\x80\x80\x10\x00", Err(Malformed)),
    ];
    for (input, expected) in cases {
        assert_eq!(decode(input), expected, "{input:x?}");
    }
    assert_eq!([0, 1, 4096, 4097, 65535].map(|v| size(Value::Varint(v))), [Err(Malformed), Ok(1), Ok(4096), Err(Malformed), Err(Malformed)]);
}
