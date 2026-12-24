use super::*;
use crate::testing::Random;
use crate::{
    Agent, Axis, Backend, Body, Cell, Client, Kind, Layout, Pane, Root, Session, State, Window,
};

fn leaf(id: Id, x: u16, y: u16, cols: u16, rows: u16) -> Layout {
    Layout {
        x,
        y,
        cols,
        rows,
        cell: Cell::Pane(id),
    }
}

/// One unit of each kind with every field set (largest values, text outside ASCII, nested splits): each decodes to
/// itself, from among other bytes, and no cut of it decodes.
#[test]
fn every_field_survives() {
    let layout = Layout {
        cell: Cell::Split(
            Axis::Columns,
            vec![
                leaf(u16::MAX, 0, 0, 40, 10),
                Layout {
                    cell: Cell::Split(
                        Axis::Rows,
                        vec![leaf(2, 41, 0, 39, 4), leaf(3, 41, 5, 39, 5)],
                    ),
                    ..leaf(0, 41, 0, 39, 10)
                },
            ],
        ),
        ..leaf(0, u16::MAX, u16::MAX, u16::MAX, u16::MAX)
    };
    let units = [
        Unit {
            id: 0,
            version: Version::MAX,
            key: String::new(),
            body: Body::Root(Root {
                active: Some(8),
                backends: vec![8, u16::MAX],
            }),
            versions: vec![Version::MAX, 0],
        },
        Unit {
            id: 8,
            version: 9,
            key: "tmux:server:501:4321:[1700000000, 0]".into(),
            body: Body::Backend(Backend {
                kind: "tmux".into(),
                label: "tmux (default)".into(),
                external: true,
                active: None,
                sessions: vec![9],
            }),
            versions: vec![7],
        },
        Unit {
            id: 9,
            version: 7,
            key: "$1".into(),
            body: Body::Session(Session {
                name: "會話 ✓".into(),
                active: None,
                windows: vec![4],
                clients: vec![Client {
                    name: "/dev/ttys004".into(),
                    cols: 300,
                    rows: 90,
                }],
                detached: true,
            }),
            versions: vec![7],
        },
        Unit {
            id: 4,
            version: 7,
            key: "$1:@4".into(),
            body: Body::Window(Window {
                name: String::new(),
                active: Some(3),
                zoomed: true,
                flags: u8::MAX,
                layout: Some(layout),
                renamed: true,
                detached: true,
            }),
            versions: vec![1, 2, 7],
        },
        Unit {
            id: u16::MAX,
            version: 1,
            key: "term_65e1d43648eb41".into(),
            body: Body::Pane(Pane {
                title: "✳ claude".into(),
                command: "node".into(),
                directory: "/srv/project".into(),
                tty: "/dev/ttys004".into(),
                detached: true,
                cols: u16::MAX,
                rows: 0,
                flags: 5,
                agent: Some(Agent {
                    state: State::Blocked,
                    kind: Some(Kind::Question),
                    progress: Some(100),
                    app: "claude".into(),
                    message: "Needs input".into(),
                }),
                chat: Some(u64::MAX - 1),
            }),
            versions: vec![],
        },
    ];
    for unit in units {
        let mut bytes = vec![];
        unit.encode(&mut bytes);
        let length = bytes.len();
        assert_eq!(Unit::decode(&bytes), Some((unit.clone(), length)));
        assert!((0..length).all(|cut| Unit::decode(&bytes[..cut]).is_none()));
        bytes.extend_from_slice(b"\x00next");
        assert_eq!(Unit::decode(&bytes), Some((unit, length)));
    }
}

/// A unit of another format (an older encoder's, a newer one's) is not read as one: the format is in its kind byte.
#[test]
fn only_this_format_is_read() {
    let unit = Unit {
        id: 1,
        version: 2,
        key: "$1".into(),
        body: Body::Session(Session::default()),
        versions: vec![],
    };
    let mut bytes = vec![];
    unit.encode(&mut bytes);
    // id, version, key (its length, its bytes), then the kind byte.
    let at = 3 + unit.key.len();
    assert_eq!(bytes[at] >> 3, Unit::FORMAT);
    for format in 0..32u8 {
        bytes[at] = format << 3 | bytes[at] & 7;
        let read = Unit::decode(&bytes).map(|(unit, _)| unit);
        assert_eq!(read, (format == Unit::FORMAT).then(|| unit.clone()));
    }
}

/// Random bytes give None or some unit, never a panic, and never
/// claim more bytes than given.
#[test]
fn any_bytes_are_safe() {
    let mut random = Random::new(11);
    for _ in 0..100_000 {
        let bytes: Vec<u8> = (0..random.below(64))
            .map(|_| random.below(256) as u8)
            .collect();
        if let Some((_, length)) = Unit::decode(&bytes) {
            assert!(length <= bytes.len());
        }
    }
}
