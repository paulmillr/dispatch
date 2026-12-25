use super::*;
use crate::surface::Peer;
use state::Recovery;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
#[allow(dead_code)]
#[path = "../../../term/src/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../../../predict/src/session.rs"]
mod session;

/// A write split inside a real wide key does not confirm that key's command; the write of its last byte does
/// (Pane::consume: what a viewer's prediction counts as written).
#[test]
fn prediction_waits_for_the_whole_native_write() {
    let records = session::file(&format!("{}/../predict/fixtures/wide.session", env!("CARGO_MANIFEST_DIR")));
    let bytes = records.iter().find(|r| r.kind == "key" && r.bytes.len() > 1).unwrap().bytes.clone();
    let mut pane = crate::native::Pane::showing(term::Term::new(term::Config::default()));
    pane.input(7, 1, bytes.clone());
    pane.consume(1).unwrap();
    let split = (pane.written.clone(), pane.remaining(7, 1));
    pane.consume(bytes.len() - 1).unwrap();
    assert_eq!((split, pane.written.clone(), pane.queue.len()), ((BTreeMap::new(), Some(bytes.len() - 1)), BTreeMap::from([(7, 1)]), 0));
}

/// The sender's initial RFC6298 RTO; only a test clock step, never a receiver timer.
const RECOVER: u64 = 1_000;

/// Preserve the whole placement description: virtual dictionaries for Unicode placeholders, normal viewport
/// positions, all image references/geometry, and the generated state codec. Inputs are existing oracle transcripts
/// and recorded Pi/Claude output (term/fixtures/PROVENANCE.md); no image pixels are decoded by the pty part.
#[test]
fn kitty_placements_survive_the_view_and_wire() {
    let (mut normal, mut virtuals, mut cleared) = (0, 0, false);
    for name in ["kitty.stream", "apps/pi-image.stream", "claude.stream"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures").join(name);
        let mut config = term::Config { images: term::Config::IMAGES, cell: (10, 20), ..Default::default() };
        let (mut term, mut case) = (None::<term::Term>, String::new());
        for (index, record) in fixture::file(path.to_str().unwrap()).into_iter().enumerate() {
            match (record.kind.as_str(), &mut term) {
                ("case", _) => {
                    case = record.words.join(" ");
                    config = term::Config { images: term::Config::IMAGES, cell: (10, 20), ..Default::default() };
                    term = None;
                }
                ("images", t) => { config.images = record.number(0); if let Some(t) = t { t.set_images(config.images); } }
                ("scrollback", _) => config.scrollback = record.number(0),
                ("size", None) => term = Some(term::Term::new(term::Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..config.clone() })),
                ("size", Some(t)) => { t.resize(record.number(0) as u16, record.number(1) as u16); }
                ("out", Some(t)) => { t.feed(&record.bytes); }
                _ => {}
            }
            let Some(t) = &term else { continue; };
            let snapshot = t.snapshot();
            let mut expected = snapshot.shown(usize::from(snapshot.frame.display.alt));
            for placement in &mut expected {
                // The program's IDs are public; the terminal's private implicit-key flag is not drawing state.
                placement.internal = false;
                if placement.at == term::At::Virtual { virtuals += 1; } else { normal += 1; }
            }
            let value = state(t, None, false);
            assert_eq!(api::PtyState::decode(&value.encoded()), Some(value.clone()), "{name} {case} record{index}: state codec");
            let actual: Vec<term::Placement> = value.images.iter().map(|image| {
                let format = match image.format {
                    api::PtyImageFormat::RGB => term::Format::Rgb,
                    api::PtyImageFormat::RGBA => term::Format::Rgba,
                    api::PtyImageFormat::PNG => term::Format::Png,
                    _ => panic!("the pty part emitted an unknown image format"),
                };
                term::Placement {
                    id: 0, version: 0, internal: false, placement: image.placement_id,
                    image: term::Image { id: image.image_id, hash: image.hash.as_slice().try_into().unwrap(), format,
                        zlib: image.zlib, width: image.width, height: image.height, size: image.size },
                    at: if image.r#virtual { term::At::Virtual } else { term::At::Cell {
                        row: image.row.try_into().expect("a shown row is in the viewport"),
                        x: image.column.try_into().expect("a shown column is in the viewport"),
                    } },
                    offset: (image.offset_x, image.offset_y), crop: [image.crop.x, image.crop.y, image.crop.width, image.crop.height],
                    size: (image.cols, image.rows), z: image.z,
                }
            }).collect();
            assert_eq!(actual, expected, "{name} {case} record{index}: complete placement metadata");
            if !cleared && !expected.is_empty() {
                let mut off = term::Term::restore(config.clone(), &snapshot);
                off.set_images(0);
                assert_eq!(state(&off, None, false).images, Vec::<api::PtyImage>::new());
                cleared = true;
            }
        }
    }
    assert!(normal > 0 && virtuals > 0 && cleared, "normal={normal}, virtual={virtuals}, disabled={cleared}");
}

/// A real recorded view larger than a datagram, with the remaining output to change it later.

fn udp_packet(route: u64, value: notify::Pty) -> api::Envelope {
    let value = api::Notify::Pty(value);
    let (part, notify) = value.id();
    api::Envelope::Notify(api::EnvelopeNotify { route, part, notify, data: value.encoded() })
}

fn receiver_answer(receiver: &mut Receiver, source: &State, resend: &mut state::Resend, now: u64, serial: &mut u64) -> Vec<Envelope> {
    let mut shown = Vec::new();
    if resend.poll(now) {
        let root = source.announce(1);
        resend.sent(&root, now);
        shown.extend(receiver.heard(0, udp_packet(0, carry(root)), now));
    }
    let mut calls = Vec::new();
    receiver.recover(now, |route, command, params| {
        *serial += 1;
        calls.push(api::EnvelopeCall { route, call: *serial, part: PART, command, params });
        *serial
    });
    assert_eq!(receiver.deadline(), None, "one pending reliable call owns retries");
    receiver.recover(now + RECOVER * 100, |_, _, _| panic!("a pending call suppresses duplicate probes"));
    for call in calls {
        let Some(api::Command::Pty(command)) = api::Command::read(call.part, call.command, &call.params) else { panic!("recovery is a generated pty command") };
        let command = requested(command).expect("recovery uses the shared state commands");
        let answer = if !resend.heard(&command, now) { Vec::new() } else { match source.answer(&command) {
            Answer::Reply(n) => vec![n],
            Answer::Stream(runs) if runs.is_empty() => Vec::new(),
            Answer::Stream(runs) => source.push(1, &runs),
        } };
        for piece in answer.into_iter().rev() {
            resend.sent(&piece, now);
            shown.extend(receiver.heard(call.route, udp_packet(call.route, carry(piece)), now));
        }
        let result = Envelope::Result(api::EnvelopeResult { route: call.route, call: call.call, outcome: Outcome::Ok(Vec::new()) });
        assert_eq!(receiver.heard(call.route, result, now), []);
    }
    shown
}

/// The plain-terminal frontend receives the same recorded view without creating a Helper, Link or core. Missing
/// roots, individual chunks and whole pushes recover through its own reliable call allocator, including route0.
#[test]
fn a_standalone_receiver_recovers_recorded_views() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures/apps/batcat.stream");
    let mut term = None::<term::Term>;
    for record in fixture::file(path.to_str().unwrap()) {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => term = Some(term::Term::new(term::Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Default::default() })),
            ("size", Some(t)) => { t.resize(record.number(0) as u16, record.number(1) as u16); }
            ("out", Some(t)) => { t.feed(&record.bytes); }
            _ => {}
        }
        if term.as_ref().is_some_and(|t| state(t, None, false).encoded().len() > 4 * state::DATAGRAM) { break; }
    }
    let view = state(&term.expect("the recording contains a terminal"), None, false);
    let key = api::PtyOpenParams { object: 1, pane: 7, grid: None, above: None };
    let update = api::PtyUpdate { object: 1, version: 2, state: Some(view), final_state: None, status: None };
    let value = api::PtyValue { key: key.clone(), update: update.clone(), history: None };
    let mut source = State::default();
    let pieces = source.send(1, &value.encoded(), Recovery::Ask);
    assert!(pieces.len() > 4, "the recorded view exercises multiple chunks");
    let ordinary = Envelope::Result(api::EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(Vec::new()) });
    for lost in 0..=pieces.len() {
        let mut resend = state::Resend::default();
        for piece in &pieces { resend.sent(piece, 0); }
        let mut receiver = Receiver::default();
        let open = Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID, params: key.encoded() });
        assert_eq!(receiver.relay(open.clone(), 0), Some(open));
        assert_eq!(receiver.heard(0, ordinary.clone(), 0), [ordinary.clone()]);
        assert_eq!(receiver.deadline(), None, "the sender owns lost-push recovery");
        for piece in pieces.iter().enumerate().rev().filter(|(i, _)| lost != pieces.len() && *i != lost).map(|(_, n)| n.clone()) {
            assert_eq!(receiver.heard(0, udp_packet(0, carry(piece)), 0), []);
        }
        let mut shown = Vec::new();
        let mut serial = 100;
        for round in 1..=20 {
            shown.extend(receiver_answer(&mut receiver, &source, &mut resend, round * RECOVER, &mut serial));
            if !shown.is_empty() && resend.deadline().is_none() && receiver.deadline().is_none() { break; }
        }
        assert_eq!(shown, [udp_packet(0, notify::Pty::State(update.clone()))], "loss case {lost}");
        assert_eq!((receiver.deadline(), resend.deadline()), (None, None), "the ack leaves both sides quiet");
        receiver.recover(RECOVER * 100, |_, _, _| panic!("a complete receiver sends no periodic probe"));
        let end = api::PtyValue { key: key.clone(), update: api::PtyUpdate { version: 3, state: None, ..update.clone() }, history: None };
        for piece in source.send(1, &end.encoded(), Recovery::Ask) { resend.sent(&piece, RECOVER * 100); }
        let mut ended = Vec::new();
        for round in 1000..=1020 {
            ended.extend(receiver_answer(&mut receiver, &source, &mut resend, round * RECOVER, &mut serial));
            if !ended.is_empty() && resend.deadline().is_none() && receiver.deadline().is_none() { break; }
        }
        assert_eq!(ended, [udp_packet(0, notify::Pty::State(end.update))]);
        assert_eq!((receiver.deadline(), resend.deadline()), (None, None));
        // Restore the first source so each loss case starts from the same complete value.
        source = State::new(1, &value.encoded());
    }
}


fn history_source() -> (term::Term, std::vec::IntoIter<fixture::Record>) {
    // The existing real yes capture has history while the short clipboard fixtures end with none (PROVENANCE.md).
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures/yes.stream");
    let mut term: Option<term::Term> = None;
    let mut records = fixture::file(path.to_str().unwrap()).into_iter();
    for record in records.by_ref() {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => term = Some(term::Term::new(term::Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Default::default() })),
            ("size", Some(term)) => { term.resize(record.number(0) as u16, record.number(1) as u16); }
            ("out", Some(term)) => { term.feed(&record.bytes); }
            _ => {}
        }
        if term.as_ref().is_some_and(|t| { let f = t.frame(); !f.display.alt && f.display.modes.mouse == term::MouseEvents::None && f.scrollback.1 - f.scrollback.0 > 2 }) { break; }
    }
    let term = term.expect("the yes recording has a terminal");
    (term, records)
}


/// Range and view opens share an object namespace; delayed whole values or UDP pieces from the previous key can
/// never replace the new one, even on the same pane. The public receiver needs no core to enforce this.
#[test]
fn history_keys_reject_stale_ranges_and_views() {
    let term = history_source().0;
    let at = term.frame().scrollback.0;
    let key = api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None };
    let blocks: Vec<_> = (0..2).map(|n| api::PtyHistory {
        range: api::PtyHistoryRange { start: at + n, end: at + n + 1 },
        lines: term.scrollback(at + n).take(1).map(|u| match u { term::Unit::Scrollback { line: row, .. } => line(&row), _ => unreachable!() }).collect(),
    }).collect();
    let (mut receiver, mut old, mut prior) = (Receiver::default(), Vec::<state::Notify>::new(), None);
    for (index, history) in [Some(blocks[0].clone()), Some(blocks[1].clone()), None, Some(blocks[0].clone())].into_iter().enumerate() {
        let command = match &history {
            Some(h) => api::command::Pty::History(api::PtyHistoryParams { object: 1, pane: 1, range: h.range.clone() }),
            None => api::command::Pty::Open(key.clone()),
        };
        let command = api::Command::Pty(command);
        receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: index as u64, part: PART, command: command.id().1, params: command.encoded() }), 0);
        for piece in old { assert_eq!(receiver.heard(0, udp_packet(0, carry(piece)), 0), []); }
        // A stale range or a stale view's state is dropped. A history push to a view is the view's own pushed history
        // since 34a8665e1 (a direct link pushes a view's rows on its object), so it passes to a view reopened there.
        if let Some(prior) = prior {
            let pushed = history.is_none() && matches!(&prior, Envelope::Notify(n) if matches!(api::Notify::read(n.part, n.notify, &n.data), Some(api::Notify::Pty(notify::Pty::History(_)))));
            assert_eq!(receiver.heard(0, prior.clone(), 0), if pushed { vec![prior] } else { Vec::new() });
        }
        let update = api::PtyUpdate { object: 1, version: index as u64 + 1, state: history.is_none().then(|| state(&term, None, false)), final_state: None, status: None };
        let expected = udp_packet(0, match &history {
            Some(h) => notify::Pty::History(api::PtyHistoryUpdate { object: 1, version: update.version, history: h.clone() }),
            None => notify::Pty::State(update.clone()),
        });
        let value = api::PtyValue { key: key.clone(), update, history };
        let mut source = State::new(index as u64 * 2, &[]);
        old = source.send(1, &value.encoded(), Recovery::Ask);
        let shown: Vec<_> = old.iter().cloned().flat_map(|piece| receiver.heard(0, udp_packet(0, carry(piece)), 0)).collect();
        assert_eq!(shown, [expected.clone()]);
        assert_eq!(receiver.heard(0, expected.clone(), 0), [expected.clone()]);
        prior = Some(expected);
    }
}

/// Recovery requests also prioritize the view: batching roots must not undo the sender's priority by sorting the
/// resulting have-sets by object id. Both sides use the same view-before-history rule.
#[test]
fn history_replies_keep_views_first() {
    let term = history_source().0;
    let (start, end) = term.history().next().unwrap();
    let block = api::PtyHistory {
        range: api::PtyHistoryRange { start, end },
        lines: term.scrollback(start).take((end - start) as usize).map(|u| match u { term::Unit::Scrollback { line: row, .. } => line(&row), _ => unreachable!() }).collect(),
    };
    let mut receiver = Receiver::default();
    for (object, history) in [(1, Some(block.clone())), (60000, None), (2, Some(block))] {
        let key = api::PtyOpenParams { object, pane: 1, grid: None, above: None };
        let command = api::Command::Pty(match &history {
            Some(h) => api::command::Pty::History(api::PtyHistoryParams { object, pane: 1, range: h.range.clone() }),
            None => api::command::Pty::Open(key.clone()),
        });
        receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: u64::from(object), part: PART, command: command.id().1, params: command.encoded() }), 0);
        let value = api::PtyValue { key, update: api::PtyUpdate { object, version: 1, state: history.is_none().then(|| state(&term, None, false)), final_state: None, status: None }, history };
        let source = State::new(1, &value.encoded());
        assert_eq!(receiver.heard(0, udp_packet(0, carry(source.announce(object))), 0), []);
    }
    let mut calls = Vec::new();
    receiver.recover(0, |route, command, params| {
        calls.push((route, command, api::StateHaveParams::decode(&params).unwrap().object));
        calls.len() as u64
    });
    assert_eq!(calls, [(0, commands::PtyHave::ID, 60000), (0, commands::PtyHave::ID, 1), (0, commands::PtyHave::ID, 2)]);
}

#[test]
fn report_serial_reaches_the_app() {
    let status = term::Status {
        records: vec![term::Record {
            id: "build".into(), activity: term::Activity::Done, need: None, progress: None,
            app: "cargo".into(), title: "Built".into(), message: String::new(), serial: u64::MAX,
        }],
        ..Default::default()
    };
    let expected = api::PtyStatus {
        progress: None, password_input: false, records: vec![api::PtyRecord {
            id: "build".into(), activity: api::PtyActivity(term::Activity::Done as u16), need: None, progress: None,
            app: "cargo".into(), title: "Built".into(), message: String::new(), serial: u64::MAX,
        }],
    };
    let value = super::status(&status);
    assert_eq!(api::PtyStatus::decode(&value.encoded()), Some(expected));
}

/// Independent input modes survive the whole state on the wire without changing its other fields.
#[test]
fn input_modes_survive_the_state() {
    let term = term::Term::new(term::Config::default());
    let base = state(&term, None, false);
    let mut snapshot = term.snapshot();
    let modes = snapshot.frame.display.modes;
    for modes in [
        modes,
        term::Modes { cursor_keys: true, ..modes },
        term::Modes { keypad: true, ..modes },
        term::Modes { backarrow: true, ..modes },
        term::Modes { bracketed_paste: true, ..modes },
        term::Modes { focus: true, ..modes },
        term::Modes { kitty: 0b11111, ..modes },
        term::Modes { modify_other_keys: true, ..modes },
        term::Modes { mouse_format: term::MouseFormat::X10, ..modes },
        term::Modes { mouse_format: term::MouseFormat::Utf8, ..modes },
        term::Modes { mouse_format: term::MouseFormat::Sgr, ..modes },
        term::Modes { mouse_format: term::MouseFormat::Urxvt, ..modes },
        term::Modes { mouse_format: term::MouseFormat::SgrPixels, ..modes },
        term::Modes { alt_esc: !modes.alt_esc, ..modes },
        term::Modes { paste_events: !modes.paste_events, ..modes },
        term::Modes { numlock: !modes.numlock, ..modes },
    ] {
        snapshot.frame.display.modes = modes;
        let term = term::Term::restore(term::Config::default(), &snapshot);
        let value = state(&term, None, false);
        let expected = api::PtyState {
            cursor_keys: modes.cursor_keys, keypad: modes.keypad, backarrow: modes.backarrow,
            bracketed_paste: modes.bracketed_paste, focus: modes.focus, kitty: modes.kitty,
            modify_other_keys: modes.modify_other_keys, mouse_format: match modes.mouse_format {
                term::MouseFormat::X10 => api::PtyMouseFormat::X10,
                term::MouseFormat::Utf8 => api::PtyMouseFormat::UTF8,
                term::MouseFormat::Sgr => api::PtyMouseFormat::SGR,
                term::MouseFormat::Urxvt => api::PtyMouseFormat::URXVT,
                term::MouseFormat::SgrPixels => api::PtyMouseFormat::SGR_PIXELS,
            },
            alt_esc: modes.alt_esc, paste_events: modes.paste_events, numlock: modes.numlock, ..base.clone()
        };
        assert_eq!(api::PtyState::decode(&value.encoded()), Some(expected));
    }
}

/// A real recorded view larger than a datagram, with the remaining output to change it later: a native pane (pane 1) of a
/// fixture helper showing it, and a pty part with object 1 open on it.
fn udp_source() -> (Pty, std::vec::IntoIter<fixture::Record>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures/apps/batcat.stream");
    let mut records = fixture::file(path.to_str().unwrap()).into_iter();
    let mut term = None::<term::Term>;
    for record in records.by_ref() {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => term = Some(term::Term::new(term::Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Default::default() })),
            ("size", Some(t)) => { t.resize(record.number(0) as u16, record.number(1) as u16); }
            ("out", Some(t)) => { t.feed(&record.bytes); }
            _ => {}
        }
        if term.as_ref().is_some_and(|t| state(t, None, false).encoded().len() > 4 * state::DATAGRAM) { break; }
    }
    let term = term.expect("the batcat recording has a terminal");
    assert!(state(&term, None, false).encoded().len() > 4 * state::DATAGRAM);
    let mut pty = showing(term);
    pty.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded()).unwrap();
    (pty, records)
}

/// A pty part of a fixture helper whose native pane 1 shows `term`, nothing open. The mux part made first, as the
/// factory makes it (parts.rs), readies the shared native (Mux::new) that every part's pass steps.
fn showing(term: term::Term) -> Pty { showing_on(term, 1) }

/// The same with the pane at `id`; one the fixture's mux model does not hold (its backend is node 1) goes once it has
/// ended and no view leases it (Native::step), as a pane whose node mux removed.
fn showing_on(term: term::Term, id: u16) -> Pty {
    let helper = Helper::fixture(false);
    assert!(id == 1 || helper.native().borrow().model.node(id).is_none());
    helper.native().borrow_mut().panes.insert(id, crate::native::Pane::showing(term));
    let client = crate::parts::mux::Client::new(&helper);
    drop(crate::parts::mux::Mux::new(helper.clone(), Default::default(), client.clone()).unwrap());
    Pty::new(helper, client)
}

/// Another pty part on the same helper: the parent side of a host's routes.
fn parent(pty: &Pty) -> Pty { Pty::new(pty.helper.clone(), pty.client.clone()) }

/// `f` on native pane `pane` of `pty`'s helper.
fn pane<R>(pty: &Pty, pane: u16, f: impl FnOnce(&mut crate::native::Pane) -> R) -> R {
    let owner = pty.helper.native();
    let mut native = owner.borrow_mut();
    f(native.panes.get_mut(&pane).expect("a native pane"))
}

/// The whole view of pane `id`'s terminal.
fn view_of(pty: &Pty, id: u16) -> api::PtyState { pane(pty, id, |p| state(&p.term, None, false)) }

/// The state `pty` sends for `object` to a `peer`: its pane's whole view (`ended`: its last), with the prediction
/// evidence a viewer helper gets (Pty::values: every peer but the app, unless prediction is off).
fn sent_view(pty: &Pty, object: u32, peer: Peer, ended: bool) -> api::PtyState {
    let v = &pty.objects[&object];
    pane(pty, v.key.pane, |p| {
        let mut value = state(&p.term, None, ended);
        if pty.predict && peer != Peer::App {
            let snapshot = p.term.snapshot();
            let d = &snapshot.frame.display;
            value.prediction = Some(api::PtyPrediction { source: v.source, written: p.written.get(&v.source).copied(),
                program: (!p.programs.is_empty()).then_some(p.generation), column: d.x, row: d.y,
                ids: snapshot.buffers[usize::from(d.alt)].iter().map(|r| r.id).collect() });
        }
        value
    })
}

/// The version of `object`'s newest value: the part numbers its values above every one it sent before, an open's too
/// (Pty::command), so a reopened key's versions stay above its predecessor's.
fn version(pty: &Pty, object: u32) -> u64 { pty.objects[&object].version }

/// When the sender's next resend of a view is due: native panes poll every pass (Native::deadline), so the part's own
/// deadline is never quiet while a pane lives; its views' resends are what these contracts are about.
fn resending(pty: &Pty) -> Option<u64> { pty.objects.values().filter(|v| !v.paused).filter_map(|v| v.resend.deadline()).min() }

fn udp_next(pty: &mut Pty, records: &mut std::vec::IntoIter<fixture::Record>) {
    pane(pty, 1, |p| {
        let t = &mut p.term;
        let before = state(t, None, false);
        for record in records.by_ref() {
            match record.kind.as_str() {
                "size" => { t.resize(record.number(0) as u16, record.number(1) as u16); }
                "out" => { t.feed(&record.bytes); }
                _ => {}
            }
            if state(t, None, false) != before { return; }
        }
        panic!("the remaining recording changes the view");
    })
}

fn udp_values(pty: &mut Pty, peer: Peer, now: u64) -> Vec<api::Envelope> {
    let mut out = Out::default(); out.peer = peer;
    pty.values(now, &mut out);
    out.envelopes.into_iter().filter(|e| !matches!(e, api::Envelope::Notify(n) if matches!(api::Notify::read(n.part, n.notify, &n.data), Some(api::Notify::Pty(notify::Pty::Event(_)))))).collect()
}

/// A rejected key leaves a hole in the input stream, never a shift of the next successful write's marker.
#[test]
fn rejected_input_does_not_shift_prediction_markers() {
    let (mut pty, _) = udp_source();
    let records = session::file(&format!("{}/../predict/fixtures/bash-edit.session", env!("CARGO_MANIFEST_DIR")));
    let bytes = records.iter().find(|r| r.kind == "key").unwrap().bytes.clone();
    let mut out = Out::default();
    for number in [9, 0] {
        if number == 0 {
            let key = api::PtyKeyParams { object: 1, key: api::PtyKey::Named(api::PtyNamed(65000)), ..Default::default() };
            pty.call(7, commands::PtyKey::ID, &key.encoded(), 0, &mut out);
            assert!(matches!(out.envelopes.last(), Some(Envelope::Result(r)) if matches!(r.outcome, api::Outcome::Error(_))));
        }
        pty.call(number, commands::PtySend::ID, &api::PtySendParams { object: 1, bytes: bytes.clone() }.encoded(), 0, &mut out);
    }
    let source = pty.objects[&1].source;
    // The native pane confirms each tagged write once its whole chunk is written (Pane::consume).
    let found = pane(&pty, 1, |p| {
        let first = (p.remaining(source, 9), p.remaining(source, 0));
        p.consume(bytes.len()).unwrap();
        let after = p.written.clone();
        p.consume(bytes.len()).unwrap();
        (first, after, p.written.clone())
    });
    assert_eq!(found, ((Some(bytes.len()), Some(bytes.len())), BTreeMap::from([(source, 9)]), BTreeMap::from([(source, 0)])));
}

/// The app's actual relay/heard path: real bash keys produce a local pty.state before their remote echo. A foreground
/// generation change drops the pending overlay even when the authoritative screen has not changed at all.
#[test]
fn remote_keys_predict_and_a_program_change_clears_them() {
    remote_prediction(Peer::App);
}

#[test]
fn forwarding_helpers_keep_prediction_at_the_app() {
    for peer in [Peer::Ssh, Peer::Udp] { remote_prediction(peer); }
}

fn remote_prediction(peer: Peer) {
    let helper = Helper::fixture(false);
    let client = crate::parts::mux::Client::new(&helper);
    let mut pty = Pty::new(helper, client);
    let mut out = Out::default();
    out.peer = peer;
    let route = 7;
    let object = 42;
    pty.relay(Envelope::Call(api::EnvelopeCall { route, call: 1, part: PART, command: commands::PtyOpen::ID,
        params: api::PtyOpenParams { object, pane: 1, grid: None, above: None }.encoded() }), 0, &mut out).unwrap();
    let records = session::file(&format!("{}/../predict/fixtures/bash-edit.session", env!("CARGO_MANIFEST_DIR")));
    let size = records[0].size;
    let mut term = term::Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, ..Default::default() });
    let (mut end, mut keys, mut version) = (None, 0, 0);
    let mut pending = None::<api::PtyState>;
    let mut checked = 0;
    for record in records {
        if record.kind == "out" { term.feed(&record.bytes); }
        if record.kind == "key" {
            if let Some(drawn) = pending.take() {
                let mut expected = state(&term, None, false);
                expected.prediction = drawn.prediction.clone();
                assert_eq!(drawn, expected);
                checked += 1;
            }
            if keys == 3 { break; }
            keys += 1;
            version += 1;
            let snapshot = term.snapshot();
            let d = &snapshot.frame.display;
            let mut before = state(&term, None, false);
            before.prediction = Some(api::PtyPrediction { source: 1, written: end,
                program: Some(1), column: d.x, row: d.y, ids: snapshot.buffers[usize::from(d.alt)].iter().map(|r| r.id).collect() });
            let update = api::PtyUpdate { object, version, state: Some(before.clone()), final_state: None, status: None };
            pty.heard(route, udp_packet(route, notify::Pty::State(update)), version, &mut out);
            out.envelopes.clear();
            let call = [9, 0, 4][keys as usize - 1];
            pty.relay(Envelope::Call(api::EnvelopeCall { route, call, part: PART, command: commands::PtySend::ID,
                params: api::PtySendParams { object, bytes: record.bytes.clone() }.encoded() }), version, &mut out).unwrap();
            end = Some(call);
            pending = out.envelopes.iter().find_map(|e| match e {
                Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
                    api::Notify::Pty(notify::Pty::State(u)) => u.state,
                    _ => None,
                },
                _ => None,
            });
            if keys == 3 {
                assert_eq!(pending.is_some(), peer == Peer::App, "only the app-facing helper predicts: {peer:?}");
                let mut changed = before.clone();
                changed.prediction.as_mut().unwrap().program = Some(2);
                version += 1;
                let got = pty.heard(route, udp_packet(route, notify::Pty::State(api::PtyUpdate { object, version, state: Some(changed.clone()), final_state: None, status: None })), version, &mut out);
                let Envelope::Notify(n) = &got[0] else { panic!("a pty notify") };
                let Some(api::Notify::Pty(notify::Pty::State(u))) = api::Notify::read(n.part, n.notify, &n.data) else { panic!("a pty state") };
                assert_eq!(u.state, Some(changed));
            }
        }
    }
    assert_eq!(checked > 0, peer == Peer::App);
}

#[test]
fn retry_fits_the_actual_udp_state_budget() {
    use crate::surface::Class;
    use crate::udp::{Lanes, conn, key::Key, way::Way};
    use ssp::transport::Role;
    let (mut sender, _) = udp_source();
    let initial = udp_values(&mut sender, Peer::Udp, 0);
    let lane = Lanes::new(Way::udp(Key([7; 16]), Role::Client, conn::VIEWER, Some(1)).unwrap(), true);
    assert!(lane.budget(RECOVER, Class::State) > 0);
    let mut out = Out::default();
    out.peer = Peer::Udp;
    out.test_budget(&lane, RECOVER);
    sender.values(RECOVER, &mut out);
    let pieces = |envelopes: Vec<Envelope>| -> Vec<Envelope> { envelopes.into_iter().filter(|e| matches!(e, Envelope::Notify(n) if matches!(api::Notify::read(n.part, n.notify, &n.data), Some(api::Notify::Pty(notify::Pty::Root(_) | notify::Pty::Chunk(_)))))).collect() };
    let retry = pieces(out.envelopes);
    let expected = pieces(initial);
    assert!(retry.len() > 1 && retry.len() < expected.len());
    assert_eq!(retry, expected[..retry.len()]);
    let view = sent_view(&sender, 1, Peer::Udp, false);
    let mut receiver = Receiver::default();
    let open = Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID, params: api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded() });
    assert_eq!(receiver.relay(open.clone(), 0), Some(open));
    let mut down: VecDeque<_> = retry.into();
    let mut shown = Vec::new();
    let mut serial = 100;
    for round in 0..20 {
        let now = (round + 1) * RECOVER;
        down.extend(udp_values(&mut sender, Peer::Udp, now));
        for _ in 0..4 * (expected.len() + 1) {
            let Some(envelope) = down.pop_front() else { break };
            shown.extend(receiver.heard(0, envelope, now));
            let mut calls = Vec::new();
            receiver.recover(now, |route, command, params| {
                serial += 1;
                calls.push(api::EnvelopeCall { route, call: serial, part: PART, command, params });
                serial
            });
            for call in calls {
                let mut out = Out::default(); out.peer = Peer::Udp;
                sender.call(call.call, call.command, &call.params, now, &mut out);
                down.extend(out.envelopes);
            }
        }
        if !shown.is_empty() && resending(&sender).is_none() && receiver.deadline().is_none() && down.is_empty() { break; }
    }
    let update = api::PtyUpdate { object: 1, version: version(&sender, 1), state: Some(view), final_state: None, status: None };
    assert_eq!(shown, [udp_packet(0, notify::Pty::State(update))]);
    assert_eq!((resending(&sender), receiver.deadline()), (None, None));

    let (mut busy_sender, _) = udp_source();
    let sent = udp_values(&mut busy_sender, Peer::Udp, 0);
    let data = match &sent[1] { Envelope::Notify(n) => n.data.clone(), _ => unreachable!() };
    let mut busy = Lanes::new(Way::udp(Key([7; 16]), Role::Client, conn::VIEWER, Some(1)).unwrap(), true);
    let count = busy.budget(RECOVER, Class::State) / data.len() + 1;
    for call in 0..count {
        busy.push(Envelope::Call(api::EnvelopeCall { route: 0, call: call as u64, part: commands::PtySend::PART,
            command: commands::PtySend::ID, params: api::PtySendParams { object: 1, bytes: data.clone() }.encoded() }));
    }
    assert_eq!(busy.budget(RECOVER, Class::State), 0);
    let mut out = Out::default(); out.peer = Peer::Udp;
    out.test_budget(&busy, RECOVER);
    busy_sender.values(RECOVER, &mut out);
    assert_eq!(pieces(out.envelopes), sent[..1]);
}

#[test]
fn prediction_disabled_keeps_the_whole_authoritative_view() {
    for peer in [Peer::Ssh, Peer::Udp] {
        let (mut source, _) = udp_source();
        source.predict = false;
        let expected = view_of(&source, 1);
        let mut receiver = Receiver::default();
        receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID,
            params: api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded() }), 0);
        let mut got = Vec::new();
        for envelope in udp_values(&mut source, peer, 0) { got.extend(receiver.heard(0, envelope, 0)); }
        assert_eq!(got, [udp_packet(0, notify::Pty::State(api::PtyUpdate { object: 1, version: version(&source, 1), state: Some(expected), final_state: None, status: None }))]);
    }
}

/// The actual pty sender uses the same ACK contract as the core-free CLI receiver: a clean stream sends every
/// chunk once, lost whole views/ends recover from sender roots alone, and ACK leaves both sides quiet. A pane that
/// ends sends its last view as its final state (pty_update.final_state).
#[test]
fn the_sender_resends_until_the_receiver_acknowledges() {
    for lost in [false, true] {
        let (mut sender, _) = udp_source();
        let key = api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None };
        let mut receiver = Receiver::default();
        let open = Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID, params: key.encoded() });
        assert_eq!(receiver.relay(open.clone(), 0), Some(open));
        let mut serial = 100;
        for ended in [false, true] {
            let start = if ended { pane(&sender, 1, |p| p.ended = Some(None)); 100 * RECOVER } else { 0 };
            let initial = udp_values(&mut sender, Peer::Udp, start);
            assert!(initial.len() > 1);
            assert_eq!((resending(&sender), receiver.deadline()), (Some(start + RECOVER), None));
            let clean = !lost && !ended;
            let mut down: VecDeque<_> = if clean { initial.clone().into() } else { VecDeque::new() };
            let mut shown = Vec::new();
            for round in 0..20 {
                let now = start + round * RECOVER;
                down.extend(udp_values(&mut sender, Peer::Udp, now));
                for _ in 0..4 * (initial.len() + 1) {
                    let Some(envelope) = down.pop_front() else { break; };
                    shown.extend(receiver.heard(0, envelope, now));
                    let mut calls = Vec::new();
                    receiver.recover(now, |route, command, params| {
                        serial += 1;
                        calls.push(api::EnvelopeCall { route, call: serial, part: PART, command, params });
                        serial
                    });
                    for call in calls {
                        let mut out = Out::default(); out.peer = Peer::Udp;
                        sender.call(call.call, call.command, &call.params, now, &mut out);
                        if clean { assert!(out.envelopes.iter().all(|e| matches!(e, Envelope::Result(_))), "no duplicate chunks or root/ack ping-pong"); }
                        down.extend(out.envelopes);
                    }
                }
                if !shown.is_empty() && resending(&sender).is_none() && receiver.deadline().is_none() && down.is_empty() { break; }
            }
            let view = sent_view(&sender, 1, Peer::Udp, ended);
            let update = api::PtyUpdate { object: 1, version: version(&sender, 1), state: (!ended).then(|| view.clone()), final_state: ended.then(|| view.clone()), status: None };
            assert_eq!(shown, [udp_packet(0, notify::Pty::State(update))], "lost={lost} ended={ended}");
            assert_eq!((resending(&sender), receiver.deadline()), (None, None));
            assert_eq!(udp_values(&mut sender, Peer::Udp, start + 50 * RECOVER), []);
            receiver.recover(start + 50 * RECOVER, |_, _, _| panic!("ACKed receivers have no periodic probe"));
        }
    }
}

fn udp_remote(pty: &mut Pty, route: u64, command: u16, params: Vec<u8>, now: u64) {
    let e = api::Envelope::Call(api::EnvelopeCall { route, call: 1, part: PART, command, params });
    assert_eq!(pty.relay(e.clone(), now, &mut Out::default()), Some(e));
}

fn udp_receive(pty: &mut Pty, route: u64, pieces: Vec<api::Envelope>, now: u64) -> Vec<api::Envelope> {
    pieces.into_iter().flat_map(|mut p| {
        if let api::Envelope::Notify(n) = &mut p { n.route = route; }
        pty.heard(route, p, now, &mut Out::default())
    }).collect()
}

fn udp_answer(sender: &mut Pty, parent: &mut Pty, now: u64, asked: &mut BTreeSet<u16>) -> Vec<api::Envelope> {
    // These older loss/lifecycle contracts issue explicit repair commands; the standalone and actual sender
    // contracts above exercise automatic reply/Resend without a receiver timer.
    let commands: Vec<_> = parent.receiver.hosts.iter_mut().filter(|(_, h)| !h.paused).map(|(&(route, object), h)|
        (route, h.replica.ask(object).unwrap_or_else(|| h.replica.have(object)))).collect();
    commands.into_iter().flat_map(|(route, command)| {
        let (command, params) = match command {
            state::Command::Have(p) => (commands::PtyHave::ID, p.encoded()),
            state::Command::GetHashes(p) => (commands::PtyGetHashes::ID, p.encoded()),
            state::Command::Cancel(_) => panic!("automatic recovery never cancels a view"),
        };
        asked.insert(command);
        let mut out = Out::default(); out.peer = Peer::Udp;
        sender.call(99, command, &params, now, &mut out);
        udp_receive(parent, route, out.envelopes, now)
    }).collect()
}

/// The app/SSH get whole values. UDP preserves exactly those values under loss, duplicates, reorder and corruption,
/// including a push lost whole after a complete view. Only missing chunks/hash branches are recovered.
#[test]
fn udp_recorded_views_recover_under_their_routes() {
    let (mut sender, mut records) = udp_source();
    let mut parent = parent(&sender);
    let key = api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None };
    for peer in [Peer::App, Peer::Ssh] {
        sender.command(0, commands::PtyOpen::ID, &key.encoded()).unwrap();
        let sent = udp_values(&mut sender, peer, 0);
        assert_eq!(sent, [udp_packet(0, notify::Pty::State(api::PtyUpdate { object: 1, version: version(&sender, 1), state: Some(sent_view(&sender, 1, peer, false)), final_state: None, status: None }))]);
    }
    sender.command(0, commands::PtyOpen::ID, &key.encoded()).unwrap();
    let pieces = udp_values(&mut sender, Peer::Udp, 0);
    let update = api::PtyUpdate { object: 1, version: version(&sender, 1), state: Some(sent_view(&sender, 1, Peer::Udp, false)), final_state: None, status: None };
    assert!(pieces.len() > 4);
    for piece in &pieces {
        let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |b| piece.write(b));
        assert!(bytes.len() + 28 <= state::DATAGRAM);
    }
    assert_eq!(udp_values(&mut sender, Peer::Udp, 0), []);
    let mut asked = BTreeSet::new();
    for lost in 0..=pieces.len() + 1 {
        let route = 50 + lost as u64;
        udp_remote(&mut parent, route, commands::PtyOpen::ID, key.encoded(), 0);
        let mut kept: Vec<_> = pieces.iter().enumerate().filter(|(i, _)| lost != pieces.len() && (lost > pieces.len() || *i != lost)).map(|(_, p)| p.clone()).collect();
        if lost > pieces.len() {
            let api::Envelope::Notify(n) = &mut kept[1] else { unreachable!() };
            let Some(api::Notify::Pty(notify::Pty::Chunk(mut chunk))) = api::Notify::read(n.part, n.notify, &n.data) else { panic!("root is followed by a chunk") };
            chunk.data[0] ^= 1;
            n.data = api::Notify::Pty(notify::Pty::Chunk(chunk)).encoded();
        }
        kept.reverse();
        assert_eq!(udp_receive(&mut parent, route, kept, 0), []);
        let mut shown = Vec::new();
        for round in 1..100 {
            shown.extend(udp_answer(&mut sender, &mut parent, round * RECOVER, &mut asked));
            if !shown.is_empty() { break; }
        }
        assert_eq!(shown, [udp_packet(route, notify::Pty::State(update.clone()))], "lost/corrupt case {lost}");
        assert_eq!(udp_receive(&mut parent, route, [pieces.clone(), pieces.clone()].concat(), 100 * RECOVER), []);
        udp_remote(&mut parent, route, commands::PtyClose::ID, api::PtyCloseParams { object: 1 }.encoded(), 101 * RECOVER);
        assert_eq!(udp_receive(&mut parent, route, pieces.clone(), 102 * RECOVER), []);
    }
    assert_eq!(asked, BTreeSet::from([commands::PtyHave::ID, commands::PtyGetHashes::ID]));
    udp_remote(&mut parent, 700, commands::PtyOpen::ID, key.encoded(), 0);
    assert_eq!(udp_receive(&mut parent, 700, pieces.clone(), 0), [udp_packet(700, notify::Pty::State(update))]);
    udp_remote(&mut parent, 701, commands::PtyOpen::ID, key.encoded(), 0);
    assert_eq!(udp_receive(&mut parent, 701, pieces[..pieces.len() - 1].to_vec(), 0), []);
    udp_next(&mut sender, &mut records);
    let dropped = udp_values(&mut sender, Peer::Udp, RECOVER);
    assert!(!dropped.is_empty());
    let (newest, newer) = (sent_view(&sender, 1, Peer::Udp, false), version(&sender, 1));
    // A new root supersedes an incomplete view; mix in its predecessor's missing last chunk.
    let mut incoming = vec![dropped[0].clone(), pieces.last().unwrap().clone()];
    incoming.extend(dropped[1..].iter().rev().cloned());
    let mut shown = udp_receive(&mut parent, 701, incoming, RECOVER);
    for round in 1..100 {
        shown.extend(udp_answer(&mut sender, &mut parent, round * RECOVER, &mut asked));
        if shown.len() == 2 { break; }
    }
    let by_route: BTreeMap<_, _> = shown.into_iter().map(|e| { let api::Envelope::Notify(n) = &e else { panic!("only rebuilt values reach the app") }; (n.route, e) }).collect();
    assert_eq!(by_route, [700, 701].into_iter().map(|route| (route, udp_packet(route, notify::Pty::State(api::PtyUpdate { object: 1, version: newer, state: Some(newest.clone()), final_state: None, status: None })))).collect());
    assert_eq!(udp_receive(&mut parent, 700, pieces, 100 * RECOVER), []);
}

/// A new open rejects its old pane's late values. A terminal's end is a keyed recoverable value until the viewer
/// closes; a lost end, a generic old Gone and late chunks cannot leave a reopened view permanently stale.
#[test]
fn udp_reopened_views_and_ended_terminals_remain_recoverable() {
    let (mut sender, _) = udp_source();
    let mut parent = parent(&sender);
    let old = udp_values(&mut sender, Peer::Udp, 0);
    let key = api::PtyOpenParams { object: 1, pane: 2, grid: None, above: None };
    let snapshot = pane(&sender, 1, |p| p.term.snapshot());
    sender.helper.native().borrow_mut().panes.insert(2, crate::native::Pane::showing(term::Term::restore(term::Config::default(), &snapshot)));
    sender.command(0, commands::PtyOpen::ID, &key.encoded()).unwrap();
    udp_remote(&mut parent, 8, commands::PtyOpen::ID, key.encoded(), 0);
    assert_eq!(udp_receive(&mut parent, 8, old.clone(), 0), []);
    let new = udp_values(&mut sender, Peer::Udp, 0);
    let mut reversed = new.clone(); reversed.reverse();
    assert_eq!(udp_receive(&mut parent, 8, reversed, 0), [udp_packet(8, notify::Pty::State(api::PtyUpdate { object: 1, version: version(&sender, 1), state: Some(sent_view(&sender, 1, Peer::Udp, false)), final_state: None, status: None }))]);
    assert_eq!(udp_receive(&mut parent, 8, old, RECOVER), []);
    pane(&sender, 2, |p| p.ended = Some(None));
    let end = udp_values(&mut sender, Peer::Udp, RECOVER);
    assert!(!end.is_empty());
    let retry = udp_packet(0, carry(sender.objects[&1].pieces.announce(1)));
    assert_eq!(udp_values(&mut sender, Peer::Udp, RECOVER * 2), [retry], "an unacknowledged end resends its root");
    let mut shown = Vec::new();
    for round in 1..100 {
        shown.extend(udp_answer(&mut sender, &mut parent, round * RECOVER, &mut BTreeSet::new()));
        if !shown.is_empty() { break; }
    }
    assert_eq!(shown, [udp_packet(8, notify::Pty::State(api::PtyUpdate { object: 1, version: version(&sender, 1), state: None, final_state: Some(sent_view(&sender, 1, Peer::Udp, true)), status: None }))]);
    assert_eq!(udp_receive(&mut parent, 8, [new, end].concat(), RECOVER * 100), []);
    assert_eq!(udp_answer(&mut sender, &mut parent, RECOVER * 100, &mut BTreeSet::new()), [], "the final ack sends no root back");
    // Its ended pane takes no input, and its old view has no resend left.
    assert!(sender.command(0, commands::PtySend::ID, &api::PtySendParams { object: 1, bytes: Vec::new() }.encoded()).is_err());
    assert_eq!(resending(&sender), None);
    // Reopen again; an old generic Gone cannot stop the fresh key's recovery before its first push arrives.
    udp_remote(&mut parent, 8, commands::PtyOpen::ID, key.encoded(), RECOVER * 101);
    assert_eq!(udp_receive(&mut parent, 8, vec![udp_packet(0, notify::Pty::Gone(api::StateGone { object: 1, version: 1 }))], RECOVER * 101), []);
    assert_eq!(parent.receiver.hosts.len(), 1, "a late Gone does not close the new key");
    udp_remote(&mut parent, 8, commands::PtyClose::ID, api::PtyCloseParams { object: 1 }.encoded(), RECOVER * 103);
    assert_eq!(parent.receiver.deadline(), None);
}

/// The frontend keeps only larger versions, even when an object is reopened on the same pane. A late old value
/// before the fresh one must not make the fresh view's public version look older on any transport.
#[test]
fn udp_public_versions_outlive_a_reopened_key() {
    for peer in [Peer::App, Peer::Ssh, Peer::Udp] {
        let (mut sender, mut records) = udp_source();
        let mut parent = parent(&sender);
        let key = api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None };
        let _first = udp_values(&mut sender, peer, 0);
        udp_next(&mut sender, &mut records);
        let old = udp_values(&mut sender, peer, RECOVER);
        let (view, older) = (sent_view(&sender, 1, peer, false), version(&sender, 1));
        sender.command(0, commands::PtyOpen::ID, &key.encoded()).unwrap();
        // Have before the first new value waits for that value, even though the version floor is no longer zero: it
        // answers nothing of the old key. The call's own pass (Part::call) then sends the new key's first value.
        let mut out = Out::default(); out.peer = peer;
        sender.call(9, commands::PtyHave::ID, &api::StateHaveParams { object: 1, ..Default::default() }.encoded(), RECOVER, &mut out);
        let (results, mut new): (Vec<_>, Vec<_>) = out.envelopes.into_iter().partition(|e| matches!(e, api::Envelope::Result(_)));
        assert_eq!(results, [api::Envelope::Result(api::EnvelopeResult { route: 0, call: 9, outcome: Outcome::Ok(Vec::new()) })]);
        udp_remote(&mut parent, 9, commands::PtyOpen::ID, key.encoded(), RECOVER);
        new.extend(udp_values(&mut sender, peer, RECOVER));
        // The same screen; a viewer's prediction evidence names the new key's own input source (each open is one).
        let (fresh, newer) = (sent_view(&sender, 1, peer, false), version(&sender, 1));
        assert!(newer > older);
        let mut shown = udp_receive(&mut parent, 9, old, RECOVER);
        shown.extend(udp_receive(&mut parent, 9, new, RECOVER));
        assert_eq!(shown, [(older, view), (newer, fresh)].into_iter().map(|(version, view)| udp_packet(9, notify::Pty::State(api::PtyUpdate { object: 1, version, state: Some(view), final_state: None, status: None }))).collect::<Vec<_>>(), "{peer:?}");
    }
}

/// Cancellation discards only that object's pending transfer, keeps its newest value, and needs an explicit resume.
/// Recovery stays bounded to one reliable call and cannot be postponed forever by continuous incomplete output.
#[test]
fn udp_cancel_and_recovery_follow_the_subscription() {
    let (mut sender, mut records) = udp_source();
    sender.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 2, pane: 1, grid: None, above: None }.encoded()).unwrap();
    let mut out = Out::default(); out.peer = Peer::Udp;
    sender.values(0, &mut out);
    let initial = out.envelopes.clone();
    let other: Vec<_> = initial.iter().filter(|e| match e {
        api::Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
            Some(api::Notify::Pty(notify::Pty::Root(p))) => p.object != 1,
            Some(api::Notify::Pty(notify::Pty::Chunk(p))) => p.object != 1,
            _ => true,
        },
        _ => true,
    }).cloned().collect();
    let mut parent = parent(&sender);
    udp_remote(&mut parent, 3, commands::PtyOpen::ID, api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded(), 0);
    sender.call(2, commands::PtyCancel::ID, &api::StateCancelParams { object: 1 }.encoded(), 0, &mut out);
    let mut want = other; want.push(api::Envelope::Result(api::EnvelopeResult { route: 0, call: 2, outcome: Outcome::Ok(Vec::new()) }));
    assert_eq!(out.envelopes, want);
    udp_remote(&mut parent, 3, commands::PtyCancel::ID, api::StateCancelParams { object: 1 }.encoded(), 0);
    assert_eq!(udp_receive(&mut parent, 3, initial.clone(), RECOVER), []);
    assert_eq!(parent.receiver.deadline(), None);
    udp_next(&mut sender, &mut records);
    let paused = udp_values(&mut sender, Peer::Udp, RECOVER);
    let (newest, newer) = (sent_view(&sender, 1, Peer::Udp, false), version(&sender, 1));
    assert_eq!(udp_receive(&mut parent, 3, paused, RECOVER), []);
    udp_remote(&mut parent, 3, commands::PtyHave::ID, api::StateHaveParams { object: 1, ..Default::default() }.encoded(), RECOVER * 2);
    let resumed = udp_answer(&mut sender, &mut parent, RECOVER * 3, &mut BTreeSet::new());
    assert_eq!(resumed, [udp_packet(3, notify::Pty::State(api::PtyUpdate { object: 1, version: newer, state: Some(newest), final_state: None, status: None }))]);
    udp_remote(&mut parent, 3, commands::PtyClose::ID, api::PtyCloseParams { object: 1 }.encoded(), RECOVER * 4);
    // A root queues one reply now; its reliable call suppresses further calls until answered.
    udp_remote(&mut parent, 4, commands::PtyOpen::ID, api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded(), 0);
    for now in [0, RECOVER / 3, RECOVER * 2 / 3] { assert_eq!(udp_receive(&mut parent, 4, vec![initial[0].clone()], now), []); }
    assert_eq!(parent.receiver.deadline(), Some(RECOVER * 2 / 3));
    let mut private = Out::default();
    // A reactor pass: begin, then step (the shared native advances once per pass).
    parent.begin();
    parent.step(RECOVER, &[], &mut private).unwrap();
    assert_eq!(parent.receiver.requests.len(), 1);
    assert_eq!(parent.receiver.deadline(), None);
    parent.begin();
    parent.step(RECOVER * 100, &[], &mut private).unwrap();
    assert_eq!(parent.receiver.requests.len(), 1);
    let call = *parent.receiver.requests.keys().next().unwrap();
    assert_eq!(parent.heard(4, api::Envelope::Result(api::EnvelopeResult { route: 4, call, outcome: Outcome::Error("route ended".into()) }), RECOVER * 100, &mut private), []);
    // A refused recovery retires its call, not the still-open view (ec63e3829): a later pushed state resumes it.
    assert_eq!((parent.receiver.requests.len(), parent.receiver.hosts.len(), parent.receiver.deadline()), (0, 1, None));
    udp_remote(&mut parent, 5, commands::PtyOpen::ID, api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded(), 0);
    let whole = udp_packet(5, notify::Pty::State(api::PtyUpdate { object: 1, version: 1, state: Some(view_of(&sender, 1)), final_state: None, status: None }));
    assert_eq!(parent.heard(5, whole.clone(), 0, &mut private), [whole]);
    assert_eq!(parent.receiver.deadline(), None);
    parent.end(RECOVER);
    assert_eq!((parent.receiver.requests.len(), parent.receiver.hosts.len()), (0, 0));
}

#[test]
fn retry_does_not_postpone_a_missing_chunk_report() {
    use crate::udp::{Lanes, conn, key::Key, way::Way};
    use ssp::transport::Role;
    let (mut sender, _) = udp_source();
    let initial = udp_values(&mut sender, Peer::Udp, 0);
    let announced = initial.iter().find_map(|e| match e {
        Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
            Some(api::Notify::Pty(notify::Pty::Root(v))) => Some(v), _ => None,
        }, _ => None,
    }).unwrap();
    assert!(announced.count > 1);
    let lane = Lanes::new(Way::udp(Key([7; 16]), Role::Client, conn::VIEWER, Some(1)).unwrap(), true);
    let mut retry = Out::default(); retry.peer = Peer::Udp; retry.test_budget(&lane, RECOVER);
    sender.values(RECOVER, &mut retry);
    let have = api::StateHaveParams { object: 1, root: announced.root, count: announced.count, held: vec![(0, announced.count - 1)] };
    let mut response = Out::default(); response.peer = Peer::Udp;
    sender.call(99, commands::PtyHave::ID, &have.encoded(), RECOVER + 1, &mut response);
    let chunks: Vec<_> = response.envelopes.iter().filter_map(|e| match e {
        Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
            Some(api::Notify::Pty(notify::Pty::Chunk(v))) => Some(v.index), _ => None,
        }, _ => None,
    }).collect();
    assert_eq!(chunks, [announced.count - 1]);
}

/// A resize reports the exact rewrapped history ranges with the view (pty_state.history_reflow).
#[test]
fn resize_reports_the_exact_rewrapped_history() {
    let (source, _) = udp_source();
    pane(&source, 1, |p| {
        p.term = history_source().0;
        let mut expected = Vec::new();
        for (cols, rows) in [(41, 5), (120, 30), (80, 24)] {
            p.reflow.resize(&mut p.term, cols, rows);
            let (start, end) = p.term.frame().scrollback;
            expected.push(api::PtyHistoryRange { start, end });
            expected.retain(|range| range.end > start);
            let mut view = state(&p.term, None, false);
            view.history_reflow = expected.clone();
            assert_eq!(p.reflow.state(&p.term, None, false), view);
        }
    });
}

/// One gesture is resolved from current modes: complete encoded input or this object's history, never both.
#[test]
fn wheel_uses_the_program_modes() {
    let mut pty = showing(term::Term::new(term::Config { cols: 8, rows: 2, ..Default::default() }));
    pty.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded()).unwrap();
    let snapshot = term::Term::new(term::Config { cols: 8, rows: 2, ..Default::default() }).snapshot();
    let base = snapshot.frame.display.modes;
    // policy, mouse, alternate screen, alternate scroll, Shift
    let mut cases = vec![
        ("history", term::MouseEvents::None, false, true, false),
        ("history", term::MouseEvents::None, false, true, true),
        ("arrows", term::MouseEvents::None, true, true, false),
        ("arrows", term::MouseEvents::None, true, true, true),
        ("none", term::MouseEvents::None, true, false, false),
    ];
    for mouse in [term::MouseEvents::X10, term::MouseEvents::Normal, term::MouseEvents::Button, term::MouseEvents::Any] {
        cases.extend([("mouse", mouse, false, true, false), ("mouse", mouse, true, true, false),
            ("history", mouse, false, true, true), ("none", mouse, true, true, true)]);
    }
    let queued = |pty: &Pty| pane(pty, 1, |p| (p.queue.iter().copied().collect::<Vec<u8>>(), p.term.snapshot().view()));
    for (policy, mouse, alt, alternate_scroll, shift) in cases {
        for format in [term::MouseFormat::X10, term::MouseFormat::Utf8, term::MouseFormat::Sgr, term::MouseFormat::Urxvt, term::MouseFormat::SgrPixels] {
            for (cursor_keys, kitty) in [(false, 0), (true, 0), (false, 31)] {
                for (horizontal, vertical) in [(0, 0), (2, 3), (-2, -3), (4, -5)] {
                    let mut snapshot = snapshot.clone();
                    let modes = term::Modes { mouse, mouse_format: format, alternate_scroll, cursor_keys, kitty, ..base };
                    snapshot.frame.display.modes = modes;
                    snapshot.frame.display.alt = alt;
                    pane(&pty, 1, |p| { p.term = term::Term::restore(term::Config::default(), &snapshot); p.queue.clear(); });
                    pty.objects.get_mut(&1).unwrap().top = None;
                    let before = queued(&pty).1;
                    let event = api::PtyWheelParams { object: 1, horizontal, vertical, mods: api::PtyMods { shift, ctrl: true, ..Default::default() }, column: 3, row: 1, x: 37, y: 29 };
                    let mut expected = Vec::new();
                    if policy == "mouse" {
                        for (count, button) in [(vertical, if vertical > 0 { term::Button::Four } else { term::Button::Five }),
                            (horizontal, if horizontal > 0 { term::Button::Six } else { term::Button::Seven })] {
                            let report = term::mouse(&term::Mouse { action: term::Action::Press, button: Some(button), mods: term::Mods::CTRL, cell: (3, 1), pixel: (37, 29) }, &modes);
                            expected.extend(report.repeat(count.unsigned_abs() as usize));
                        }
                    } else if policy == "arrows" {
                        let event = term::KeyEvent { key: if vertical > 0 { term::Key::Up } else { term::Key::Down }, action: term::Action::Press, mods: term::Mods::default(), consumed: term::Mods::default(), text: String::new(), composing: false, base: None };
                        expected = term::key(&event, &modes, &term::Keyboard::default()).repeat(vertical.unsigned_abs() as usize);
                    }
                    pty.command(0, commands::PtyWheel::ID, &event.encoded()).unwrap();
                    let (queue, view) = queued(&pty);
                    assert_eq!((queue, pty.objects[&1].top, view), (expected, None, before), "{policy} {modes:?} shift={shift} ({horizontal},{vertical})");
                }
            }
        }
    }
    // Invalid bulk gestures fail atomically instead of expanding an unbounded input queue.
    for (horizontal, vertical) in [(i32::MIN, 0), (0, i32::MAX)] {
        let now = |pty: &Pty| { let top = pty.objects[&1].top; pane(pty, 1, |p| (p.queue.clone(), top, state(&p.term, top, false))) };
        let before = now(&pty);
        let event = api::PtyWheelParams { object: 1, horizontal, vertical, mods: Default::default(), column: 0, row: 0, x: 0, y: 0 };
        assert_eq!(pty.command(0, commands::PtyWheel::ID, &event.encoded()), Err("wheel step count does not fit u16".into()));
        assert_eq!(now(&pty), before);
    }
}

/// Captured primary history scrolls per viewer; both boundaries and return-to-follow work without program input.
#[test]
fn wheel_moves_only_its_view_of_recorded_history() {
    let term = history_source().0;
    let frame = term.frame();
    assert!(!frame.display.alt && frame.display.modes.mouse == term::MouseEvents::None && frame.scrollback.1 - frame.scrollback.0 > 2);
    let mut pty = showing(term);
    pty.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 60000, pane: 1, grid: None, above: None }.encoded()).unwrap();
    pty.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 60001, pane: 1, grid: None, above: None }.encoded()).unwrap();
    let ((floor, end), before, queue) = pane(&pty, 1, |p| (p.term.frame().scrollback, p.term.snapshot().view(), p.queue.clone()));
    pty.objects.get_mut(&60001).unwrap().top = Some(floor);
    for (vertical, top) in [(1, Some(end - 1)), (1, Some(end - 2)), (65535, Some(floor)), (-1, Some(floor + 1)), (-65535, None)] {
        let event = api::PtyWheelParams { object: 60000, horizontal: 2, vertical, mods: Default::default(), column: 0, row: 0, x: 0, y: 0 };
        pty.command(0, commands::PtyWheel::ID, &event.encoded()).unwrap();
        let (view_top, other_top) = (pty.objects[&60000].top, pty.objects[&60001].top);
        let (value, wanted, now_queue, now_view) = pane(&pty, 1, |p| (state(&p.term, view_top, false), expected(&p.term, top), p.queue.clone(), p.term.snapshot().view()));
        assert_eq!((view_top, other_top, lines(&value), seen(&value), now_queue, now_view), (top, Some(floor), wanted.0, wanted.1, queue.clone(), before.clone()));
    }
}

/// A pane that ends keeps its view's final state (the primary screen, no cursor if the program was on the alternate
/// one) and its history readable by range until the views close; then the native pane goes.
#[test]
fn ended_views_keep_the_final_catalog_until_close() {
    for (peer, alt) in [Peer::App, Peer::Ssh, Peer::Udp].into_iter().flat_map(|peer| [false, true].map(|alt| (peer, alt))) {
        // A pane mux no longer lists (not one of the fixture model's nodes), so it can go once its views close.
        const ENDED: u16 = 900;
        let mut source = showing_on(history_source().0, ENDED);
        source.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 1, pane: ENDED, grid: None, above: None }.encoded()).unwrap();
        let mut final_state = view_of(&source, ENDED);
        if alt {
            pane(&source, ENDED, |p| { p.term.feed(b"\x1b[?1049hALTERNATE"); });
            final_state.cursor = None;
        }
        pane(&source, ENDED, |p| p.ended = Some(None));
        final_state.prediction = sent_view(&source, 1, peer, true).prediction;
        let mut receiver = Receiver::default();
        receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID,
            params: api::PtyOpenParams { object: 1, pane: ENDED, grid: None, above: None }.encoded() }), 0);
        let mut got = Vec::new();
        for envelope in udp_values(&mut source, peer, 0) { got.extend(receiver.heard(0, envelope, 0)); }
        assert_eq!(got, [udp_packet(0, notify::Pty::State(api::PtyUpdate { object: 1, version: version(&source, 1), state: None, final_state: Some(final_state.clone()), status: None }))]);
        let range = final_state.history_blocks[0].clone();
        let expected = api::PtyHistory { lines: pane(&source, ENDED, |p| p.term.scrollback(range.start).take((range.end - range.start) as usize)
            .map(|u| match u { term::Unit::Scrollback { line: row, .. } => line(&row), _ => unreachable!() }).collect()), range: range.clone() };
        source.command(0, commands::PtyHistory::ID, &api::PtyHistoryParams { object: 2, pane: ENDED, range }.encoded()).unwrap();
        assert_eq!(api::PtyHistory::decode(&source.objects[&2].value), Some(expected));
        source.command(0, commands::PtyClose::ID, &api::PtyCloseParams { object: 2 }.encoded()).unwrap();
        source.command(0, commands::PtyClose::ID, &api::PtyCloseParams { object: 1 }.encoded()).unwrap();
        source.begin();
        source.step(1, &[], &mut Out::default()).unwrap();
        assert!(!source.helper.native().borrow().panes.contains_key(&ENDED), "an ended pane no view leases goes");
    }
}

/// A value's lines as term's own lines, through term's frames (helper/term frames.rs).
fn lines(state: &api::PtyState) -> Vec<term::Line> {
    state.lines.iter().map(|l| {
        let flags = |a: &api::PtyAttr| {
            let s = &a.style;
            let bits = [s.bold, s.faint, s.italic, s.blink, s.inverse, s.invisible, s.strike, s.overline];
            bits.iter().rev().fold(0u16, |n, b| n << 1 | u16::from(*b)) | a.underline.0 << 8 | a.semantic.0 << 12
        };
        let color = |c: &api::PtyColor| match c {
            api::PtyColor::Index(i) => messages::Color::Index(*i),
            api::PtyColor::Rgb(c) => messages::Color::Rgb(messages::Rgb { red: c.red, green: c.green, blue: c.blue }),
            _ => messages::Color::Default,
        };
        let attrs = l.attrs.iter().map(|a| messages::Attr {
            flags: flags(a), fg: color(&a.fg), bg: color(&a.bg), underline: color(&a.underline_color),
            link: a.link.as_ref().map(|k| messages::Hyperlink { id: k.id.clone(), uri: k.uri.clone() }),
        });
        let runs = l.runs.iter().map(|r| messages::Run { length: r.length, attr: r.attr });
        let written = l.runs.iter().map(|r| r.length).sum();
        let line = messages::Line { columns: l.cols, written, wrapped: l.wrapped, text: l.text.clone(), attrs: attrs.collect(), runs: runs.collect(), prompt: messages::PromptMark(l.prompt.0) };
        let header = messages::UnitHeader { namespace: messages::Namespace::ROW, version: 1, ..Default::default() };
        match term::frames::read([messages::Frame::Row(header, line)]).as_deref() {
            Some([(_, term::Unit::Row(row))]) => row.line.clone(),
            other => panic!("a line that does not read back: {other:?}"),
        }
    }).collect()
}

/// What the view of `term` shows with its top row at history position `top` (none: the screen): its rows as term has
/// them (the history's, then the screen's), its size, cursor and modes, as the display says.
fn expected(term: &term::Term, top: Option<u64>) -> (Vec<term::Line>, (u16, u16, Option<(u16, u16, bool)>, bool, bool)) {
    let snapshot = term.snapshot();
    let d = &snapshot.frame.display;
    let screen = snapshot.buffers[usize::from(d.alt)].iter().map(|row| row.line.clone());
    let history: Vec<term::Line> = match top.filter(|_| !d.alt) {
        Some(top) => term.scrollback(top).map(|unit| match unit {
            term::Unit::Scrollback { line, .. } => line,
            unit => panic!("{unit:?}"),
        }).collect(),
        None => Vec::new(),
    };
    let above = history.len().min(usize::from(d.rows)) as u16;
    let rows = history.into_iter().chain(screen).take(usize::from(d.rows)).collect();
    let cursor = (d.visible && d.y + above < d.rows).then_some((d.x, d.y + above, d.blink));
    (rows, (d.cols, d.rows, cursor, d.alt, d.modes.reverse))
}

fn seen(state: &api::PtyState) -> (u16, u16, Option<(u16, u16, bool)>, bool, bool) {
    (state.cols, state.rows, state.cursor.map(|c| (c.x, c.y, c.blink)), state.flags.alt, state.flags.reverse)
}

/// A lost live view recovers before new or retrying history, regardless of object id. Whole pushes are dropped;
/// a new block opens exactly when the view and an older block need their first root retry.
#[test]
fn history_recovery_keeps_views_first() {
    let term = history_source().0;
    let (start, end) = term.history().next().unwrap();
    let mut source = showing(term);
    source.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 60000, pane: 1, grid: None, above: None }.encoded()).unwrap();
    let range = api::PtyHistoryRange { start, end };
    source.command(0, commands::PtyHistory::ID, &api::PtyHistoryParams { object: 1, pane: 1, range: range.clone() }.encoded()).unwrap();
    let mut out = Out::default();
    out.peer = Peer::Udp;
    source.values(0, &mut out);
    out.envelopes.clear();
    source.command(0, commands::PtyHistory::ID, &api::PtyHistoryParams { object: 2, pane: 1, range }.encoded()).unwrap();
    source.values(RECOVER, &mut out);
    let roots: Vec<_> = out.envelopes.iter().filter_map(|e| match e { Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
        api::Notify::Pty(notify::Pty::Root(r)) => Some(r.object), _ => None,
    }, _ => None }).collect();
    assert_eq!(roots, [60000, 2, 1]);
}

/// History is the recorded rows, independently opened by range, never a change to the visible view. Both whole
/// transports and the core-free UDP receiver produce identical blocks; lost whole pushes recover and go quiet.
#[test]
fn recorded_history_opens_as_immutable_blocks() {
    for peer in [Peer::App, Peer::Ssh, Peer::Udp] {
        let (mut source, _) = udp_source();
        let (mut term, records) = history_source();
        for record in records {
            match record.kind.as_str() {
                "size" => { term.resize(record.number(0) as u16, record.number(1) as u16); }
                "out" => { term.feed(&record.bytes); }
                _ => {}
            }
        }
        let rows: Vec<term::Line> = term.scrollback(0).map(|unit| match unit { term::Unit::Scrollback { line, .. } => line, _ => unreachable!() }).collect();
        let view = state(&term, None, false);
        let ranges = view.history_blocks.clone();
        assert!(ranges.len() > 1 && rows.len() > usize::from(view.rows), "the recording contains multiple history blocks");
        assert_eq!(ranges.iter().flat_map(|r| r.start..r.end).collect::<Vec<_>>(), (view.history_start..view.history_end).collect::<Vec<_>>());
        assert_eq!(term.history().collect::<Vec<_>>(), ranges.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>());
        pane(&source, 1, |p| p.term = term);
        source.command(0, commands::PtyClose::ID, &api::PtyCloseParams { object: 1 }.encoded()).unwrap();
        source.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 60000, pane: 1, grid: None, above: None }.encoded()).unwrap();
        let mut receiver = Receiver::default();
        receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: PART, command: commands::PtyOpen::ID, params: api::PtyOpenParams { object: 60000, pane: 1, grid: None, above: None }.encoded() }), 0);
        let mut expected = Vec::new();
        for (index, range) in ranges.iter().enumerate() {
            let p = api::PtyHistoryParams { object: index as u32 + 1, pane: 1, range: range.clone() };
            source.command(0, commands::PtyHistory::ID, &p.encoded()).unwrap();
            receiver.relay(Envelope::Call(api::EnvelopeCall { route: 0, call: p.object as u64 + 1, part: PART, command: commands::PtyHistory::ID, params: p.encoded() }), 0);
            let lines = rows[(range.start - view.history_start) as usize..(range.end - view.history_start) as usize].iter().map(line).collect();
            expected.push((p.object, api::PtyHistory { range: range.clone(), lines }));
        }
        // Invalid keys fail before replacing an existing object. History takes no program input or scrolling.
        for range in [api::PtyHistoryRange { start: 0, end: 0 }, api::PtyHistoryRange { start: view.history_end, end: view.history_end + 1 },
            api::PtyHistoryRange { start: ranges[0].end, end: ranges[0].start }] {
            assert!(source.command(0, commands::PtyHistory::ID, &api::PtyHistoryParams { object: 1, pane: 1, range }.encoded()).is_err());
        }
        assert!(source.command(0, commands::PtySend::ID, &api::PtySendParams { object: 1, bytes: b"ignored".to_vec() }.encoded()).is_err());
        assert!(source.command(0, commands::PtyScroll::ID, &api::PtyScrollParams { object: 1, top: None }.encoded()).is_err());
        let top = source.objects[&60000].top;
        assert_eq!(pane(&source, 1, |p| state(&p.term, top, false)), view);
        let mut out = Out::default();
        out.peer = peer;
        source.values(0, &mut out);
        let ids: Vec<u32> = out.envelopes.iter().filter_map(|e| match e { Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
            api::Notify::Pty(notify::Pty::State(p)) => Some(p.object), api::Notify::Pty(notify::Pty::History(p)) => Some(p.object),
            api::Notify::Pty(notify::Pty::Root(p)) => Some(p.object), _ => None,
        }, _ => None }).collect();
        assert_eq!(ids, std::iter::once(60000).chain(1..=ranges.len() as u32).collect::<Vec<_>>(), "views go before history even with larger object ids");
        if peer == Peer::Udp { out.envelopes.retain(|e| !matches!(e, Envelope::Notify(n) if matches!(api::Notify::read(n.part, n.notify, &n.data).map(|n| match n { api::Notify::Pty(n) => carried(n), _ => unreachable!() }), Some(Ok(n)) if n.object() == 1))); }
        let (mut shown, mut serial) = (Vec::new(), 100);
        for now in (0..20).map(|n| n * RECOVER) {
            for e in out.envelopes.drain(..) { shown.extend(receiver.heard(0, e, now)); }
            receiver.recover(now, |route, command, params| {
                assert_eq!(route, 0);
                serial += 1;
                source.call(serial, command, &params, now, &mut out);
                serial
            });
            source.values(now, &mut out);
        }
        let histories = |envelopes: &[Envelope]| {
            let mut blocks: Vec<_> = envelopes.iter().filter_map(|e| match e { Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
                api::Notify::Pty(notify::Pty::History(p)) => Some((p.object, p.history)), _ => None,
            }, _ => None }).collect();
            blocks.sort_by_key(|(object, _)| *object);
            blocks
        };
        // Since 34a8665e1 a direct link also pushes the live view's own history after its states (view::unsent): every
        // row once, in order, on the view's object; over UDP, whose view object holds one value, none.
        let (pushed, opened): (Vec<_>, Vec<_>) = histories(&shown).into_iter().partition(|(object, _)| *object == 60000);
        assert_eq!(opened, expected);
        let rows_pushed: Vec<api::PtyLine> = pushed.iter().flat_map(|(_, h)| h.lines.clone()).collect();
        assert_eq!(rows_pushed, if peer == Peer::Udp { Vec::new() } else { rows.iter().map(line).collect() }, "{peer:?}: the view's pushed history");
        assert_eq!(receiver.deadline(), None);
        assert!(source.objects.values().all(|o| o.resend.deadline().is_none()));
        assert!(out.envelopes.is_empty());
        // Even rewrap and the pane's end cannot change a range already opened. Reliable reads still return it.
        pane(&source, 1, |p| { p.reflow.resize(&mut p.term, 31, 8); p.ended = Some(None); });
        source.values(RECOVER * 100, &mut out);
        assert_eq!(histories(&out.envelopes), []);
        out.envelopes.clear();
        out.peer = Peer::App;
        for (object, _) in &expected {
            source.call(1000 + u64::from(*object), commands::PtyHave::ID, &api::StateHaveParams { object: *object, root: Vec::new(), count: 0, held: Vec::new() }.encoded(), RECOVER * 100, &mut out);
        }
        assert_eq!(histories(&out.envelopes), expected);
    }
}

/// A pty part and the mux part of one fixture helper, stepped as the reactor passes (begin, then each part): panes
/// mux makes in its native backend run real programs, whose states the pty part sends.
struct Live { mux: crate::parts::mux::Mux, pty: Pty, muxed: Out, out: Out, call: u64, now: u64, root: PathBuf }

impl Drop for Live {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.root); }
}

impl Live {
    fn new(name: &str) -> Self {
        // The root holds sockets (a tmux server's): below the run's short folder for them.
        let root = isolation::sockets().join(format!("dispatch-pty-live-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let helper = Helper::fixture(false);
        let client = crate::parts::mux::Client::new(&helper);
        let mux = crate::parts::mux::Mux::new(helper.clone(), Default::default(), client.clone()).unwrap();
        Self { mux, pty: Pty::new(helper, client), muxed: Out::default(), out: Out::default(), call: 0, now: 0, root }
    }

    /// One reactor pass, after waiting for the parts' descriptors (10 ms at most): each part steps with its own ones' readiness.
    fn pass(&mut self) {
        let (mux, pty) = (self.mux.descriptors(), self.pty.descriptors());
        let fds: Vec<_> = mux.iter().chain(&pty).map(|(fd, r, w)| (fd.host().unwrap(), *r, *w)).collect();
        let ready = crate::io::wait_on(&fds, Some(10));
        self.now += 10;
        self.mux.begin();
        self.pty.begin();
        self.mux.step(self.now, &ready[..mux.len()], &mut self.muxed).unwrap();
        self.pty.step(self.now, &ready[mux.len()..], &mut self.out).unwrap();
    }

    /// A mux command, answered: its outcome.
    fn mux(&mut self, command: u16, params: Vec<u8>) -> Outcome {
        self.call += 1;
        let call = self.call;
        self.mux.call(call, command, &params, self.now, &mut self.muxed);
        for _ in 0..3000 {
            if let Some(at) = self.muxed.envelopes.iter().position(|e| matches!(e, Envelope::Result(r) if r.call == call)) {
                let Envelope::Result(r) = self.muxed.envelopes.remove(at) else { unreachable!() };
                return r.outcome;
            }
            self.pass();
        }
        panic!("mux call {command} unanswered");
    }

    /// A pane of the native backend running `command` (none: the shell), in this test's directory. A command is one
    /// program, as a Mac runs it (`exec -l <command>`, native.rs `prepare`): a script goes through `/bin/sh -c`.
    fn create(&mut self, command: Option<&str>) -> u16 {
        let answer = self.mux(commands::MuxCreate::ID, api::MuxCreateParams { parent: 0, directory: Some(self.root.as_os_str().as_encoded_bytes().to_vec()), command: command.map(String::from), ..Default::default() }.encoded());
        let Outcome::Ok(bytes) = answer else { panic!("create: {answer:?}") };
        commands::MuxCreate::read_result(&bytes).unwrap().pane
    }

    /// A pty command, as the app calls it.
    fn pty(&mut self, call: u64, command: u16, params: Vec<u8>) { self.pty.call(call, command, &params, self.now, &mut self.out); }

    /// Passes until the newest state sent for `object` shows `what` (30 s at most): that state's text.
    fn until(&mut self, object: u32, what: &str) -> String {
        let start = std::time::Instant::now();
        while !text(&self.out, object).contains(what) && start.elapsed().as_secs() < 30 { self.pass(); }
        text(&self.out, object)
    }
}

/// The newest state sent for `object` (its pty.state on route 0), read back; none before the first.
fn value(out: &Out, object: u32) -> Option<api::PtyState> {
    let updates = out.envelopes.iter().filter_map(|e| match e {
        api::Envelope::Notify(n) if n.route == 0 => match api::Notify::read(n.part, n.notify, &n.data)? {
            api::Notify::Pty(notify::Pty::State(u)) if u.object == object => Some(u),
            _ => None,
        },
        _ => None,
    });
    updates.last().and_then(|last| last.state.clone())
}

/// The text of the rows of the newest state sent for `object`.
fn text(out: &Out, object: u32) -> String {
    value(out, object).map_or(String::new(), |state| {
        lines(&state).iter().map(|l| l.cells.iter().map(|c| l.text(*c)).collect::<String>()).collect::<Vec<_>>().join("\n")
    })
}

/// A pane of the shared instance (a native terminal mux made), opened (pty.open, through the part's interface): its
/// state comes as pty.state, whole, showing the program's output, each one sent differing from the one before and newer.
#[test]
fn a_pane_of_the_shared_instance_sends_its_state() {
    if isolation::isolated() { return; }
    let mut live = Live::new("shared");
    let id = live.create(Some("/bin/sh -c 'printf pty-e2e; exec sleep 30'"));
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 3, pane: id, grid: None, above: None }.encoded());
    assert!(live.until(3, "pty-e2e").contains("pty-e2e"));
    let results: Vec<&api::EnvelopeResult> = live.out.envelopes.iter().filter_map(|e| match e { api::Envelope::Result(r) => Some(r), _ => None }).collect();
    assert_eq!(results, vec![&api::EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(Vec::new()) }]);
    let sent: Vec<api::PtyUpdate> = live.out.envelopes.iter().filter_map(|e| match e {
        api::Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
            api::Notify::Pty(notify::Pty::State(u)) => Some(u),
            _ => None,
        },
        _ => None,
    }).collect();
    assert!(!sent.is_empty() && sent.iter().all(|u| u.object == 3) && sent.windows(2).all(|w| w[0].state != w[1].state && w[0].version < w[1].version), "a state sent twice");
}

/// A shell in a terminal of the native backend, opened as a pane: its prompt shows in the value; text pasted and keys
/// typed reach the pty (encoded for the shell's modes by the helper), and the shell's echo comes back in the value; a
/// command whose output leaves the screen, viewed from its oldest history row, shows the history's rows then the
/// screen's, as the terminal has them.
#[test]
fn typing_reaches_the_pty() {
    if isolation::isolated() { return; }
    let mut live = Live::new("typing");
    let id = live.create(None);
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 7, pane: id, grid: None, above: None }.encoded());
    assert!(live.until(7, "$").contains('$'), "no prompt");
    live.pty(2, commands::PtyPaste::ID, api::PtyPasteParams { object: 7, text: "echo hi-$((40+2))".into() }.encoded());
    let enter = api::PtyKeyParams {
        object: 7, key: api::PtyKey::Named(api::PtyNamed::ENTER), action: api::PtyAction::PRESS, mods: api::PtyMods::default(),
        consumed: api::PtyMods::default(), text: String::new(), composing: false, base: None,
    };
    live.pty(3, commands::PtyKey::ID, enter.encoded());
    let shown = live.until(7, "hi-42");
    assert!(shown.contains("hi-42"), "{shown}");
    live.pty(4, commands::PtySend::ID, api::PtySendParams { object: 7, bytes: b"seq 1000 1060\r".to_vec() }.encoded());
    // Its last line as a row of its own: the echoed command line ends with "1060" too, before seq has run.
    assert!(live.until(7, "\n1060\n").contains("\n1060\n"), "no seq output");
    let (floor, end) = pane(&live.pty, id, |p| p.term.frame().scrollback);
    assert!(end > floor, "no history");
    let wanted = pane(&live.pty, id, |p| expected(&p.term, Some(floor)));
    live.pty(5, commands::PtyScroll::ID, api::PtyScrollParams { object: 7, top: Some(floor) }.encoded());
    let state = value(&live.out, 7).unwrap();
    assert_eq!((lines(&state), seen(&state)), wanted);
}

/// A program that asked for focus reports (mode 1004) hears when its pane gets the focus and loses it (mux.focus); one
/// that asked for visibility reports (mode 2033) hears when the app hides its pane and shows it again (mux.show).
#[test]
fn focus_and_visibility_reach_the_program() {
    if isolation::isolated() { return; }
    let mut live = Live::new("focus");
    let id = live.create(Some("/bin/sh -c \"printf '\\033[?1004h\\033[?2033h'; exec cat -v\""));
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 7, pane: id, grid: None, above: None }.encoded());
    // Its modes set (the state shows it took them) before the focus moves.
    let start = std::time::Instant::now();
    while !value(&live.out, 7).is_some_and(|s| s.focus) && start.elapsed().as_secs() < 30 { live.pass(); }
    for (command, params, what) in [
        (commands::MuxFocus::ID, api::MuxFocusParams { pane: Some(id) }.encoded(), "^[[I"),
        (commands::MuxFocus::ID, api::MuxFocusParams { pane: None }.encoded(), "^[[O"),
        (commands::MuxShow::ID, api::MuxShowParams { pane: id, shown: false, at: live.now }.encoded(), "^[[?999;2n"),
        (commands::MuxShow::ID, api::MuxShowParams { pane: id, shown: true, at: live.now }.encoded(), "^[[?999;1n"),
    ] {
        assert_eq!(live.mux(command, params), Outcome::Ok(Vec::new()));
        assert!(live.until(7, what).contains(what), "{what}: {}", text(&live.out, 7));
    }
}

/// A program's exit ends its leased view: the last state is the final one with the program's status (`dispatch-helper
/// ssh` exits with it, as ssh exits with its remote shell's).
#[test]
fn captured_terminal_exit_finishes_its_leased_view() {
    if isolation::isolated() { return; }
    let mut live = Live::new("exit");
    let id = live.create(Some("/bin/sh -c 'printf EXIT_READY; IFS= read -r line; exit 17'"));
    // The phone grants native lifecycle explicitly; an unrestricted local client masked losing the node at exit.
    *live.pty.helper.policy().borrow_mut() = Some([api::permission_capability_names::SHELL_LIFECYCLE.to_owned()].into_iter().collect());
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 1, pane: id, grid: None, above: None }.encoded());
    assert!(live.until(1, "EXIT_READY").contains("EXIT_READY"));
    live.pty(2, commands::PtySend::ID, api::PtySendParams { object: 1, bytes: b"\n".to_vec() }.encoded());
    let last = |out: &Out| out.envelopes.iter().filter_map(|envelope| match envelope {
        Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
            api::Notify::Pty(notify::Pty::State(value)) if value.object == 1 => Some((value.state, value.final_state, value.status)), _ => None,
        }, _ => None,
    }).last();
    let start = std::time::Instant::now();
    while !last(&live.out).is_some_and(|(state, _, _)| state.is_none()) && start.elapsed().as_secs() < 30 { live.pass(); }
    let expected = pane(&live.pty, id, |p| state(&p.term, None, true));
    assert_eq!(last(&live.out), Some((None, Some(expected), Some(17))));
    let owner = live.pty.helper.native();
    let native = owner.borrow();
    assert!(live.pty.objects[&1].finalizing(&native, &live.pty.client, &live.pty.helper));
    *live.pty.helper.policy().borrow_mut() = Some(BTreeSet::new());
    assert!(!live.pty.objects[&1].finalizing(&native, &live.pty.client, &live.pty.helper), "withdrawn lifecycle permission still denies the final view");
}

/// A recorded terminal fixture's output (term/fixtures, PROVENANCE.md) fed to native pane 1 of a pty part with object 1
/// open on it from the start, as the pane reads it: the pane's term, and beside it the same bytes fed to a term directly.
fn recorded(name: &str) -> (Pty, term::Term) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures").join(name);
    let records = fixture::file(path.to_str().unwrap());
    let size = records.iter().find(|r| r.kind == "size").expect("a recorded size");
    let config = term::Config { cols: size.number(0) as u16, rows: size.number(1) as u16, events: 4096, ..Default::default() };
    let mut pty = showing(term::Term::new(config.clone()));
    pty.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded()).unwrap();
    let mut direct = term::Term::new(config);
    pane(&pty, 1, |p| for record in records.iter().skip_while(|r| !std::ptr::eq(*r, size)).skip(1) {
        match record.kind.as_str() {
            "size" => { p.reflow.resize(&mut p.term, record.number(0) as u16, record.number(1) as u16); direct.resize(record.number(0) as u16, record.number(1) as u16); }
            "out" => { p.term.feed(&record.bytes); direct.feed(&record.bytes); }
            _ => {}
        }
    });
    (pty, direct)
}

/// The fixtures with events (OSC 52 clipboard writes, bells, notifications) and history.
const RECORDED: [&str; 4] = ["codex.stream", "shell.stream", "apps/pi.stream", "claude.stream"];

/// The events term holds for `term`'s bytes, as pane `pane`'s object gets them (bells are mux's).
fn wanted(term: &term::Term, pane: u16) -> Vec<api::PtyEvent> {
    term.events(0).filter_map(|unit| match unit {
        term::Unit::Event { position, event, .. } => Some(api::PtyEvent { object: Some(u32::from(pane)), position, what: happened(event, term)? }),
        _ => None,
    }).collect()
}

/// The events sent for `object` (none: a multiplexer's own), in order.
fn events(out: &Out, object: Option<u32>) -> Vec<api::PtyEvent> {
    out.envelopes.iter().filter_map(|e| match e {
        api::Envelope::Notify(n) if n.route == 0 => match api::Notify::read(n.part, n.notify, &n.data)? {
            api::Notify::Pty(notify::Pty::Event(e)) if e.object == object => Some(e),
            _ => None,
        },
        _ => None,
    }).collect()
}

/// A recorded terminal's output is the value of the pane opened on it: its lines are term's own lines for those bytes,
/// whole, its size, cursor and modes what term's display says; with the view at its oldest history row, the history's rows
/// then the screen's. Its events are term's for those bytes, each sent once, a clipboard written with term's bytes for it.
#[test]
fn recorded_terminals_are_their_values() {
    let (mut checked, mut copies) = (0, 0);
    for name in RECORDED {
        let (mut pty, direct) = recorded(name);
        let mut out = Out::default();
        pty.values(0, &mut out);
        pty.values(1, &mut out);
        // This capture can end during a program's redraw. Advance the shared pane clock past the hold.
        pane(&pty, 1, |p| { p.synchronized_output(0); p.synchronized_output(1_000); });
        pty.values(1_000, &mut out);
        let wanted = wanted(&direct, 1);
        copies += wanted.iter().filter(|e| matches!(&e.what, api::PtyHappened::Copy(c) if !c.contents.is_empty())).count();
        assert_eq!(events(&out, Some(1)), wanted, "{name} events, each once");
        let state = value(&out, 1).expect("a value was sent");
        let (rows, display) = expected(&direct, None);
        assert_eq!((lines(&state), seen(&state)), (rows, display), "{name}");
        // Its oldest history row on top.
        let floor = direct.frame().scrollback.0;
        pty.call(1000, commands::PtyScroll::ID, &api::PtyScrollParams { object: 1, top: Some(floor) }.encoded(), 1_001, &mut out);
        let state = value(&out, 1).unwrap();
        let (rows, display) = expected(&direct, Some(floor));
        assert_eq!((lines(&state), seen(&state), state.top), (rows, display, Some(floor)), "{name} scrolled");
        checked += 1;
    }
    assert!(checked > 0 && copies > 0, "the recordings gave {checked} terminals and wrote {copies} clipboards");
}

/// The recordings' events read at 0 and sent at each kind's limit and just past it: the ones within their limit are
/// sent, whole, the rest are not.
#[test]
fn late_events_are_skipped() {
    let mut skipped = BTreeSet::new();
    for name in RECORDED {
        for at in [10_000, 10_001, 60_000, 60_001] {
            let (mut pty, direct) = recorded(name);
            // Each event was read at 0.
            pane(&pty, 1, |p| for unit in direct.events(0) { if let term::Unit::Event { position, .. } = unit { p.read.insert(position, 0); } });
            let mut out = Out::default();
            pty.values(at, &mut out);
            let all = wanted(&direct, 1);
            let fresh: Vec<api::PtyEvent> = all.iter().filter(|e| limit(&e.what) >= at).cloned().collect();
            skipped.extend(all.iter().filter(|e| limit(&e.what) < at).map(|e| limit(&e.what)));
            assert_eq!(events(&out, Some(1)), fresh, "{name} at {at}");
        }
    }
    assert_eq!(skipped, BTreeSet::from([10_000, 60_000]), "the recordings hold events of both limits");
}

/// Panes the app hides (mux.show) get a newer state a second after the last at most (within 5 min of hiding), and the
/// newest once it is due: the same state as when shown. The recordings' output comes 100 ms apart.
#[test]
fn hidden_panes_get_states_less_often() {
    let mut spaced = 0;
    for name in RECORDED {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures").join(name);
        let records = fixture::file(path.to_str().unwrap());
        let size = records.iter().find(|r| r.kind == "size").unwrap();
        let config = term::Config { cols: size.number(0) as u16, rows: size.number(1) as u16, events: 4096, ..Default::default() };
        let mut pty = showing(term::Term::new(config.clone()));
        pty.helper.native().borrow_mut().shown.show(1, false, 0);
        pty.command(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded()).unwrap();
        let mut direct = term::Term::new(config);
        let (mut out, mut times, mut now) = (Out::default(), Vec::new(), 0);
        for record in records.iter().skip_while(|r| !std::ptr::eq(*r, size)).skip(1) {
            match record.kind.as_str() {
                "size" => { pane(&pty, 1, |p| { p.reflow.resize(&mut p.term, record.number(0) as u16, record.number(1) as u16); }); direct.resize(record.number(0) as u16, record.number(1) as u16); }
                "out" => { pane(&pty, 1, |p| { p.term.feed(&record.bytes); }); direct.feed(&record.bytes); }
                _ => continue,
            }
            now += 100;
            pane(&pty, 1, |p| p.synchronized_output(now));
            pty.values(now, &mut out);
            times.resize(out.envelopes.len(), now);
        }
        now += 1_000;
        pane(&pty, 1, |p| p.synchronized_output(now));
        pty.values(now, &mut out);
        times.resize(out.envelopes.len(), now);
        let sent: Vec<u64> = out.envelopes.iter().zip(&times).filter_map(|(e, at)| match e {
            api::Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data)? {
                api::Notify::Pty(notify::Pty::State(u)) if u.object == 1 => Some(*at),
                _ => None,
            },
            _ => None,
        }).collect();
        assert!(sent.windows(2).all(|w| w[1] >= w[0] + 1_000), "{name} {sent:?}");
        spaced += sent.len();
        let state = value(&out, 1).unwrap();
        assert_eq!((lines(&state), seen(&state)), expected(&direct, None), "{name}");
    }
    assert!(spaced > RECORDED.len(), "the recordings change their screens more than once");
}

/// The app's native pane command becomes a mux client: the pane runs `tmux -CC attach`, its client is listed, the
/// client's child pane draws its program, and once tmux detaches the pane is its shell's again, without the control
/// protocol ever showing in it. Needs tmux.
#[test]
fn control_mode_reaches_the_shared_mux() {
    if isolation::isolated() { return; }
    let mut live = Live::new("control");
    let socket = live.root.join("tmux.sock");
    let tmux = |args: &[&str]| std::process::Command::new("tmux").arg("-S").arg(&socket).args(args).output().unwrap();
    let started = tmux(&["-f", "/dev/null", "new-session", "-d", "-s", "control", "printf 'CONTROL_CHILD_READY\\n'; exec /bin/sh"]);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    struct Server<F: Fn(&[&str]) -> std::process::Output>(F);
    impl<F: Fn(&[&str]) -> std::process::Output> Drop for Server<F> { fn drop(&mut self) { let _ = (self.0)(&["kill-server"]); } }
    let _server = Server(&tmux);
    let notified = |live: &Live| -> Vec<api::Notify> { live.muxed.envelopes.iter().filter_map(|e| match e { Envelope::Notify(n) => api::Notify::read(n.part, n.notify, &n.data), _ => None }).collect() };
    let tree = |live: &Live, object: u32| notified(live).into_iter().rev().find_map(|n| match n { api::Notify::Mux(notify::Mux::Tree(v)) if v.object == object => Some(v.tree), _ => None });
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded()), Outcome::Ok(Vec::new()));
    let start = std::time::Instant::now();
    while !notified(&live).iter().any(|n| matches!(n, api::Notify::Mux(notify::Mux::Backends(_)))) {
        assert!(start.elapsed().as_secs() < 5, "the installed backend catalog was not published");
        live.pass();
    }
    let native = notified(&live).into_iter().rev().find_map(|n| match n { api::Notify::Mux(notify::Mux::Backends(v)) => v.backends.backends.into_iter().find(|b| b.kind == api::MuxKind::NATIVE).map(|b| b.id), _ => None }).expect("the native backend");
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: api::MuxKey::Backend(api::MuxKeyBackend { id: native }) }.encoded()), Outcome::Ok(Vec::new()));
    let id = live.create(Some("/bin/sh"));
    let source = |live: &Live| tree(live, 2).and_then(|t| t.sessions.into_iter().flat_map(|s| s.windows).flat_map(|w| w.panes).find(|p| p.id == id));
    let wait = |live: &mut Live, done: &dyn Fn(&Live) -> bool, what: &str| {
        let start = std::time::Instant::now();
        while !done(live) { assert!(start.elapsed().as_secs() < 30, "{what}: {}", text(&live.out, 3)); live.pass(); }
    };
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 3, pane: id, grid: None, above: None }.encoded());
    wait(&mut live, &|live| value(&live.out, 3).is_some(), "the shell pane's state");
    let command = format!("tmux -S '{}' -CC attach -f wait-exit -t control\r", socket.display());
    live.pty(2, commands::PtySend::ID, api::PtySendParams { object: 3, bytes: command.into_bytes() }.encoded());
    wait(&mut live, &|live| source(live).is_some_and(|p| p.client.is_some()), "the pane's client");
    let client = source(&live).unwrap().client.unwrap().backend;
    assert!(!text(&live.out, 3).contains("%begin"), "the control protocol is not the pane's output");
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 4, key: api::MuxKey::Backend(api::MuxKeyBackend { id: client }) }.encoded()), Outcome::Ok(Vec::new()));
    wait(&mut live, &|live| tree(live, 4).is_some_and(|t| t.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty())), "the client's tree");
    let child = tree(&live, 4).unwrap().sessions[0].windows[0].panes[0].id;
    live.pty(3, commands::PtyOpen::ID, api::PtyOpenParams { object: 5, pane: child, grid: None, above: None }.encoded());
    assert!(live.until(5, "CONTROL_CHILD_READY").contains("CONTROL_CHILD_READY"));
    let detached = tmux(&["detach-client", "-s", "control"]);
    assert!(detached.status.success(), "{}", String::from_utf8_lossy(&detached.stderr));
    wait(&mut live, &|live| source(live).is_some_and(|p| p.client.is_none()), "the client's end");
    let holds = |live: &Live| live.pty.helper.native().borrow().tmux.holds(id);
    assert!(holds(&live), "wait-exit: the control stream has not ended yet, so the pane's input is still tmux's");
    // wait-exit: tmux ends its control stream once the pane's input says so; then the shell has the pane again.
    live.pty(4, commands::PtySend::ID, api::PtySendParams { object: 3, bytes: b"\n".to_vec() }.encoded());
    wait(&mut live, &|live| !holds(live), "the control stream's end");
    live.pty(5, commands::PtySend::ID, api::PtySendParams { object: 3, bytes: b"printf 'SHELL_%s\\n' RETURNED\r".to_vec() }.encoded());
    assert!(live.until(3, "SHELL_RETURNED").contains("SHELL_RETURNED"), "{}", text(&live.out, 3));
    assert!(!text(&live.out, 3).contains("%begin"));
}

/// The stream of `object`'s states on route 0, as a link names it when that state waits untaken (`Out::busy`).
fn state_stream(object: u32) -> crate::surface::Stream {
    let notify = api::Notify::Pty(notify::Pty::State(api::PtyUpdate { object, ..Default::default() }));
    let (part, id) = notify.id();
    crate::surface::stream(&Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() })).unwrap()
}

/// Whether any client's views hold native pane `pane` (Slow connection mode, `Native::hold`).
fn holding(pty: &Pty, pane: u16) -> bool { pty.helper.native().borrow().holding(pane) }

/// Slow connection mode (`local.output`) on a native pane: while its view's newest state waits untaken on its link
/// (`Out::busy`) for a round trip and `HOLD`, its terminal is not read, so its program blocks on its writes, none of its
/// output lost; keys still reach it meanwhile (an interrupt ends it), and once the state is taken the terminal is read
/// again. Off (the default), a waiting state never pauses the program: states only replace one another, as before.
#[test]
fn slow_connection_mode_pauses_a_native_program_while_its_state_waits() {
    if isolation::isolated() { return; }
    let mut live = Live::new("window");
    let id = live.create(Some("yes flood"));
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 1, pane: id, grid: None, above: None }.encoded());
    assert!(live.until(1, "flood").contains("flood"));
    // Whether the terminal took output over `passes` passes.
    let grows = |live: &mut Live, passes: usize| {
        let before = pane(&live.pty, id, |p| p.term.version());
        for _ in 0..passes { live.pass(); }
        pane(&live.pty, id, |p| p.term.version()) != before
    };
    let hold = |live: &mut Live| { for _ in 0..HOLD / 10 + 2 { live.pass(); } };
    live.out.busy = BTreeSet::from([state_stream(1)]);
    hold(&mut live);
    assert!(!holding(&live.pty, id) && grows(&mut live, 30), "off: a waiting state does not pause the program");
    live.out.timing.set_window(true);
    hold(&mut live);
    assert!(holding(&live.pty, id), "held once its state waited a round trip and HOLD");
    live.pass();
    assert!(!grows(&mut live, 30), "held: its terminal is not read");
    live.out.busy.clear();
    live.pass();
    assert!(!holding(&live.pty, id) && grows(&mut live, 30), "its state taken: read again");
    live.out.busy = BTreeSet::from([state_stream(1)]);
    hold(&mut live);
    assert!(holding(&live.pty, id));
    live.out.timing.set_window(false);
    live.pass();
    assert!(!holding(&live.pty, id) && grows(&mut live, 30), "turned off: released at once");
    live.out.timing.set_window(true);
    hold(&mut live);
    assert!(holding(&live.pty, id));
    let pid = pane(&live.pty, id, |p| p.pid()).unwrap();
    live.pty(2, commands::PtySend::ID, api::PtySendParams { object: 1, bytes: vec![3] }.encoded());
    // Ended: reaped, or (Darwin) still exiting while held. Darwin lets a session leader finish its exit only once its
    // terminal's output is read, and a held pane's is not, so there its end is seen once the hold is let go.
    let start = std::time::Instant::now();
    while pane(&live.pty, id, |p| p.ended.is_none()) && !exiting(pid) {
        assert!(start.elapsed().as_secs() < 10, "an interrupt typed while held did not reach the program");
        live.pass();
    }
    live.out.busy.clear();
    while pane(&live.pty, id, |p| p.ended.is_none()) {
        assert!(start.elapsed().as_secs() < 20, "the program's end is seen once it is no longer held");
        live.pass();
    }
}

/// Whether `pid` is ending or has ended but is not reaped yet (ps: Z, or Darwin's E: "trying to exit").
fn exiting(pid: u32) -> bool {
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    output.stdout.iter().any(|state| matches!(state, b'Z' | b'E'))
}

/// Slow connection mode's holds are each client's: a pane is held while any client's view holds it, and released once
/// none does; a client that ends releases what it held.
#[test]
fn a_pane_is_held_while_any_client_holds_it() {
    let mut first = showing(term::Term::new(term::Config::default()));
    let mut second = Pty::new(first.helper.clone(), crate::parts::mux::Client::new(&first.helper));
    let open = api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded();
    first.command(0, commands::PtyOpen::ID, &open).unwrap();
    second.command(0, commands::PtyOpen::ID, &open).unwrap();
    let (mut waiting, mut taken) = (Out::default(), Out::default());
    for out in [&mut waiting, &mut taken] { out.timing.set_window(true); }
    waiting.busy = BTreeSet::from([state_stream(1)]);
    for pty in [&mut first, &mut second] { pty.values(0, &mut waiting); }
    assert!(!holding(&first, 1), "a state on its way does not hold its pane");
    for pty in [&mut first, &mut second] { pty.values(HOLD, &mut waiting); }
    assert!(holding(&first, 1));
    first.values(HOLD + 10, &mut taken);
    assert!(holding(&first, 1), "the other client still holds it");
    second.end(HOLD + 10);
    assert!(!holding(&first, 1), "the client that held it ended");
}

/// Over UDP the receiver's acknowledgement is what takes a state (`Resend`): a view whose newest root waits for one
/// holds its pane, and the have-set that acknowledges it releases it.
#[test]
fn over_udp_an_unacknowledged_state_holds_its_pane() {
    let (mut pty, _) = udp_source();
    let mut out = Out::default();
    out.peer = Peer::Udp;
    out.timing.set_window(true);
    pty.values(0, &mut out);
    assert!(resending(&pty).is_some(), "its root waits for the receiver");
    pty.values(10, &mut out);
    assert!(!holding(&pty, 1), "a state on its way does not hold its pane");
    pty.values(10 + HOLD, &mut out);
    assert!(holding(&pty, 1));
    let mut replica = Replica::default();
    for envelope in std::mem::take(&mut out.envelopes) {
        let Envelope::Notify(n) = envelope else { continue };
        if let Some(api::Notify::Pty(value)) = api::Notify::read(n.part, n.notify, &n.data) && let Ok(piece) = carried(value) { replica.apply(piece); }
    }
    assert!(replica.complete(), "the receiver holds the whole state");
    pty.sync(replica.have(1), HOLD + 20, &mut out);
    assert!(resending(&pty).is_none(), "acknowledged");
    pty.values(HOLD + 30, &mut out);
    assert!(!holding(&pty, 1));
}

/// tmux tells a pane's new size apart from its output, so a program's redraw for that size can come first. It was fed at
/// the old size, and an agent that then drew only its changes stayed rows out of place: Chat no longer knew its prompt.
#[test]
fn a_tmux_pane_resized_while_its_program_redraws_shows_what_tmux_shows() {
    if isolation::isolated() { return; }
    let mut live = Live::new("window-resize");
    let socket = live.root.join("tmux.sock");
    let tmux = |args: &[&str]| std::process::Command::new("tmux").arg("-S").arg(&socket).args(args).output().unwrap();
    // A full-screen program that draws only its bottom rows when its size changes, as an agent draws what it knows changed.
    let program = format!("exec python3 -c '{}'", r#"
import os, signal, sys
def draw(*_):
    rows = os.get_terminal_size().lines
    sys.stdout.write("".join("\033[%d;1H\033[2K%s" % (rows - at, text) for at, text in enumerate(["FOOTER %d" % rows, "RULE", "PROMPT", "RULE"])))
    sys.stdout.flush()
sys.stdout.write("\033[?1049h" + "".join("\033[%d;1Hrow %d" % (row, row) for row in range(1, 20)) + "\033[1;1HWINDOW_CHILD_READY")
draw()
signal.signal(signal.SIGWINCH, draw)
while True: signal.pause()
"#);
    let started = tmux(&["-f", "/dev/null", "new-session", "-d", "-s", "window", &program]);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    struct Server<F: Fn(&[&str]) -> std::process::Output>(F);
    impl<F: Fn(&[&str]) -> std::process::Output> Drop for Server<F> { fn drop(&mut self) { let _ = (self.0)(&["kill-server"]); } }
    let _server = Server(&tmux);
    let notified = |live: &Live| -> Vec<api::Notify> { live.muxed.envelopes.iter().filter_map(|e| match e { Envelope::Notify(n) => api::Notify::read(n.part, n.notify, &n.data), _ => None }).collect() };
    let tree = |live: &Live, object: u32| notified(live).into_iter().rev().find_map(|n| match n { api::Notify::Mux(notify::Mux::Tree(v)) if v.object == object => Some(v.tree), _ => None });
    let wait = |live: &mut Live, done: &dyn Fn(&Live) -> bool, what: &str| {
        let start = std::time::Instant::now();
        while !done(live) { assert!(start.elapsed().as_secs() < 30, "{what}"); live.pass(); }
    };
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded()), Outcome::Ok(Vec::new()));
    wait(&mut live, &|live| notified(live).iter().any(|n| matches!(n, api::Notify::Mux(notify::Mux::Backends(_)))), "the backend catalog");
    let native = notified(&live).into_iter().rev().find_map(|n| match n { api::Notify::Mux(notify::Mux::Backends(v)) => v.backends.backends.into_iter().find(|b| b.kind == api::MuxKind::NATIVE).map(|b| b.id), _ => None }).expect("the native backend");
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: api::MuxKey::Backend(api::MuxKeyBackend { id: native }) }.encoded()), Outcome::Ok(Vec::new()));
    let id = live.create(Some("/bin/sh"));
    let source = |live: &Live| tree(live, 2).and_then(|t| t.sessions.into_iter().flat_map(|s| s.windows).flat_map(|w| w.panes).find(|p| p.id == id));
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 3, pane: id, grid: None, above: None }.encoded());
    wait(&mut live, &|live| value(&live.out, 3).is_some(), "the shell pane's state");
    let command = format!("tmux -S '{}' -CC attach -t window\r", socket.display());
    live.pty(2, commands::PtySend::ID, api::PtySendParams { object: 3, bytes: command.into_bytes() }.encoded());
    wait(&mut live, &|live| source(live).is_some_and(|p| p.client.is_some()), "the pane's client");
    let client = source(&live).unwrap().client.unwrap().backend;
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 4, key: api::MuxKey::Backend(api::MuxKeyBackend { id: client }) }.encoded()), Outcome::Ok(Vec::new()));
    wait(&mut live, &|live| tree(live, 4).is_some_and(|t| t.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty())), "the client's tree");
    let child = tree(&live, 4).unwrap().sessions[0].windows[0].panes[0].id;
    live.pty(3, commands::PtyOpen::ID, api::PtyOpenParams { object: 5, pane: child, grid: None, above: None }.encoded());
    assert!(live.until(5, "WINDOW_CHILD_READY").contains("WINDOW_CHILD_READY"));
    let screen = |live: &Live| lines(&view_of(&live.pty, child)).iter().map(|l| l.cells.iter().map(|c| l.text(*c)).collect::<String>()).collect::<Vec<_>>().join("\n");
    let shown = || String::from_utf8_lossy(&tmux(&["capture-pane", "-p", "-t", "window"]).stdout).lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim_end().to_owned();
    for (at, rows) in [21, 24, 18, 30, 27, 20, 23, 40, 37, 24].into_iter().enumerate() {
        assert!(tmux(&["resize-window", "-t", "window", "-x", "80", "-y", &rows.to_string()]).status.success());
        let ours = |live: &Live| screen(live).lines().map(|l| l.trim_end_matches(['\0', ' '])).collect::<Vec<_>>().join("\n").trim_end().to_owned();
        let footer = format!("FOOTER {rows}");
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 5 && !(ours(&live).ends_with(&footer) && ours(&live) == shown()) { live.pass(); }
        assert_eq!(ours(&live), shown(), "resize {at} to {rows} rows");
        assert!(shown().ends_with(&footer), "the program drew itself for {rows} rows");
    }
}

/// Slow connection mode on a pane of a tmux control client: while its view's state waits, tmux pauses the pane for that
/// client (`refresh-client -A '%N:pause'`), so what it prints meanwhile does not come; once the state is taken the pane
/// continues and is repainted from tmux's capture, so its screen shows what it printed while paused. Needs tmux 3.2.
#[test]
fn slow_connection_mode_pauses_a_tmux_pane_and_repaints_it_when_it_continues() {
    if isolation::isolated() { return; }
    let mut live = Live::new("window-tmux");
    let socket = live.root.join("tmux.sock");
    let tmux = |args: &[&str]| std::process::Command::new("tmux").arg("-S").arg(&socket).args(args).output().unwrap();
    let started = tmux(&["-f", "/dev/null", "new-session", "-d", "-s", "window", "printf 'WINDOW_CHILD_READY\\n'; exec /bin/sh"]);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    struct Server<F: Fn(&[&str]) -> std::process::Output>(F);
    impl<F: Fn(&[&str]) -> std::process::Output> Drop for Server<F> { fn drop(&mut self) { let _ = (self.0)(&["kill-server"]); } }
    let _server = Server(&tmux);
    let notified = |live: &Live| -> Vec<api::Notify> { live.muxed.envelopes.iter().filter_map(|e| match e { Envelope::Notify(n) => api::Notify::read(n.part, n.notify, &n.data), _ => None }).collect() };
    let tree = |live: &Live, object: u32| notified(live).into_iter().rev().find_map(|n| match n { api::Notify::Mux(notify::Mux::Tree(v)) if v.object == object => Some(v.tree), _ => None });
    let wait = |live: &mut Live, done: &dyn Fn(&Live) -> bool, what: &str| {
        let start = std::time::Instant::now();
        while !done(live) { assert!(start.elapsed().as_secs() < 30, "{what}"); live.pass(); }
    };
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded()), Outcome::Ok(Vec::new()));
    wait(&mut live, &|live| notified(live).iter().any(|n| matches!(n, api::Notify::Mux(notify::Mux::Backends(_)))), "the backend catalog");
    let native = notified(&live).into_iter().rev().find_map(|n| match n { api::Notify::Mux(notify::Mux::Backends(v)) => v.backends.backends.into_iter().find(|b| b.kind == api::MuxKind::NATIVE).map(|b| b.id), _ => None }).expect("the native backend");
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: api::MuxKey::Backend(api::MuxKeyBackend { id: native }) }.encoded()), Outcome::Ok(Vec::new()));
    let id = live.create(Some("/bin/sh"));
    let source = |live: &Live| tree(live, 2).and_then(|t| t.sessions.into_iter().flat_map(|s| s.windows).flat_map(|w| w.panes).find(|p| p.id == id));
    live.pty(1, commands::PtyOpen::ID, api::PtyOpenParams { object: 3, pane: id, grid: None, above: None }.encoded());
    wait(&mut live, &|live| value(&live.out, 3).is_some(), "the shell pane's state");
    let command = format!("tmux -S '{}' -CC attach -t window\r", socket.display());
    live.pty(2, commands::PtySend::ID, api::PtySendParams { object: 3, bytes: command.into_bytes() }.encoded());
    wait(&mut live, &|live| source(live).is_some_and(|p| p.client.is_some()), "the pane's client");
    let client = source(&live).unwrap().client.unwrap().backend;
    assert_eq!(live.mux(commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 4, key: api::MuxKey::Backend(api::MuxKeyBackend { id: client }) }.encoded()), Outcome::Ok(Vec::new()));
    wait(&mut live, &|live| tree(live, 4).is_some_and(|t| t.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty())), "the client's tree");
    let child = tree(&live, 4).unwrap().sessions[0].windows[0].panes[0].id;
    live.pty(3, commands::PtyOpen::ID, api::PtyOpenParams { object: 5, pane: child, grid: None, above: None }.encoded());
    assert!(live.until(5, "WINDOW_CHILD_READY").contains("WINDOW_CHILD_READY"));
    let screen = |live: &Live| lines(&view_of(&live.pty, child)).iter().map(|l| l.cells.iter().map(|c| l.text(*c)).collect::<String>()).collect::<Vec<_>>().join("\n");
    live.out.timing.set_window(true);
    live.out.busy = BTreeSet::from([state_stream(5)]);
    for _ in 0..HOLD / 10 + 2 { live.pass(); }
    assert!(holding(&live.pty, child) && !holding(&live.pty, id), "the tmux pane is held, not the terminal its client runs in");
    for _ in 0..50 { live.pass(); }
    let typed = tmux(&["send-keys", "-t", "window", "printf 'MARK-%s\\n' HELD", "Enter"]);
    assert!(typed.status.success(), "{}", String::from_utf8_lossy(&typed.stderr));
    let start = std::time::Instant::now();
    while start.elapsed().as_millis() < 1000 { live.pass(); }
    assert!(!screen(&live).contains("MARK-HELD"), "paused: tmux sent none of it: {}", screen(&live));
    live.out.busy.clear();
    wait(&mut live, &|live| screen(live).contains("MARK-HELD"), "the repaint after the pane continued");
    assert!(!holding(&live.pty, child));
    assert_eq!(screen(&live).matches("MARK-HELD").count(), 1, "{}", screen(&live));
    assert!(text(&live.out, 5).contains("MARK-HELD") || live.until(5, "MARK-HELD").contains("MARK-HELD"), "its state shows it");
}

/// An image a view shows is read by its hash through the connection's files part (files.read's blob source; spec "Pty state machine",
/// "kitty images": the state names it, its bytes go by the files stream): with no files grant, only while that view is
/// this connection's, open and showing images, and never another hash the pane holds (a clipboard's). The app's own
/// helper copies it into the read cache; a parent helper gets it as a file's stream, which ends when the view goes.
#[test]
fn a_views_image_is_read_by_its_hash_only_through_that_view() {
    use crate::parts::files::Files;
    use crate::udp::{Lanes, conn, key::Key, way::Way};
    use std::os::unix::ffi::OsStringExt;
    let mut pty = showing(term::Term::new(term::Config { cols: 20, rows: 5, ..Default::default() }));
    let images = Images::default();
    pty.images = images.clone();
    *pty.helper.policy().borrow_mut() = Some(BTreeSet::from([api::permission_capability_names::SHELL_LIFECYCLE.to_owned()]));
    let root = std::env::temp_dir().join(format!("dispatch-pty-image-reads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut files = Files::new(pty.helper.clone(), &root).unwrap().viewing(pty.client.clone(), images);
    let mut out = Out::default();
    let mut view = |pty: &mut Pty, call, command, params: Vec<u8>| {
        pty.call(call, command, &params, 0, &mut out);
        out.envelopes.iter().find_map(|e| match e { Envelope::Result(r) if r.call == call => Some(r.outcome.clone()), _ => None })
    };
    let settings = |object, images| api::PtySettingsParams { object, images, cell_width: 10, cell_height: 20, ..Default::default() }.encoded();
    assert_eq!(view(&mut pty, 1, commands::PtyOpen::ID, api::PtyOpenParams { object: 41, pane: 1, grid: None, above: None }.encoded()), Some(Outcome::Ok(Vec::new())));
    assert_eq!(view(&mut pty, 2, commands::PtySettings::ID, settings(41, true)), Some(Outcome::Ok(Vec::new())));
    pane(&pty, 1, |p| p.term.feed(b"\x1b_Ga=T,f=32,s=1,v=1,i=7,c=4,r=2,q=2;/wAA/w==\x1b\\\x1b]52;c;Y29weQ==\x07"));
    let image = view_of(&pty, 1).images[0].clone();
    let copied = pane(&pty, 1, |p| p.term.events(0).find_map(|unit| match unit {
        term::Unit::Event { event: term::Event::Copy { contents, .. }, .. } => Some(contents[0].hash.to_vec()), _ => None,
    })).expect("the program's copy");
    let read = |object, view, hash: &[u8]| api::FilesReadParams { object, blob: Some(api::FilesBlobSource { view, hash: hash.to_vec() }), ..Default::default() }.encoded();
    // Answered (the files part's own passes, its worker's jobs, each pass with a datagram link's room), on a peer: the
    // outcome and what it sent, until a pass sends nothing more.
    let answer = |files: &mut Files, call, params: &[u8], peer| {
        let pass = || {
            let mut out = Out::default();
            out.peer = peer;
            out.test_budget(&Lanes::new(Way::udp(Key([7; 16]), ssp::transport::Role::Client, conn::VIEWER, Some(1)).unwrap(), true), RECOVER);
            out
        };
        let mut out = pass();
        files.call(call, commands::FilesRead::ID, params, 0, &mut out);
        let mut sent = Vec::new();
        for _ in 0..1_000 {
            files.step(0, &[], &mut out).unwrap();
            let count = out.envelopes.len();
            sent.append(&mut out.envelopes);
            let outcome = sent.iter().find_map(|e| match e { Envelope::Result(r) if r.call == call => Some(r.outcome.clone()), _ => None });
            if let Some(outcome) = &outcome && count == 0 { return (outcome.clone(), sent) }
            out = pass();
            if outcome.is_none() {
                let descriptors: Vec<_> = files.descriptors().into_iter().map(|(fd, read, write)| (fd.host().unwrap(), read, write)).collect();
                crate::io::wait_on(&descriptors, Some(100));
            }
        }
        panic!("the image read is answered")
    };
    let denied = |outcome: &Outcome| matches!(outcome, Outcome::Error(why) if why.starts_with("permission_denied"));
    // Its own view's image, with no files grant (`owns_terminal`): a parent's stream of exactly its bytes.
    assert!(files.owns_terminal(commands::FilesRead::ID, &read(72, 41, &image.hash)));
    let (outcome, sent) = answer(&mut files, 3, &read(72, 41, &image.hash), Peer::Udp);
    let Outcome::Ok(result) = outcome else { panic!("the view's image: {outcome:?}") };
    let result = commands::FilesRead::read_result(&result).unwrap();
    let mut replica = Replica::default();
    replica.apply(state::Notify::Root(result.root.clone().expect("a stream's root")));
    for envelope in &sent {
        let Envelope::Notify(n) = envelope else { continue };
        if let Some(api::Notify::Files(note)) = api::Notify::read(n.part, n.notify, &n.data) && let Ok(piece @ state::Notify::Chunk(_)) = filestates::carried(note) { replica.apply(piece); }
    }
    let bytes = replica.state().map(|state| state.bytes().to_vec());
    assert_eq!((result.path.clone(), result.size, result.lease.is_some(), result.revision, bytes.clone()), (image.hash.clone(), 4, true, None, Some(vec![255, 0, 0, 255])));
    assert_eq!(messages::sha256::hash(&bytes.unwrap()).to_vec(), image.hash);
    let release = api::FilesReleaseParams { path: result.path, lease: result.lease };
    for (id, params) in [(commands::FilesHave::ID, api::StateHaveParams { object: 72, ..Default::default() }.encoded()),
        (commands::FilesCancel::ID, api::StateCancelParams { object: 72 }.encoded()), (commands::FilesRelease::ID, release.encoded())] {
        assert!(files.owns_terminal(id, &params), "the image read's recovery and release are the view's too");
    }
    // The app's own helper: a leased copy in the read cache, released as a file read's is.
    let (outcome, _) = answer(&mut files, 4, &read(73, 41, &image.hash), Peer::App);
    let Outcome::Ok(result) = outcome else { panic!("the app's copy: {outcome:?}") };
    let copy = std::path::PathBuf::from(std::ffi::OsString::from_vec(commands::FilesRead::read_result(&result).unwrap().path));
    assert_eq!(std::fs::read(&copy).unwrap(), [255, 0, 0, 255]);
    let release = api::FilesReleaseParams { path: copy.clone().into_os_string().into_encoded_bytes(), lease: None };
    assert!(files.owns_terminal(commands::FilesRelease::ID, &release.encoded()));
    let mut released = Out::default();
    files.call(5, commands::FilesRelease::ID, &release.encoded(), 0, &mut released);
    assert!(!copy.exists());
    // Never a clipboard's bytes, another view's image, a made-up or malformed hash, nor with a path.
    for (call, params) in [(6, read(74, 41, &copied)), (7, read(74, 42, &image.hash)), (8, read(74, 41, &[7; 32])), (9, read(74, 41, &image.hash[..31]))] {
        assert!(!files.owns_terminal(commands::FilesRead::ID, &params));
        let (outcome, _) = answer(&mut files, call, &params, Peer::Udp);
        assert!(denied(&outcome), "{call}: {outcome:?}");
    }
    let pathed = api::FilesReadParams { object: 74, path: b"/etc/passwd".to_vec(), blob: Some(api::FilesBlobSource { view: 41, hash: image.hash.clone() }), ..Default::default() };
    assert!(matches!(answer(&mut files, 10, &pathed.encoded(), Peer::Udp).0, Outcome::Error(why) if why.starts_with("invalid_request")));
    // Its view closed: the stream still sending ends (gone), and the image is no longer the connection's to read.
    assert_eq!(view(&mut pty, 11, commands::PtyClose::ID, api::PtyCloseParams { object: 41 }.encoded()), Some(Outcome::Ok(Vec::new())));
    let mut ended = Out::default();
    files.step(0, &[], &mut ended).unwrap();
    let gone = ended.envelopes.iter().any(|e| matches!(e, Envelope::Notify(n) if matches!(api::Notify::read(n.part, n.notify, &n.data), Some(api::Notify::Files(notify::Files::Gone(g))) if g.object == 72)));
    assert!(gone && !files.owns_terminal(commands::FilesHave::ID, &api::StateHaveParams { object: 72, ..Default::default() }.encoded()));
    assert!(denied(&answer(&mut files, 12, &read(75, 41, &image.hash), Peer::Udp).0));
    // Another view of the pane shows it while its app takes images, and not once it says it does not.
    assert_eq!(view(&mut pty, 13, commands::PtyOpen::ID, api::PtyOpenParams { object: 43, pane: 1, grid: None, above: None }.encoded()), Some(Outcome::Ok(Vec::new())));
    assert!(!files.owns_terminal(commands::FilesRead::ID, &read(76, 43, &image.hash)), "a view shows no images before its settings say so");
    assert_eq!(view(&mut pty, 14, commands::PtySettings::ID, settings(43, true)), Some(Outcome::Ok(Vec::new())));
    assert!(matches!(answer(&mut files, 15, &read(76, 43, &image.hash), Peer::Udp).0, Outcome::Ok(_)));
    assert_eq!(view(&mut pty, 16, commands::PtySettings::ID, settings(43, false)), Some(Outcome::Ok(Vec::new())));
    assert!(denied(&answer(&mut files, 17, &read(77, 43, &image.hash), Peer::Udp).0));
    files.end(0);
    drop(files);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn synchronized_output_publishes_only_complete_frames() {
    let mut pty = showing(term::Term::new(term::Config::default()));
    pty.command(1, commands::PtyOpen::ID, &api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded()).unwrap();
    let mut stage = |now, bytes: &[u8]| {
        pane(&pty, 1, |p| { p.term.feed(bytes); });
        let mut out = Out::default();
        pty.values(now, &mut out);
        text(&out, 1)
    };
    assert!(stage(0, b"complete A").starts_with("complete A"));
    assert_eq!(stage(10, b"\x1b[?2026h\x1b[2J\x1b[HB incomplete"), "", "partial frame must not be sent");
    assert!(stage(20, b"\x1b[2J\x1b[Hcomplete B\x1b[?2026l").starts_with("complete B"));
}

#[test]
fn an_abandoned_synchronized_frame_is_released_after_the_last_begin() {
    let mut pty = showing(term::Term::new(term::Config::default()));
    pty.command(1, commands::PtyOpen::ID, &api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded()).unwrap();
    let mut stage = |now, bytes: &[u8]| {
        pane(&pty, 1, |p| { p.term.feed(bytes); });
        let mut out = Out::default();
        pty.begin();
        pty.step(now, &[], &mut out).unwrap();
        text(&out, 1)
    };
    assert!(stage(0, b"complete A").starts_with("complete A"));
    assert_eq!(stage(10, b"\x1b[?2026h\x1b[2J\x1b[Hwaiting"), "");
    assert_eq!(stage(900, b"\x1b[?2026h\x1b[2J\x1b[Habandoned"), "");
    assert_eq!(stage(1_899, b""), "", "each begin renews the hold");
    assert!(stage(1_900, b"").starts_with("abandoned"), "a dead program cannot leave the view frozen");
}

#[test]
fn hosted_rejects_oversized_clipboard_and_receiver_drops_unsolicited_events() {
    let huge = notify::Pty::Event(api::PtyEvent {
        object: None,
        position: 1,
        what: api::PtyHappened::Copy(api::PtyHappenedCopy {
            location: 0,
            contents: vec![api::PtyData { mime: "text/plain".into(), data: vec![b'a'; (8 << 20) + 1] }],
        }),
    });
    assert!(hosted(&huge).is_err());

    let small = api::Notify::Pty(notify::Pty::Event(api::PtyEvent {
        object: None,
        position: 2,
        what: api::PtyHappened::Copy(api::PtyHappenedCopy {
            location: 0,
            contents: vec![api::PtyData { mime: "text/plain".into(), data: b"hi".to_vec() }],
        }),
    }));
    let (part, notify_id) = small.id();
    let env = Envelope::Notify(EnvelopeNotify { route: 7, part, notify: notify_id, data: small.encoded() });
    let mut recv = Receiver::default();
    // Unsolicited event on a route with no open pty views is dropped.
    assert!(recv.heard(7, env.clone(), 0).is_empty());
    // Once a pty view is open on that route, object-less events pass through to the app policy check.
    let open = Envelope::Call(api::EnvelopeCall {
        route: 7,
        call: 1,
        part: PART,
        command: commands::PtyOpen::ID,
        params: api::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded(),
    });
    assert!(recv.relay(open, 0).is_some());
    assert_eq!(recv.heard(7, env, 1).len(), 1);
}

#[test]
fn view_line_rejects_oversized_cols_and_overflowing_runs() {
    let wide = api::PtyLine { cols: GRID + 1, ..Default::default() };
    assert!(crate::view::line(&wide).is_err());
    let overflow = api::PtyLine {
        cols: 80,
        runs: vec![api::PtyRun { length: 40_000, attr: 0 }, api::PtyRun { length: 40_000, attr: 0 }],
        ..Default::default()
    };
    assert!(crate::view::line(&overflow).is_err());
}

#[test]
fn hosted_grids_bound_the_area_and_prediction_ids_are_unique() {
    assert_eq!(grid(10_000, 10_000), (4096, 64));
    let update = |cols, rows, ids| api::PtyUpdate {
        state: Some(api::PtyState { cols, rows, lines: vec![api::PtyLine { cols, ..Default::default() }; usize::from(rows)],
            prediction: Some(api::PtyPrediction { ids, program: Some(1), ..Default::default() }), ..Default::default() }),
        ..Default::default()
    };
    assert!(hosted_update(&update(4096, 64, (0..64).collect())).is_ok());
    assert!(hosted_update(&update(4096, 65, (0..65).collect())).is_err());
    assert!(hosted_update(&update(80, 2, vec![7, 7])).is_err());
}
