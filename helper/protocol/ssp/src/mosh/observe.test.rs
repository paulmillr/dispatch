use super::*;
use crate::sync::observe::{Action, Event};
use std::cell::RefCell;
use std::rc::Rc;

struct Replay<L, R> {
    engine: Option<Engine<L, R>>,
    init: fn(&L, &R) -> (L, R),
    edit: fn(&L, &mut L),
    counts: [usize; 6],
}

impl<L: State, R: State> Replay<L, R> {
    fn new(init: fn(&L, &R) -> (L, R), edit: fn(&L, &mut L)) -> Self {
        Self { engine: None, init, edit, counts: [0; 6] }
    }

    fn event(&mut self, event: Event<'_, L, R>) {
        let now = event.now;
        if let Action::Open { config, local, remote } = event.action {
            assert!(self.engine.is_none());
            let (local, remote) = (self.init)(local, remote);
            self.engine = Some(Engine::new(*config, local, remote, now));
            self.counts[0] += 1;
            return;
        }
        let engine = self.engine.as_mut().unwrap();
        let index = match event.action {
            Action::Local(state) => {
                (self.edit)(state, &mut engine.local_mut(now));
                1
            }
            Action::Receive { message, result } => {
                assert_eq!(engine.receive(now, message), result);
                2
            }
            Action::Poll { srtt, rto, message } => {
                assert_eq!(engine.poll(now, srtt, rto).as_ref(), message);
                3
            }
            Action::Wake => { engine.wake(now); 4 }
            Action::Shutdown => { engine.shutdown(now); 5 }
            Action::Open { .. } => unreachable!(),
        };
        self.counts[index] += 1;
    }
}

/// Real caller input and traffic through both ordinary and observed sessions. Every event also runs an independent
/// pure engine: complete poll instructions and receive results agree, including empty polls and bad arrivals.
#[test]
fn corpus() {
    for capture in captures() {
        let key = Key::parse(&capture.key).unwrap();
        let size = capture.lines.iter().find_map(|line| match line {
            Line::Size { cols, rows, .. } => Some((*cols, *rows)),
            _ => None,
        }).unwrap();
        let client = Rc::new(RefCell::new(Replay::new(
            |_: &Input, remote: &Terminal<Page>| (Input::default(), remote.clone()),
            |state, local| {
                let mut diff = Vec::new();
                state.diff(local, &mut diff);
                if !diff.is_empty() { local.apply(&diff).unwrap(); }
            },
        )));
        let server = Rc::new(RefCell::new(Replay::new(
            |local: &Terminal<Page>, _: &Input| (local.clone(), Input::default()),
            |state, local| *local = state.clone(),
        )));
        let c = client.clone();
        let s = server.clone();
        let mut a = Client::observed(&key, Page::new(80, 24), size, 0, 3, move |e| c.borrow_mut().event(e)).unwrap();
        let mut b = Client::new(&key, Page::new(80, 24), size, 0, 3).unwrap();
        let mut x = Server::observed(&key, Page::new(80, 24), 0, 4, move |e| s.borrow_mut().event(e)).unwrap();
        let mut y: Server<Page, String> = Server::new(&key, Page::new(80, 24), 0, 4).unwrap();
        let sent: std::collections::HashMap<usize, &[u8]> = capture.lines.iter().filter_map(|line| match line {
            Line::Send { id, data, .. } => Some((*id, &data[..])),
            _ => None,
        }).collect();
        let mut end = 0;
        for line in &capture.lines {
            let now = match line {
                Line::Keys { at, data } => { a.keys(at / 1000, data); b.keys(at / 1000, data); at / 1000 }
                Line::Size { at, cols, rows } => { a.resize(at / 1000, *cols, *rows); b.resize(at / 1000, *cols, *rows); at / 1000 }
                Line::Recv { at, id, side, from, tos, .. } => {
                    let now = at / 1000;
                    for data in [sent[id], &sent[id][..sent[id].len() / 2], sent[id]] {
                        if *side == Role::Client {
                            assert_eq!(a.receive(now, tos & 3 == 3, data), b.receive(now, tos & 3 == 3, data));
                        } else {
                            let (mut left, mut right) = (Vec::new(), Vec::new());
                            assert_eq!(x.receive(now, from.clone(), tos & 3 == 3, data, &mut left),
                                       y.receive(now, from.clone(), tos & 3 == 3, data, &mut right));
                            assert_eq!(left, right);
                        }
                    }
                    now
                }
                Line::Send { at, .. } => at / 1000,
                Line::Other => continue,
            };
            end = now;
            let (mut left, mut right) = (Vec::new(), Vec::new());
            assert_eq!(a.send(now, &mut left), b.send(now, &mut right));
            assert_eq!(left, right, "{}", capture.name);
            left.clear();
            right.clear();
            assert_eq!(x.send(now, &mut left), y.send(now, &mut right));
            assert_eq!(left, right, "{}", capture.name);
            assert_eq!((a.screen(), a.echo(), a.latest(), a.waiting(), a.deadline(now), a.status(now), a.counts()),
                       (b.screen(), b.echo(), b.latest(), b.waiting(), b.deadline(now), b.status(now), b.counts()));
            assert_eq!((x.number(), x.deadline(now), x.status(now), x.counts(), x.peer()),
                       (y.number(), y.deadline(now), y.status(now), y.counts(), y.peer()));
            let c = client.borrow();
            let s = server.borrow();
            let ce = c.engine.as_ref().unwrap();
            let se = s.engine.as_ref().unwrap();
            let input = |state: &Input| (state.len(), state.since(0));
            let facts = |engine: &Engine<Input, Terminal<Page>>| (
                input(engine.local()), input(engine.acked()), (engine.remote().0, engine.remote().1.clone()), engine.heard(), engine.success(),
                engine.newest(), engine.status(now), engine.give_up(), engine.deadline(now, a.rtt().0, a.rtt().1),
            );
            assert_eq!(facts(&a.session.engine), facts(ce));
            let facts = |engine: &Engine<Terminal<Page>, Input>| (
                engine.local().clone(), engine.acked().clone(), engine.remote().0, input(engine.remote().1),
                engine.heard(), engine.success(), engine.newest(), engine.status(now), engine.give_up(),
                engine.deadline(now, x.rtt().0, x.rtt().1),
            );
            assert_eq!(facts(&x.session.engine), facts(se));
        }
        for now in [end + 1, end + 2, end + 20_000] {
            a.stop(now);
            b.stop(now);
            x.shutdown(now);
            y.shutdown(now);
            let (mut left, mut right) = (Vec::new(), Vec::new());
            assert_eq!(a.send(now, &mut left), b.send(now, &mut right));
            assert_eq!(left, right);
            left.clear();
            right.clear();
            assert_eq!(x.send(now, &mut left), y.send(now, &mut right));
            assert_eq!(left, right);
        }
        for replay in [client.borrow().counts, server.borrow().counts] {
            assert_eq!(replay.map(|n| n > 0), [true; 6], "{}", capture.name);
        }
    }
}

#[test]
fn attachment() {
    let config = config(Role::Client);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    let _ = Engine::observed(config, Input::default(), Input::default(), 50, move |event| {
        if let Action::Open { config, local, remote } = event.action {
            s.borrow_mut().push((event.now, *config, local.since(0), remote.since(0)));
        } else {
            panic!("construction emitted another operation");
        }
    });
    assert_eq!(*seen.borrow(), [(50, config, vec![], vec![])]);
}

/// Repeat real typed input past the message limit. The observer must see the committed prefix first and the rest
/// only when acknowledgments release it; the pure engine sees every actual edit and produces identical messages.
#[test]
fn queued() {
    let capture = captures().remove(0);
    let key = Key::parse(&capture.key).unwrap();
    let bytes = capture.lines.iter().find_map(|line| match line {
        Line::Keys { data, .. } if !data.is_empty() => Some(data),
        _ => None,
    }).unwrap();
    let paste = bytes.repeat(MESSAGE / bytes.len() + 1);
    let replay = Rc::new(RefCell::new(Replay::new(
        |_: &Input, remote: &Terminal<Page>| (Input::default(), remote.clone()),
        |state, local| {
            let mut diff = Vec::new();
            state.diff(local, &mut diff);
            if !diff.is_empty() { local.apply(&diff).unwrap(); }
        },
    )));
    let edits = Rc::new(RefCell::new(Vec::new()));
    let (r, e) = (replay.clone(), edits.clone());
    let mut client = Client::observed(&key, Page::new(80, 24), (80, 24), 0, 1, move |event| {
        if let Action::Local(state) = &event.action {
            e.borrow_mut().push((event.now, state.len()));
        }
        r.borrow_mut().event(event);
    }).unwrap();
    let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 2).unwrap();
    let mut received = Vec::new();
    for now in 0..1000 {
        if now == 10 {
            client.keys(now, &paste);
            assert!(client.waiting());
        }
        let mut out = Vec::new();
        client.send(now, &mut out).unwrap();
        for data in out {
            let mut input = Vec::new();
            server.receive(now, (), false, &data, &mut input).unwrap();
            for item in input {
                if let Item::Bytes(data) = item { received.extend(data); }
            }
        }
        let mut out = Vec::new();
        server.send(now, &mut out).unwrap();
        for data in out { client.receive(now, false, &data).unwrap(); }
    }
    assert_eq!((received, client.waiting()), (paste.clone(), false));
    let edits = edits.borrow();
    assert_eq!((edits[0], edits[1].0, edits.last().unwrap().1),
               ((0, 1), 10, paste.len() as u64 + 1));
    assert!(edits[1].1 < edits.last().unwrap().1 && edits[1].0 < edits.last().unwrap().0);
}

#[test]
fn rejected() {
    let mut message = captures().into_iter().flat_map(|c| c.messages(Role::Client))
        .map(|data| message::decode(&data).unwrap().0)
        .find(|m| m.base == 0 && !m.diff.is_empty()).unwrap();
    let cut = (1..message.diff.len()).find(|&n| Input::default().apply(&message.diff[..n]).is_err()).unwrap();
    message.diff.truncate(cut);
    let counts = Rc::new(RefCell::new(Vec::new()));
    let c = counts.clone();
    let mut engine = Engine::observed(config(Role::Client), Input::default(), Input::default(), 0, move |event| c.borrow_mut().push(match event.action {
        Action::Open { .. } => "open",
        Action::Receive { result, .. } => { assert_eq!(result, Err(sync::Invalid)); "receive" }
        Action::Poll { message, .. } => if message.is_some() { "some" } else { "none" },
        Action::Wake => "wake",
        Action::Local(_) => "local",
        Action::Shutdown => "shutdown",
    }));
    assert_eq!(engine.receive(0, &message), Err(sync::Invalid));
    engine.poll(0, 10.0, 50);
    engine.poll(0, 10.0, 50);
    let _ = engine.local_mut(0);
    engine.wake(0);
    assert_eq!(*counts.borrow(), ["open", "receive", "some", "none", "local", "wake"]);
}
