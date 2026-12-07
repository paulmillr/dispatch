use super::*;

fn version(frames: &str) -> String {
    format!(r#"{{"version": 2, "frames": [{frames}]}}"#)
}

/// The append-only rule: a version may add frames and fields at the end; nothing else.
#[test]
fn append_only() {
    let old = read(r#"{"version": 1, "frames": [{"id": 1, "name": "ack", "fields": [{"name": "largest", "type": "varint"}]}]}"#, 1).unwrap();
    let cases = [
        (r#"{"id": 1, "name": "ack", "fields": [{"name": "largest", "type": "varint"}, {"name": "set", "type": "bytes"}]}, {"id": 2, "name": "ping", "fields": []}"#, Ok(())),
        (r#"{"id": 2, "name": "ping", "fields": []}"#, Err("ack was removed")),
        (r#"{"id": 2, "name": "ack", "fields": [{"name": "largest", "type": "varint"}]}"#, Err("ack: its id changed")),
        (r#"{"id": 1, "name": "ack", "ack": true, "fields": [{"name": "largest", "type": "varint"}]}"#, Err("ack: whether it is an acknowledgment changed")),
        (r#"{"id": 1, "name": "ack", "fields": [{"name": "largest", "type": "u16"}]}"#, Err("ack: fields changed (only appending is allowed)")),
        (r#"{"id": 1, "name": "ack", "fields": [{"name": "set", "type": "bytes"}, {"name": "largest", "type": "varint"}]}"#, Err("ack: fields changed (only appending is allowed)")),
    ];
    for (frames, expect) in cases {
        let new = read(&version(frames), 2).unwrap();
        assert_eq!(check(&old, &new), expect.map_err(String::from), "{frames}");
    }
}

/// Each file's own rules: unique ids and names, known types, names that are plain identifiers in every output.
#[test]
fn rules() {
    let bad = [
        (r#"{"id": 1, "name": "a", "fields": []}, {"id": 1, "name": "b", "fields": []}"#, "b: id or name used twice"),
        (r#"{"id": 1, "name": "a", "fields": [{"name": "x", "type": "float"}]}"#, "a.x: unknown type"),
        (r#"{"id": 1, "name": "a", "fields": [{"name": "x", "type": "[b]?"}]}"#, "a.x: unknown type"),
        (r#"{"id": 1, "name": "a", "fields": [{"name": "x", "type": "a"}]}"#, "a.x: unknown type"),
        (r#"{"id": 0, "name": "a", "fields": []}"#, "a frame id must be 1..255"),
        (r#"{"id": 1, "name": "a", "fields": [{"name": "default", "type": "u8"}]}"#, "a: bad field name"),
        (r#"{"id": 1, "name": "frame", "fields": []}"#, "frames: bad name"),
        (r#"{"id": 1, "name": "a", "fields": [{"name": "x", "type": "u8"}, {"name": "x", "type": "u8"}]}"#, "a.x: defined twice"),
    ];
    for (frames, error) in bad {
        assert_eq!(read(&version(frames), 2), Err(error.to_string()), "{frames}");
    }
    // A type holding itself other than through a list (directly, optionally, through another type) has no value.
    for (b, c) in [("b?", "u8"), ("c", "b"), ("c", "b?"), ("[b]?", "u8")] {
        let text = format!(r#"{{"version": 1, "frames": [{{"id": 1, "name": "a", "fields": [{{"name": "x", "type": "b"}}]}}],
            "types": [{{"name": "b", "fields": [{{"name": "y", "type": "{b}"}}]}}, {{"name": "c", "fields": [{{"name": "z", "type": "{c}"}}]}}]}}"#);
        let error = if b == "[b]?" { Ok(()) } else { Err("b: holds itself other than through a list".to_string()) };
        assert_eq!(read(&text, 1).map(|_| ()), error, "{b} {c}");
    }
    let text = r#"{"version": 1, "frames": [{"id": 3, "name": "a", "fields": [{"name": "x", "type": "[b?]"}]}],
        "types": [{"name": "b", "doc": "B.", "fields": [{"name": "y", "type": "u16"}, {"name": "z", "type": "[b]"}]}]}"#;
    let b = Kind::Message("b".into());
    let expect = Version::from([
        ("a".into(), Message { id: Some(3), name: "a".into(), doc: String::new(), ack: false,
            fields: vec![Field { name: "x".into(), kind: Kind::List(Box::new(Kind::Optional(Box::new(b.clone())))) }] }),
        ("b".into(), Message { id: None, name: "b".into(), doc: "B.".into(), ack: false,
            fields: vec![Field { name: "y".into(), kind: Kind::Scalar("u16") }, Field { name: "z".into(), kind: Kind::List(Box::new(b)) }] }),
    ]);
    assert_eq!(read(text, 1), Ok(expect));
}

/// The real definitions load, each version checked against the one before.
#[test]
fn definitions() {
    versions(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bin/src/udp/frames")).unwrap();
}
