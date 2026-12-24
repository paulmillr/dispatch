//! A control stream is another program's output: whatever it says, the adapter holds bounded state, makes keys only of
//! tmux ids, and never builds a pane larger than tmux could have.
use super::*;
use crate::testing::backend;

/// A following adapter that knows its session, with a pane list asked for (as another client's `list-panes -s`).
fn listing() -> (Model, Tmux) {
    let mut model = Model::new();
    let mut tmux = Tmux::new(false, backend(&mut model, "tmux"));
    let mut out = Vec::new();
    tmux.receive(&mut model, Channel::Control, b"%session-changed $1 work", &mut out).unwrap();
    tmux.sent(Channel::Control, br##"list-panes -s -F "#{pane_id}|#{pane_width}|#{pane_height}""##);
    tmux.receive(&mut model, Channel::Control, b"%begin 1 1 1", &mut out).unwrap();
    (model, tmux)
}

fn panes(model: &Model) -> usize {
    model.nodes().values().filter(|node| matches!(node.body, Body::Pane(_))).count()
}

/// A reply listing more panes than node ids exist used to take every id and abort the helper (`every node id is in
/// use`); one stream now gets at most its share, and the model keeps ids for the host's own nodes.
#[test]
fn a_reply_naming_endless_panes_takes_a_bounded_share_of_the_model() {
    let (mut model, mut tmux) = listing();
    let mut out = Vec::new();
    for number in 0..70_000u32 {
        tmux.receive(&mut model, Channel::Control, format!("%{number}|80|24").as_bytes(), &mut out).unwrap();
    }
    tmux.receive(&mut model, Channel::Control, b"%end 1 1 1", &mut out).unwrap();
    assert_eq!(panes(&model), NODES - 1, "the session took one of the client's nodes");
    assert!(model.try_create("host", Body::Pane(Pane::default()), 0).is_some(), "the host can still make its own");
}

/// The model hands out its last ids only to the host's own nodes.
#[test]
fn a_full_model_refuses_rather_than_aborts() {
    let mut model = Model::new();
    let mut made = 0;
    while model.try_create(&format!("n{made}"), Body::Pane(Pane::default()), 0).is_some() { made += 1; }
    assert_eq!(made, usize::from(u16::MAX));
    let mut keys = Keys::default();
    assert_eq!(keys.bounded(&mut model, "%1", NODES, || ("x".into(), Body::Pane(Pane::default()))), None);
}

/// Only `%N`, `@N` and `$N` become keys: any other text a stream puts where an id goes names nothing, so nothing but a
/// tmux id ever reaches a command line as a target.
#[test]
fn only_tmux_ids_become_keys() {
    let (mut model, mut tmux) = listing();
    let mut out = Vec::new();
    for line in ["%7|80|24", "%8 x|80|24", "%|80|24", "%9`x`|80|24", "%-1|80|24", "%12345678901|80|24"] {
        tmux.receive(&mut model, Channel::Control, line.as_bytes(), &mut out).unwrap();
    }
    tmux.receive(&mut model, Channel::Control, b"%end 1 1 1", &mut out).unwrap();
    let keys: Vec<&str> = tmux.keys.ids().map(|(key, _)| key).collect();
    assert_eq!(keys, ["$1", "%7"]);
    for line in ["%window-add @2;x", "%layout-change x 0000,1x1,0,0,1 0000,1x1,0,0,1", "%output %1$(x) data"] {
        assert!(tmux.receive(&mut model, Channel::Control, line.as_bytes(), &mut out).is_err(), "{line}");
    }
    let mut other = Tmux::new(false, backend(&mut model, "tmux"));
    other.receive(&mut model, Channel::Control, b"%session-changed name;x work", &mut out).unwrap();
    assert_eq!(other.keys.ids().count(), 0, "a session that is not `$N` is not one");
}

/// tmux's largest window is 10000 cells a side: a larger pane size from a stream is not applied, and a layout with one
/// is malformed, so no terminal of 65535 x 65535 cells is ever asked for.
#[test]
fn sizes_past_tmuxs_largest_window_never_reach_the_model() {
    let (mut model, mut tmux) = listing();
    let mut out = Vec::new();
    tmux.receive(&mut model, Channel::Control, b"%3|65535|65535", &mut out).unwrap();
    tmux.receive(&mut model, Channel::Control, b"%4|120|40", &mut out).unwrap();
    tmux.receive(&mut model, Channel::Control, b"%end 1 1 1", &mut out).unwrap();
    let size = |key| match &model.node(tmux.keys.id(key).unwrap()).unwrap().body { Body::Pane(p) => (p.cols, p.rows), _ => unreachable!() };
    assert_eq!((size("%3"), size("%4")), ((0, 0), (120, 40)));
    let body = b"65535x65535,0,0,3";
    let sum = body.iter().fold(0u16, |sum, byte| sum.rotate_right(1).wrapping_add(u16::from(*byte)));
    let layout = [format!("{sum:04x},").into_bytes(), body.to_vec()].concat();
    assert!(matches!(layout::parse(&layout, &mut |_| Some(1)), Err(Error::Malformed)));
}

/// What a stream says before its session is known, and one reply block, are held only up to a bound: past it the
/// stream is malformed (its source ends), never an ever-growing buffer.
#[test]
fn early_lines_and_reply_blocks_are_bounded() {
    let mut model = Model::new();
    let mut tmux = Tmux::new(false, backend(&mut model, "tmux"));
    let mut out = Vec::new();
    let failed = (0..=EARLY).map(|_| tmux.receive(&mut model, Channel::Control, b"%unknown notification", &mut out)).any(|r| r.is_err());
    assert!(failed, "the early lines are bounded");
    let (mut model, mut tmux) = listing();
    let line = vec![b'x'; 1 << 20];
    let failed = (0..=REPLY >> 20).map(|_| tmux.receive(&mut model, Channel::Control, &line, &mut out)).any(|r| r.is_err());
    assert!(failed, "a reply block is bounded");
}

#[test]
fn layout_children_must_fit_their_immediate_parent() {
    for (body, valid) in [
        ("80x24,0,0{39x24,0,0,1,40x24,40,0,2}", true),
        ("80x24,0,0{39x24,0,0,1,10000x24,40,0,2}", false),
        ("80x24,0,0{39x24,0,0,1,40x24,40,0[40x10,39,0,2,40x13,40,11,3]}", false),
        ("80x24,0,0[80x10,0,0,1,80x14,0,11,2]", false),
    ] {
        let sum = body.bytes().fold(0u16, |sum, byte| sum.rotate_right(1).wrapping_add(u16::from(byte)));
        let text = format!("{sum:04x},{body}");
        assert_eq!(layout::parse(text.as_bytes(), &mut |id| id.try_into().ok()).is_ok(), valid, "{body}");
    }
}
