//! A UDP view's history, filled by the app's receiver after its main view.
use super::*;
use state::Recovery;

/// What a UDP host sends for `value` on its `object`: its root and chunks.
fn sent(value: &api::PtyValue) -> Vec<Envelope> {
    State::new(0, &[]).send(value.update.object, &value.encoded(), Recovery::Ask).into_iter().map(|piece| {
        let value = api::Notify::Pty(carry(piece));
        let (part, notify) = value.id();
        Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() })
    }).collect()
}

fn class(e: &Envelope) -> crate::surface::Class { crate::surface::Class::of(e) }

/// Over UDP a view's object holds one value, so its host pushes no history (spec mosh.md:47 still wants the main view,
/// then everything else). The app's receiver reads it itself after the view: one sealed block at a time on objects of its
/// own, only once the view holds its newest state and owes no recovery, and gives the rows to the view, in order, as the
/// history a direct link pushes: below keys, commands and states (Class::Files). Each read closes. Find and scrolling
/// then cover the view's whole history in the app's own terminal. A viewer that reads history itself asks nothing. Its
/// objects stay below a viewer's own (relay::VIEWER), which share the link of a host typed in a pane.
#[test]
fn a_udp_views_history_follows_its_main_view_in_order() {
    let mut term = term::Term::new(term::Config { cols: 20, rows: 4, scrollback: 1 << 20, ..Default::default() });
    for n in 1..=300 { term.feed(format!("{n}\r\n").as_bytes()); }
    let view = state(&term, None, false);
    assert!(view.history_blocks.len() > 1 && view.history_end - view.history_start > 250, "several sealed blocks: {:?}", view.history_blocks);
    for fills in [true, false] {
        let open = api::PtyOpenParams { object: 60000, pane: 1, grid: None, above: None };
        let mut receiver = Receiver { fills, ..Default::default() };
        let opened = Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID, params: open.encoded() });
        assert_eq!(receiver.relay(opened.clone(), 0), Some(opened));
        // Nothing is read before the view's main state.
        receiver.fill(|_, _, _| panic!("no history before the main view"));
        let value = api::PtyValue { key: open.clone(), update: api::PtyUpdate { object: 60000, version: 7, state: Some(view.clone()), final_state: None, status: None }, history: None };
        let mut shown: Vec<Envelope> = sent(&value).into_iter().flat_map(|e| receiver.heard(0, e, 0)).collect();
        assert!(shown.iter().any(|e| class(e) == crate::surface::Class::State), "the view's state first");
        let (mut serial, mut reads, mut closes) = (100, 0, 0);
        for now in 1..100 {
            let mut calls = Vec::new();
            receiver.recover(now, |route, command, params| { serial += 1; calls.push((route, command, params, serial)); serial });
            receiver.fill(|route, command, params| { serial += 1; calls.push((route, command, params, serial)); serial });
            if calls.is_empty() { break }
            for (route, command, params, call) in calls {
                assert_eq!(route, 0);
                let e = Envelope::Call(api::EnvelopeCall { route, call, part: PART, command, params: params.clone() });
                assert_eq!(receiver.relay(e.clone(), now), Some(e), "its own calls pass its relay");
                shown.extend(receiver.heard(0, Envelope::Result(api::EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) }), now));
                if command == commands::PtyHistory::ID {
                    reads += 1;
                    let p = api::PtyHistoryParams::decode(&params).unwrap();
                    // On a host typed in a pane, its viewer's own objects (the top two) share the link: a read there
                    // replaced the viewer's view, and its rows went to the viewer, never to the app.
                    assert!(p.object < crate::relay::VIEWER, "a read never takes a viewer's own object: {}", p.object);
                    let history = view::history(&term, &p.range).unwrap();
                    let key = api::PtyOpenParams { object: p.object, pane: p.pane, grid: None, above: None };
                    let value = api::PtyValue { key, update: api::PtyUpdate { object: p.object, version: 1, state: None, final_state: None, status: None }, history: Some(history) };
                    for e in sent(&value) { shown.extend(receiver.heard(0, e, now)); }
                }
                if command == commands::PtyClose::ID { closes += 1; }
            }
        }
        let pushed: Vec<&Envelope> = shown.iter().filter(|e| matches!(e, Envelope::Notify(n) if matches!(api::Notify::read(n.part, n.notify, &n.data), Some(api::Notify::Pty(notify::Pty::History(_)))))).collect();
        let histories: Vec<api::PtyHistoryUpdate> = pushed.iter().map(|e| match e { Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
            Some(api::Notify::Pty(notify::Pty::History(p))) => p, _ => unreachable!(),
        }, _ => unreachable!() }).collect();
        if !fills {
            assert_eq!((histories.len(), reads, closes), (0, 0, 0));
            continue
        }
        assert!(histories.iter().all(|h| h.object == 60000 && h.version == 7), "rows go to the view under its state's version");
        assert_eq!(histories.iter().map(|h| (h.history.range.start, h.history.range.end)).collect::<Vec<_>>(),
            view.history_blocks.iter().map(|b| (b.start, b.end)).collect::<Vec<_>>(), "every sealed row once, oldest first");
        let end = view.history_blocks.last().unwrap().end;
        assert_eq!(histories.iter().flat_map(|h| h.history.lines.clone()).collect::<Vec<_>>(),
            view::history(&term, &api::PtyHistoryRange { start: view.history_start, end }).unwrap().lines);
        assert_eq!((reads, closes), (view.history_blocks.len(), view.history_blocks.len()), "each read closes");
        assert!(pushed.iter().all(|e| class(e) == crate::surface::Class::Files), "below keys, commands and states");
        let key = Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtySend::ID, params: api::PtySendParams { object: 60000, bytes: b"x".to_vec() }.encoded() });
        assert!(class(&key) < crate::surface::Class::Files);
        assert_eq!(receiver.deadline(), None);
    }
}

/// What a host's state lists as its history is the host's to say: one block of a million rows is read `FILL`
/// rows at a time, never asked for whole.
#[test]
fn a_fill_read_asks_for_a_bounded_range() {
    let open = api::PtyOpenParams { object: 60000, pane: 1, grid: None, above: None };
    let mut receiver = Receiver { fills: true, ..Default::default() };
    receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID, params: open.encoded() }), 0);
    let view = api::PtyState { cols: 4, rows: 1, lines: vec![api::PtyLine { cols: 4, ..Default::default() }], history_start: 0, history_end: 1 << 20,
        history_blocks: vec![api::PtyHistoryRange { start: 0, end: 1 << 20 }], ..Default::default() };
    let value = api::PtyValue { key: open, update: api::PtyUpdate { object: 60000, version: 7, state: Some(view), final_state: None, status: None }, history: None };
    for e in sent(&value) { receiver.heard(0, e, 0); }
    for now in 1..5 { receiver.recover(now, |_, _, _| 99); }
    receiver.heard(0, Envelope::Result(api::EnvelopeResult { route: 0, call: 99, outcome: Outcome::Ok(Vec::new()) }), 5);
    let mut asked = Vec::new();
    receiver.fill(|_, command, params| { if command == commands::PtyHistory::ID { asked.push(api::PtyHistoryParams::decode(&params).unwrap().range); } 100 });
    assert_eq!(asked, vec![api::PtyHistoryRange { start: 0, end: FILL }]);
}
