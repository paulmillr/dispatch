use super::*;
use crate::testing::{Random, fixture};

fn write(value: Value, out: &mut Vec<u8>) {
    let items: Vec<Value> = value.array().collect();
    match value.kind() {
        Kind::Null => out.extend_from_slice(b"null"),
        Kind::Bool => out.extend_from_slice(if value.bool().unwrap() {
            b"true"
        } else {
            b"false"
        }),
        Kind::Number => out.extend_from_slice(value.bytes().unwrap()),
        Kind::String => string(out, value.bytes().unwrap()),
        Kind::Array | Kind::Object => {
            let object = value.kind() == Kind::Object;
            out.push(if object { b'{' } else { b'[' });
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(if object && index % 2 == 1 { b':' } else { b',' });
                }
                write(*item, out);
            }
            out.push(if object { b'}' } else { b']' });
        }
    }
}

/// Every line herdr sent or was sent, read and written back, is the same bytes; every cut of it is refused.
#[test]
fn every_herdr_line_round_trips() {
    let mut random = Random::new(6);
    let mut count = 0;
    for (_, _, line) in fixture("herdr-moves")
        .into_iter()
        .chain(fixture("herdr-frames"))
    {
        let json = parse(&line).unwrap();
        let mut out = Vec::new();
        write(json.root(), &mut out);
        assert_eq!(
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&line)
        );
        let cut = random.below(line.len());
        assert_eq!(parse(&line[..cut]).err(), Some(Error::Malformed));
        count += 1;
    }
    assert!(count > 300);
}

/// The fields a frame is read by, from the first recorded frame.
#[test]
fn accessors_read_a_frame() {
    let line = fixture("herdr-frames").into_iter().find(|r| r.0).unwrap().2;
    let json = parse(&line).unwrap();
    let frame = json.root();
    let field = |key| frame.get(key).unwrap();
    let read = (
        field("type").str(),
        field("encoding").str(),
        field("seq").u64(),
        field("width").u64(),
        field("height").u64(),
        field("full").bool(),
        field("bytes").bytes().map(<[u8]>::len),
        frame.get("missing").map(Value::kind),
    );
    assert_eq!(
        read,
        (
            Some("terminal.frame"),
            Some("ansi"),
            Some(1),
            Some(146),
            Some(44),
            Some(true),
            Some(9128),
            None
        )
    );
}
