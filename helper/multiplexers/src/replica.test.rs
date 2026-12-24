use super::*;
use crate::model::Model;
use crate::node::{Axis, Backend, Body, Cell, Layout, Pane, Session, Window};
use crate::testing::{History, Random};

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
fn window(name: &str, active: Id, layout: Layout) -> Body {
    Body::Window(Window {
        name: name.into(),
        active: Some(active),
        layout: Some(layout),
        ..Window::default()
    })
}

/// Repeated and older units change nothing.
#[test]
fn stale_and_repeated_units_are_ignored() {
    let mut model = Model::new();
    let k = model.backend("k", Backend::default());
    let s = model.create("s", Body::Session(Session::default()));
    model.edit(k, |backend: &mut Backend| backend.sessions.push(s));
    model.commit();
    let first = model.changes(0);
    model.set(s, |s: &mut Session| &mut s.name, "renamed");
    model.commit();
    let mut replica = Replica::new();
    let second = model.changes(0);
    let units = first.iter().chain(&second).chain(&first);
    let shown: Vec<bool> = units.map(|unit| replica.apply(unit.clone())).collect();
    assert_eq!(
        shown,
        [false, false, true, false, false, true, false, false, false]
    );
    assert_eq!(replica.snapshot(), Some(model.snapshot()));
}

/// The case a formal model of the old receiver found, every way it can arrive: session 1 leaves its backend, its
/// window drops a pane while out of the tree, the session comes back. Every subset of the units sent, in random
/// orders and with repeats: only trees the model had, never an older one than before.
#[test]
fn any_subset_in_any_order_shows_only_trees_the_model_had() {
    let mut model = Model::new();
    let mut history = History::default();
    let (a, b) = (
        model.create("a", pane("a", 10, 10)),
        model.create("b", pane("b", 10, 10)),
    );
    let layout = Layout {
        cell: Cell::Split(
            Axis::Columns,
            vec![leaf(a, 0, 0, 10, 10), leaf(b, 11, 0, 10, 10)],
        ),
        ..leaf(a, 0, 0, 21, 10)
    };
    let w = model.create("w", window("w", a, layout));
    let one = Session {
        windows: vec![w],
        ..Session::default()
    };
    let one = model.create("one", Body::Session(one));
    let two = model.create("two", Body::Session(Session::default()));
    let k = model.backend("k", Backend::default());
    model.edit(k, |backend: &mut Backend| backend.sessions = vec![one, two]);
    model.commit();
    history.record(&model);
    let mut units = model.changes(0);
    model.edit(k, |backend: &mut Backend| backend.sessions = vec![two]);
    model.commit();
    history.record(&model);
    units.extend(model.changes(2));
    model.update(w, |body| body.detach(b));
    model.commit();
    history.record(&model);
    units.extend(model.changes(3));
    model.edit(k, |backend: &mut Backend| backend.sessions.push(one));
    model.commit();
    history.record(&model);
    units.extend(model.changes(3));
    assert_eq!(units.len(), 14);
    let mut random = Random::new(7);
    for subset in 0..1u32 << units.len() {
        for _ in 0..2 {
            let mut picked: Vec<&Unit> = (units.iter().enumerate())
                .filter(|(at, _)| subset >> at & 1 == 1)
                .flat_map(|(_, unit)| [unit].repeat(1 + random.chance(20) as usize))
                .collect();
            for at in (1..picked.len()).rev() {
                picked.swap(at, random.below(at + 1));
            }
            let (mut replica, mut shown) = (Replica::new(), 0);
            for unit in picked {
                replica.apply(unit.clone());
                shown = history.check(&replica, shown);
            }
        }
    }
}

/// A unit naming a child twice, or a child of the wrong kind, makes no tree: it is never shown.
#[test]
fn only_trees_are_shown() {
    let mut model = Model::new();
    let s = model.backend("k", Backend::default());
    model.commit();
    let mut replica = Replica::new();
    for unit in model.changes(0) {
        replica.apply(unit);
    }
    let [mut twice, mut wrong] = [0, 1].map(|_| model.changes(0)[0].clone());
    twice.version = 3;
    twice.versions.push(2);
    if let Body::Root(root) = &mut twice.body {
        root.backends.push(s);
    }
    wrong.version = 4;
    wrong.body = window("w", s, leaf(s, 0, 0, 1, 1));
    assert_eq!((replica.apply(twice), replica.apply(wrong)), (false, false));
    assert_eq!(replica.snapshot(), Some(model.snapshot()));
}

/// Random edits of every kind, committed at random points: the model stays whole at every step, and its history
/// delivered with loss, delay and reordering never gives a receiver a state the model did not have.
#[test]
fn random_edits_any_delivery() {
    for seed in 0..40 {
        let mut random = Random::new(100 + seed);
        let mut model = Model::new();
        let mut history = History::default();
        history.record(&model);
        for _ in 0..300 {
            edit(&mut model, &mut random);
            if random.chance(40) {
                model.commit();
                history.record(&model);
            }
        }
        model.commit();
        history.record(&model);
        history.in_order();
        for round in 0..3 {
            history.deliver(&mut Random::new(seed * 10 + round), &model);
        }
    }
}

fn of(model: &Model, kind: fn(&Body) -> bool) -> Vec<Id> {
    model
        .nodes()
        .iter()
        .filter(|(_, node)| kind(&node.body))
        .map(|(id, _)| *id)
        .collect()
}

fn edit(model: &mut Model, random: &mut Random) {
    let backends = of(model, |b| matches!(b, Body::Backend(_)));
    let sessions = of(model, |b| matches!(b, Body::Session(_)));
    let windows = of(model, |b| matches!(b, Body::Window(_)));
    let panes = of(model, |b| matches!(b, Body::Pane(_)));
    let pick = |random: &mut Random, list: &[Id]| list.get(random.below(list.len())).copied();
    let size = |random: &mut Random| (1 + random.below(200) as u16, 1 + random.below(60) as u16);
    match random.below(10) {
        // A session in a backend, sometimes a new backend.
        0 => {
            let Some(k) = pick(random, &backends).filter(|_| random.chance(80)) else {
                model.backend("k", Backend::default());
                return;
            };
            let s = model.create(
                "s",
                Body::Session(Session {
                    name: "s".into(),
                    ..Session::default()
                }),
            );
            model.edit(k, |backend: &mut Backend| {
                backend.sessions.push(s);
                backend.active = Some(s);
            });
        }
        1 => {
            let Some(s) = pick(random, &sessions) else {
                return;
            };
            let (cols, rows) = size(random);
            let p = model.create("p", pane("p", cols, rows));
            let w = model.create("w", window("w", p, leaf(p, 0, 0, cols, rows)));
            model.update(s, |body| {
                if let Body::Session(session) = body {
                    session.windows.insert(0, w);
                    session.active = Some(w);
                }
            });
        }
        // Split a window, with a new pane or one taken from anywhere (a move).
        2 | 3 => {
            let Some(w) = pick(random, &windows) else {
                return;
            };
            let p = match pick(random, &panes).filter(|_| random.chance(50)) {
                Some(p) => p,
                None => {
                    let (cols, rows) = size(random);
                    model.create("p", pane("p", cols, rows))
                }
            };
            model.update(w, |body| {
                if let Body::Window(window) = body {
                    let old = window
                        .layout
                        .clone()
                        .and_then(|layout| layout.retain(&mut |id| id != p));
                    let new = leaf(p, 0, 0, 10, 10);
                    window.layout = Some(match old {
                        Some(old) => Layout {
                            cell: Cell::Split(
                                Axis::Rows,
                                vec![old.clone(), Layout { y: 11, ..new }],
                            ),
                            ..old
                        },
                        None => new,
                    });
                    window.active = Some(p);
                }
            });
        }
        // Drop a pane from its window without placing it (detached).
        4 => {
            let Some(w) = pick(random, &windows) else {
                return;
            };
            let Some(Body::Window(window)) = model.node(w).map(|node| node.body.clone()) else {
                return;
            };
            let Some(p) = window
                .layout
                .as_ref()
                .and_then(|layout| pick(random, &layout.panes()))
            else {
                return;
            };
            model.update(w, |body| body.detach(p));
        }
        5 => {
            let all: Vec<Id> = sessions
                .iter()
                .chain(&windows)
                .chain(&panes)
                .copied()
                .collect();
            if let Some(id) = pick(random, &all) {
                model.remove(id);
            }
        }
        6 => {
            let all: Vec<Id> = sessions
                .iter()
                .chain(&windows)
                .chain(&panes)
                .copied()
                .collect();
            let Some(id) = pick(random, &all) else { return };
            let name = format!("n{}", random.below(5));
            model.update(id, |body| match body {
                Body::Session(session) => session.name = name,
                Body::Window(window) => window.name = name,
                Body::Pane(pane) => pane.title = name,
                Body::Backend(backend) => backend.label = name,
                Body::Root(_) => {}
            });
        }
        7 => {
            let Some(p) = pick(random, &panes) else {
                return;
            };
            let (cols, rows) = size(random);
            model.update(p, |body| {
                if let Body::Pane(pane) = body {
                    (pane.cols, pane.rows) = (cols, rows);
                }
            });
        }
        // List a child again: a session's window, or a window's pane as one more leaf.
        8 => {
            let Some(w) = pick(random, &windows) else {
                return;
            };
            let Some(s) = model.node(w).and_then(|node| node.parent) else {
                return;
            };
            model.update(s, |body| {
                if let Body::Session(session) = body {
                    session.windows.push(w);
                }
            });
            model.update(w, |body| {
                if let Body::Window(Window {
                    layout: Some(layout),
                    ..
                }) = body
                    && let Some(p) = layout.panes().first().copied()
                {
                    *layout = Layout {
                        cell: Cell::Split(Axis::Columns, vec![layout.clone(), leaf(p, 0, 0, 1, 1)]),
                        ..*layout
                    };
                }
            });
        }
        // Move a session to another backend.
        _ if random.chance(30) => {
            let (Some(s), Some(k)) = (pick(random, &sessions), pick(random, &backends)) else {
                return;
            };
            model.edit(k, |backend: &mut Backend| backend.sessions.push(s));
        }
        _ => {
            // Move a window to another session.
            let (Some(w), Some(s)) = (pick(random, &windows), pick(random, &sessions)) else {
                return;
            };
            model.update(s, |body| {
                if let Body::Session(session) = body {
                    session.windows.retain(|id| *id != w);
                    session.windows.push(w);
                }
            });
        }
    }
}
