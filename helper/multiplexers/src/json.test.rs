use super::*;
use crate::testing::{Random, script};

/// The topologies a recorded helper reported, as JSON.
fn topologies() -> Vec<Vec<u8>> {
    ["tmux-control", "tmux-layouts", "tmux-session", "tmux-find", "tmux-tui"]
        .iter()
        .flat_map(|name| script(name))
        .filter(|(direction, _, _)| direction == "app")
        .map(|(_, _, line)| line)
        .collect()
}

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

/// Every recorded topology, read and written back, is the same bytes; every cut of it is refused.
#[test]
fn every_recorded_document_round_trips() {
    let mut random = Random::new(6);
    let mut count = 0;
    for line in topologies() {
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
    assert!(count > 30);
}

/// The fields a topology is read by, from the first recorded one.
#[test]
fn accessors_read_a_topology() {
    let line = topologies().remove(0);
    let json = parse(&line).unwrap();
    let root = json.root();
    let nodes: Vec<_> = root.get("nodes").unwrap().array().collect();
    let pane = nodes[2];
    let size = pane.get("size").unwrap();
    assert_eq!(
        (
            root.get("backend").unwrap().u64(),
            nodes.len(),
            nodes[0].get("parent").map(Value::kind),
            nodes[1].get("renamed").unwrap().bool(),
            pane.get("kind").unwrap().str(),
            pane.get("cwd").unwrap().bytes(),
            size.get("columns").unwrap().u64(),
            size.get("rows").unwrap().u64(),
            root.get("missing").map(Value::kind),
        ),
        (
            Some(1),
            3,
            Some(Kind::Null),
            Some(false),
            Some("terminal"),
            Some(&b"/"[..]),
            Some(100),
            Some(35),
            None
        )
    );
}
