use super::*;
use crate::{ACTIVITY, ATTENTION, Agent, BELL, Backend, Kind, Replica, State};

#[test]
fn focus_resolves_any_container_and_missing_active_children() {
    let mut model = Model::new();
    let [s, w, a, b] = scene(&mut model);
    let ids = [ROOT, 5, s, w, a, b, u16::MAX];
    assert_eq!(ids.map(|id| model.resolve(id)), [Some(a), Some(a), Some(a), Some(a), Some(a), Some(b), None]);
    model.edit(w, |w: &mut Window| w.active = None);
    model.edit(s, |s: &mut Session| s.active = None);
    assert_eq!(ids.map(|id| model.resolve(id)), [Some(a), Some(a), Some(a), Some(a), Some(a), Some(b), None]);
    model.remove(a);
    model.commit();
    assert_eq!([s, w, b].map(|id| model.resolve(id)), [Some(b); 3]);
}

#[test]
fn divider_ratios_resize_whole_subtrees_in_both_axes() {
    let nested = split(Axis::Rows, vec![leaf(1, 0, 0, 40, 4), leaf(2, 0, 5, 40, 5)]);
    let layout = split(Axis::Columns, vec![nested, leaf(3, 41, 0, 39, 10)]);
    assert_eq!(layout.partition(0, 0.25), Some(vec![(1, 20, 4), (2, 20, 5), (3, 59, 10)]));
    assert_eq!(layout.partition(1, 0.75), Some(vec![(1, 40, 7), (2, 40, 2)]));
    assert_eq!(layout.partition(0, 0.0), Some(vec![(1, 1, 4), (2, 1, 5), (3, 78, 10)]));
    assert_eq!(layout.partition(0, 1.0), Some(vec![(1, 78, 4), (2, 78, 5), (3, 1, 10)]));
    assert_eq!([layout.partition(2, 0.5), layout.partition(0, f64::NAN), layout.partition(0, -0.1), layout.partition(0, 1.1)], [None, None, None, None]);
    assert_eq!(layout.sized(160, 20), Some(vec![(1, 80, 8), (2, 80, 11), (3, 79, 20)]));
    assert_eq!(layout.sized(2, 20), None);
}

fn pane(title: &str, cols: u16, rows: u16) -> Body {
    Body::Pane(Pane {
        title: title.into(),
        cols,
        rows,
        ..Pane::default()
    })
}
fn leaf(id: Id, x: u16, y: u16, cols: u16, rows: u16) -> Layout {
    Layout {
        x,
        y,
        cols,
        rows,
        cell: Cell::Pane(id),
    }
}
fn split(axis: Axis, children: Vec<Layout>) -> Layout {
    let last = children.last().unwrap();
    let (cols, rows) = (last.x + last.cols, last.y + last.rows);
    Layout {
        x: children[0].x,
        y: children[0].y,
        cols,
        rows,
        cell: Cell::Split(axis, children),
    }
}
fn window(name: &str, active: Id, layout: Layout) -> Body {
    Body::Window(Window {
        name: name.into(),
        active: Some(active),
        layout: Some(layout),
        ..Window::default()
    })
}

/// root -> backend "tmux:host" -> session "s" -> window "w" -> panes a | b, committed as version 2. Keys are the
/// names; the backend is node 5.
fn scene(model: &mut Model) -> [Id; 4] {
    let a = model.create("a", pane("a", 40, 10));
    let b = model.create("b", pane("b", 39, 10));
    let layout = split(
        Axis::Columns,
        vec![leaf(a, 0, 0, 40, 10), leaf(b, 41, 0, 39, 10)],
    );
    let w = model.create("w", window("w", a, layout));
    let session = Session {
        name: "s".into(),
        active: Some(w),
        windows: vec![w],
        ..Session::default()
    };
    let s = model.create("s", Body::Session(session));
    let Body::Backend(backend) = backend(s, vec![s]) else {
        unreachable!()
    };
    assert_eq!(model.backend("tmux:host", backend), 5);
    assert_eq!(model.commit(), 2);
    [s, w, a, b]
}

/// The backend `scene` makes, holding `sessions`.
fn backend(s: Id, sessions: Vec<Id>) -> Body {
    Body::Backend(Backend {
        kind: "tmux".into(),
        label: "tmux".into(),
        active: Some(s),
        sessions,
        ..Backend::default()
    })
}

#[test]
fn a_new_tree_is_one_step_of_whole_units() {
    let mut model = Model::new();
    let root = Unit {
        id: ROOT,
        version: 1,
        key: String::new(),
        body: Body::Root(Root::default()),
        versions: vec![],
    };
    assert_eq!(model.changes(0), vec![root]);
    let [s, w, a, b] = scene(&mut model);
    let layout = split(
        Axis::Columns,
        vec![leaf(a, 0, 0, 40, 10), leaf(b, 41, 0, 39, 10)],
    );
    let unit = |id, key: &str, body, versions| Unit {
        id,
        version: 2,
        key: key.into(),
        body,
        versions,
    };
    let session = Session {
        name: "s".into(),
        active: Some(w),
        windows: vec![w],
        ..Session::default()
    };
    let root = Root {
        active: Some(5),
        backends: vec![5],
    };
    let expected = vec![
        unit(ROOT, "", Body::Root(root), vec![2]),
        unit(5, "tmux:host", backend(s, vec![s]), vec![2]),
        unit(s, "s", Body::Session(session), vec![2]),
        unit(w, "w", window("w", a, layout), vec![2, 2]),
        unit(a, "a", pane("a", 40, 10), vec![]),
        unit(b, "b", pane("b", 39, 10), vec![]),
    ];
    assert_eq!(model.changes(0), expected);
    assert_eq!(model.changes(1), expected);
    assert_eq!(model.changes(2), vec![]);
    assert_eq!(
        model.events(),
        vec![Event::Resized(a, 40, 10), Event::Resized(b, 39, 10)]
    );
    // An edit that leaves the unit as it was is no step.
    model.update(w, |body| *body = body.clone());
    assert_eq!(model.commit(), 2);
    // A changed pane: every container up to the root names its new version.
    model.update(a, |body| *body = pane("renamed", 40, 10));
    assert_eq!(model.commit(), 3);
    let at = |unit: &Unit, versions| Unit {
        version: 3,
        versions,
        ..unit.clone()
    };
    let renamed = vec![
        at(&expected[0], vec![3]),
        at(&expected[1], vec![3]),
        at(&expected[2], vec![3]),
        at(&expected[3], vec![3, 2]),
        Unit {
            body: pane("renamed", 40, 10),
            ..at(&expected[4], vec![])
        },
    ];
    assert_eq!(model.changes(2), renamed);
}

/// A pane taken by another window leaves its old one in the same step; the old window keeps the rest of its layout.
/// The containers change, the moved pane does not: a receiver holds it already.
#[test]
fn a_move_changes_both_windows_not_the_pane() {
    let mut model = Model::new();
    let [s, w, a, b] = scene(&mut model);
    let c = model.create("c", pane("c", 80, 10));
    let v = model.create("v", window("v", c, leaf(c, 0, 0, 80, 10)));
    model.update(s, |body| {
        if let Body::Session(session) = body {
            session.windows.push(v)
        }
    });
    assert_eq!(model.commit(), 3);
    let layout = split(Axis::Rows, vec![leaf(c, 0, 0, 80, 5), leaf(b, 0, 6, 80, 4)]);
    model.update(v, |body| *body = window("v", c, layout.clone()));
    assert_eq!(model.commit(), 4);
    let unit = |id, key: &str, body, versions| Unit {
        id,
        version: 4,
        key: key.into(),
        body,
        versions,
    };
    let session = Session {
        name: "s".into(),
        active: Some(w),
        windows: vec![w, v],
        ..Session::default()
    };
    let root = Root {
        active: Some(5),
        backends: vec![5],
    };
    let moved = vec![
        unit(ROOT, "", Body::Root(root), vec![4]),
        unit(5, "tmux:host", backend(s, vec![s]), vec![4]),
        unit(s, "s", Body::Session(session), vec![4, 4]),
        unit(w, "w", window("w", a, leaf(a, 0, 0, 80, 10)), vec![2]),
        unit(v, "v", window("v", c, layout), vec![3, 2]),
    ];
    assert_eq!(model.changes(3), moved);
    assert_eq!(
        model.events(),
        vec![
            Event::Resized(a, 40, 10),
            Event::Resized(b, 39, 10),
            Event::Resized(c, 80, 10),
        ]
    );
}

/// Removing a window removes its panes (closed for the terminal side); a pane no container holds stays, without a
/// parent and out of the tree, until someone places or removes it. Placed again, it comes with a new version.
#[test]
fn removal_and_detached_nodes() {
    let mut model = Model::new();
    let [s, w, a, b] = scene(&mut model);
    model.update(w, |body| *body = window("w", a, leaf(a, 0, 0, 80, 10)));
    assert_eq!(model.commit(), 3);
    assert_eq!(model.node(b).map(|node| node.parent), Some(None));
    assert_eq!(
        model.to_string(),
        "0@3 \"\" root active=5 [5]\n  5@3 \"tmux:host\" backend \"tmux\" \"tmux\" active=4 [4]\n    \
         4@3 \"s\" session \"s\" active=3 [3]\n      3@3 \"w\" window \"w\" active=1 - 80x10+0+0:1\n        \
         1@2 \"a\" pane \"a\" 40x10 - command=\"\" directory=\"\"\n\
         unplaced 2@2 \"b\" pane \"b\" 39x10 - command=\"\" directory=\"\"\n"
    );
    model.events();
    model.remove(w);
    assert_eq!(model.commit(), 4);
    let session = Session {
        name: "s".into(),
        ..Session::default()
    };
    let root = Root {
        active: Some(5),
        backends: vec![5],
    };
    let unit = |id, version, key: &str, body, versions| Unit {
        id,
        version,
        key: key.into(),
        body,
        versions,
    };
    let removed = vec![
        unit(ROOT, 4, "", Body::Root(root.clone()), vec![4]),
        unit(5, 4, "tmux:host", backend(s, vec![s]), vec![4]),
        unit(s, 4, "s", Body::Session(session.clone()), vec![]),
    ];
    assert_eq!(model.changes(3), removed);
    assert_eq!(model.events(), vec![Event::Closed(a)]);
    let x = model.create("x", window("x", b, leaf(b, 0, 0, 39, 10)));
    model.edit(s, |session: &mut Session| session.windows.push(x));
    assert_eq!(model.commit(), 5);
    let placed = vec![
        unit(ROOT, 5, "", Body::Root(root), vec![5]),
        unit(5, 5, "tmux:host", backend(s, vec![s]), vec![5]),
        unit(
            s,
            5,
            "s",
            Body::Session(Session {
                windows: vec![x],
                ..session
            }),
            vec![5],
        ),
        unit(x, 5, "x", window("x", b, leaf(b, 0, 0, 39, 10)), vec![5]),
        unit(b, 5, "b", pane("b", 39, 10), vec![]),
    ];
    assert_eq!(model.changes(4), placed);
}

/// A container told to hold a child twice holds it once, where it first was: repeats change nothing.
#[test]
fn repeated_children_are_held_once() {
    let mut model = Model::new();
    let [s, w, a, _] = scene(&mut model);
    let before = model.to_string();
    model.edit(ROOT, |root: &mut Root| root.backends.push(5));
    model.edit(5, |backend: &mut Backend| backend.sessions.push(s));
    model.edit(s, |session: &mut Session| session.windows.insert(0, w));
    model.edit(w, |window: &mut Window| {
        if let Some(Layout {
            cell: Cell::Split(_, children),
            ..
        }) = &mut window.layout
        {
            children.push(leaf(a, 81, 0, 10, 10));
        }
    });
    assert_eq!((model.commit(), model.to_string()), (2, before));
}

#[test]
fn hints_and_flags() {
    let mut model = Model::new();
    let [_, w, a, b] = scene(&mut model);
    model.output(a).extend_from_slice(b"x");
    model.output(a).extend_from_slice(b"y");
    model.output(b).extend_from_slice(b"z");
    model.alert(b, BELL | ATTENTION);
    model.view(&[a], 7);
    model.output(a).extend_from_slice(b"w");
    // An agent reported for b: the hint carries its state.
    let blocked = Agent {
        state: State::Blocked,
        kind: Some(Kind::Question),
        app: "claude".into(),
        ..Agent::default()
    };
    model.edit(b, |p: &mut Pane| p.agent = Some(blocked));
    assert_eq!(model.commit(), 3);
    let flags = |id| match &model.node(id).unwrap().body {
        Body::Pane(pane) => pane.flags,
        _ => unreachable!(),
    };
    assert_eq!((flags(a), flags(b)), (0, ACTIVITY | BELL | ATTENTION));
    assert_eq!(
        model.events(),
        vec![
            Event::Resized(a, 40, 10),
            Event::Resized(b, 39, 10),
            Event::Output(a, b"xy".to_vec()),
            Event::Output(b, b"z".to_vec()),
            Event::Output(a, b"w".to_vec()),
        ]
    );
    let hints = [model.hint(a), model.hint(b), model.hint(w)];
    let expected = [
        Some(Hint {
            focused: true,
            shown: true,
            viewed: 7,
            flags: 0,
            agent: None,
        }),
        Some(Hint {
            focused: false,
            shown: false,
            viewed: 0,
            flags: ACTIVITY | BELL | ATTENTION,
            agent: Some(State::Blocked),
        }),
        None,
    ];
    assert_eq!(hints, expected);
    model.view(&[b], 9);
    assert_eq!(model.commit(), 4);
    let hints = [model.hint(a), model.hint(b)];
    let expected = [
        Some(Hint {
            focused: true,
            shown: false,
            viewed: 9,
            flags: 0,
            agent: None,
        }),
        Some(Hint {
            focused: false,
            shown: true,
            viewed: 9,
            flags: ATTENTION,
            agent: Some(State::Blocked),
        }),
    ];
    assert_eq!(hints, expected);
}

/// Seeing a pane suppresses activity noise, not a new bell or notification while the person watches it.
#[test]
fn bells_and_notifications_on_shown_panes_wait_for_a_visit() {
    let mut model = Model::new();
    let [_, _, a, _] = scene(&mut model);
    model.view(&[a], 7);
    model.alert(a, ACTIVITY | BELL | ATTENTION);
    model.commit();
    assert_eq!(model.hint(a), Some(Hint { focused: true, shown: true, viewed: 7, flags: BELL | ATTENTION, agent: None }));
}

/// Replayed visibility unions do not change pane state or visit clocks; only a person's action clears alerts.
#[test]
fn shared_visibility_and_explicit_visits_are_independent() {
    let mut model = Model::new();
    let [_, w, a, b] = scene(&mut model);
    model.alert(a, ACTIVITY | BELL | ATTENTION);
    model.commit();
    let before = model.snapshot();
    for panes in [vec![a], vec![a, b], vec![b], vec![a, b, w, Id::MAX]] {
        model.show(&panes);
        model.commit();
        assert_eq!(model.snapshot(), before);
    }
    assert_eq!([model.hint(a), model.hint(b)], [
        Some(Hint { focused: true, shown: true, viewed: 0, flags: ACTIVITY | BELL | ATTENTION, agent: None }),
        Some(Hint { focused: false, shown: true, viewed: 0, flags: 0, agent: None }),
    ]);
    model.visit(a, 7);
    model.commit();
    let visited = model.snapshot();
    model.show(&[b]);
    model.visit(a, 9);
    model.commit();
    assert_eq!(model.snapshot(), visited);
    assert_eq!([model.hint(a), model.hint(b)], [
        Some(Hint { focused: true, shown: false, viewed: 9, flags: ATTENTION, agent: None }),
        Some(Hint { focused: false, shown: true, viewed: 0, flags: 0, agent: None }),
    ]);
    model.output(b).extend_from_slice(b"visible");
    model.output(a).extend_from_slice(b"hidden");
    model.commit();
    assert_eq!([model.hint(a), model.hint(b)], [
        Some(Hint { focused: true, shown: false, viewed: 9, flags: ACTIVITY | ATTENTION, agent: None }),
        Some(Hint { focused: false, shown: true, viewed: 0, flags: 0, agent: None }),
    ]);
}

/// Ids come back after the u16 space wraps; a tree names its units by id and version, so a replica holding the old
/// node's unit does not take it for the new one.
#[test]
fn ids_wrap_and_trees_name_exact_versions() {
    let mut model = Model::new();
    let [_, w, a, b] = scene(&mut model);
    let mut replica = Replica::new();
    for unit in model.changes(0) {
        replica.apply(unit);
    }
    let old = model.snapshot();
    model.remove(a);
    let mut again = 0;
    for _ in 0..u16::MAX {
        again = model.create("again", pane("again", 40, 10));
        if again == a {
            break;
        }
        model.remove(again);
    }
    assert_eq!(again, a);
    let layout = split(
        Axis::Columns,
        vec![leaf(a, 0, 0, 40, 10), leaf(b, 41, 0, 39, 10)],
    );
    model.update(w, |body| *body = window("w", a, layout));
    assert_eq!(model.commit(), 3);
    let (new, rest): (Vec<Unit>, Vec<Unit>) =
        (model.changes(old.version).into_iter()).partition(|u| u.id == a);
    for unit in rest {
        replica.apply(unit);
    }
    assert_eq!(replica.snapshot().as_ref(), Some(&old));
    for unit in new {
        replica.apply(unit);
    }
    assert_eq!(replica.snapshot(), Some(model.snapshot()));
}

/// The receiver side of a move: without the old window's unit it keeps the old tree (the pane would be in two
/// windows); with it, the new one.
#[test]
fn a_replica_waits_for_every_unit_of_a_move() {
    let mut model = Model::new();
    let [s, w, _, b] = scene(&mut model);
    let mut replica = Replica::new();
    for unit in model.changes(0) {
        replica.apply(unit);
    }
    let before = model.snapshot();
    let c = model.create("c", pane("c", 80, 10));
    let layout = split(Axis::Rows, vec![leaf(c, 0, 0, 80, 5), leaf(b, 0, 6, 80, 4)]);
    let v = model.create("v", window("v", c, layout));
    model.update(s, |body| {
        if let Body::Session(session) = body {
            session.windows.push(v)
        }
    });
    assert_eq!(model.commit(), 3);
    let (old, rest): (Vec<Unit>, Vec<Unit>) =
        (model.changes(2).into_iter()).partition(|u| u.id == w);
    assert_eq!((old.len(), rest.len()), (1, 5));
    for unit in rest {
        replica.apply(unit);
    }
    assert_eq!(replica.snapshot().as_ref(), Some(&before));
    for unit in old {
        replica.apply(unit);
    }
    assert_eq!(replica.snapshot(), Some(model.snapshot()));
}
