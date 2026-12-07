use interop::{capture::{Capture, Event}, screen::Screen};
use crate::mosh::{self, Body, Reader, Recorder, Writer};
use ssp::mosh::Client;
use ssp::transport::Role;

#[test]
fn observed_clients_compose_with_roaming() {
    for source in Capture::corpus() {
        let capture = Recorder::new(Vec::new(), &source.key).unwrap();
        let c = capture.clone();
        let config = ssp::roam::Config { silence: ssp::mosh::HOP, retry: (1000, 60_000), probes: 4 };
        let mut actual = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| c.observe(e))
            .unwrap().roaming(None, 0u8, config, 0);
        let mut plain = Client::new(&source.key, Screen::client(80, 24), (80, 24), 0, 1)
            .unwrap().roaming(None, 0u8, config, 0);
        let payloads = source.payloads();
        let mut last = 0;
        for (time, event) in &source.events {
            let Event::Recv { side: Role::Client, id, tos, .. } = event else { continue };
            last = time / 1000;
            let data = payloads[*id];
            capture.packet(last, true, data).unwrap();
            let got = actual.receive(last, 0, tos & 3 == 3, data);
            assert_eq!(got, plain.receive(last, 0, tos & 3 == 3, data));
            capture.received(last, got).unwrap();
            capture.screen(last, actual.screen(), actual.echo()).unwrap();
            let (mut left, mut right) = (Vec::new(), Vec::new());
            assert_eq!(actual.send(last, &mut left), plain.send(last, &mut right));
            assert_eq!(left, right);
            for data in &left { capture.packet(last, false, data).unwrap(); }
            assert_eq!((actual.screen().grid(), actual.echo(), actual.latest(), actual.waiting(), actual.counts(),
                        actual.route.peer(), actual.route.destinations().collect::<Vec<_>>()),
                       (plain.screen().grid(), plain.echo(), plain.latest(), plain.waiting(), plain.counts(),
                        plain.route.peer(), plain.route.destinations().collect::<Vec<_>>()));
        }
        actual.stop(last + 1);
        actual.send(last + 1, &mut Vec::new()).unwrap();
        let bytes = capture.finish(last + 1).unwrap();
        mosh::replay(&bytes[..], 64 << 20, Screen::client).unwrap();
    }
}


/// The complete actual corpus supplies caller inputs and network traffic. Capturing must not change ordinary
/// client output, and every recorded engine operation and full-screen check must replay without transport.
#[test]
fn recorded_clients_replay() {
    for source in Capture::corpus() {
        let size = source.events.iter().find_map(|(_, e)| match e { Event::Size(c, r) => Some((*c, *r)), _ => None }).unwrap();
        let capture = Recorder::new(Vec::new(), &source.key).unwrap();
        let c = capture.clone();
        let mut actual = Client::observed(&source.key, Screen::client(80, 24), size, 0, 1, move |e| c.observe(e)).unwrap();
        let mut plain = Client::new(&source.key, Screen::client(80, 24), size, 0, 1).unwrap();
        let payload = source.payloads();
        let mut last = 0;
        for (time, event) in &source.events {
            let now = time / 1000;
            last = now;
            match event {
                Event::Keys(bytes) => {
                    capture.keys(now, bytes).unwrap();
                    actual.keys(now, bytes);
                    plain.keys(now, bytes);
                }
                Event::Size(cols, rows) => {
                    capture.resize(now, *cols, *rows).unwrap();
                    actual.resize(now, *cols, *rows);
                    plain.resize(now, *cols, *rows);
                }
                Event::Recv { side: Role::Client, id, tos, .. } => {
                    let data = payload[*id];
                    for bytes in [&data[..data.len() / 2], data] {
                        capture.packet(now, true, bytes).unwrap();
                        let got = actual.receive(now, tos & 3 == 3, bytes);
                        assert_eq!(got, plain.receive(now, tos & 3 == 3, bytes));
                        capture.received(now, got).unwrap();
                        capture.screen(now, actual.screen(), actual.echo()).unwrap();
                    }
                }
                _ => {}
            }
            let (mut left, mut right) = (Vec::new(), Vec::new());
            assert_eq!(actual.send(now, &mut left), plain.send(now, &mut right));
            assert_eq!(left, right, "{}", source.name);
            for data in &left { capture.packet(now, false, data).unwrap(); }
            assert_eq!((actual.screen().grid(), actual.echo(), actual.latest(), actual.waiting()),
                       (plain.screen().grid(), plain.echo(), plain.latest(), plain.waiting()));
            capture.check().unwrap();
        }
        actual.stop(last + 1);
        actual.send(last + 1, &mut Vec::new()).unwrap();
        let bytes = capture.finish(last + 1).unwrap();
        let report = mosh::replay(&bytes[..], 64 << 20, Screen::client).unwrap();
        assert!(report.polls > 0 && report.receives > 0 && report.screens > 0 && report.bad > 0);
        let mut text = Vec::new();
        mosh::inspect(&bytes[..], 64 << 20, &mut text).unwrap();
        assert!(!text.windows(source.key.to_string().len()).any(|p| p == source.key.to_string().as_bytes()));
    }
}

#[test]
fn altered_or_unfinished_recording_is_rejected() {
    let source = Capture::corpus().remove(0);
    let capture = Recorder::new(Vec::new(), &source.key).unwrap();
    let c = capture.clone();
    let mut client = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| c.observe(e)).unwrap();
    client.send(0, &mut Vec::new()).unwrap();
    client.send(0, &mut Vec::new()).unwrap();
    let bytes = capture.finish(0).unwrap();
    mosh::replay(&bytes[..], 1 << 20, Screen::client).unwrap();
    let mut reader = Reader::new(&bytes[..], 1 << 20).unwrap();
    let mut writer = Writer::new(Vec::new()).unwrap();
    let mut changed = false;
    for _ in 0.. {
        let Some(mut entry) = reader.next().unwrap() else { break };
        if let Body::Event(mosh::types::CaptureMoshEvent::Poll(poll)) = &mut entry.body {
            if let Some(message) = &mut poll.message {
                message.target += 1;
                changed = true;
            }
        }
        writer.push(&entry).unwrap();
    }
    assert!(changed);
    let bytes = writer.finish().unwrap();
    assert!(mosh::replay(&bytes[..], 1 << 20, Screen::client).is_err());
    assert!(mosh::replay(&bytes[..bytes.len() / 2], 1 << 20, Screen::client).is_err());
}

#[test]
fn a_recording_error_cannot_be_certified_by_finish() {
    let source = Capture::corpus().remove(0);
    let capture = Recorder::new(Vec::new(), &source.key).unwrap();
    let c = capture.clone();
    let _client = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| c.observe(e)).unwrap();
    let (time, bytes) = source.events.iter().find_map(|(time, event)| match event {
        Event::Keys(bytes) if *time >= 1000 => Some((time / 1000, bytes)),
        _ => None,
    }).unwrap();
    capture.keys(time, bytes).unwrap();
    assert!(capture.keys(time - 1, bytes).is_err());
    assert!(capture.check().is_err());
    assert!(capture.finish(time).is_err());
}

#[test]
fn reflected_packets_do_not_displace_server_fragments() {
    use ssp::{aes::Aes128, datagram, fragment::Fragment, ocb::Ocb};
    let mut exercised = false;
    for source in Capture::corpus() {
        let cipher = Ocb::new(Aes128::new(&source.key.0).unwrap(), 16);
        let fragment = |data: &[u8]| {
            let mut plain = Vec::new();
            let d = datagram::decode(&cipher, 2, data, &mut plain).unwrap();
            let f = Fragment::decode(d.payload).unwrap();
            (f.id, f.index)
        };
        let reflected: std::collections::HashMap<_, _> = source.events.iter().filter_map(|(_, e)| match e {
            Event::Send { side: Role::Client, data, .. } => Some((fragment(data).0, &data[..])),
            _ => None,
        }).collect();
        let base = Recorder::new(Vec::new(), &source.key).unwrap();
        let noise = Recorder::new(Vec::new(), &source.key).unwrap();
        let (a, b) = (base.clone(), noise.clone());
        let _a = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| a.observe(e)).unwrap();
        let _b = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| b.observe(e)).unwrap();
        let payloads = source.payloads();
        let mut last = 0;
        for (time, event) in &source.events {
            let Event::Recv { side: Role::Client, id, .. } = event else { continue };
            last = time / 1000;
            let data = payloads[*id];
            let (id, index) = fragment(data);
            base.packet(last, true, data).unwrap();
            if let Some(data) = reflected.get(&id) {
                noise.packet(last, true, data).unwrap();
                exercised |= index > 0;
            }
            noise.packet(last, true, data).unwrap();
        }
        let mut lists = Vec::new();
        for bytes in [base.finish(last).unwrap(), noise.finish(last).unwrap()] {
            let mut reader = Reader::new(&bytes[..], 64 << 20).unwrap();
            let mut instructions = Vec::new();
            for _ in 0.. {
                let Some(entry) = reader.next().unwrap() else { break };
                if let Body::Instruction(instruction) = entry.body {
                    if instruction.incoming && instruction.sender == 1 { instructions.push(instruction); }
                }
            }
            lists.push(instructions);
        }
        assert_eq!(lists[0], lists[1], "{}", source.name);
    }
    assert!(exercised);
}

#[test]
fn replay_distinguishes_an_absent_tail_from_explicit_none() {
    use trace;
    use mosh::types::CaptureMoshEvent;
    use messages::wire;
    let source = Capture::corpus().remove(0);
    let capture = Recorder::new(Vec::new(), &source.key).unwrap();
    let c = capture.clone();
    let mut client = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| c.observe(e)).unwrap();
    client.send(0, &mut Vec::new()).unwrap();
    let bytes = capture.finish(0).unwrap();
    for present in [false, true] {
        let (mut reader, header) = trace::Reader::new(&bytes[..], 1 << 20).unwrap();
        let mut writer = trace::Writer::new(Vec::new(), &header).unwrap();
        let mut changed = false;
        for _ in 0.. {
            let Some(mut row) = reader.next().unwrap() else { break };
            if row.op == "engine.step" {
                if let Some(CaptureMoshEvent::Poll(mut poll)) = CaptureMoshEvent::decode(&row.args) {
                    if poll.message.is_some() {
                        let tag = wire::Cursor::new(&row.args).varint().unwrap();
                        row.args.clear();
                        if present {
                            poll.message = None;
                            CaptureMoshEvent::Poll(poll).write(&mut row.args);
                        } else {
                            wire::varint(&mut row.args, tag);
                            wire::sized(&mut row.args, |out| {
                                wire::float(out, poll.srtt);
                                wire::varint(out, poll.rto);
                            });
                        }
                        changed = true;
                    }
                }
            }
            writer.push(&row).unwrap();
        }
        assert!(changed);
        let bytes = writer.finish().unwrap();
        assert_eq!(mosh::replay(&bytes[..], 1 << 20, Screen::client).is_ok(), !present);
    }
}

#[test]
fn impossible_observer_order_panics() {
    use ssp::sync::observe::Action;
    let source = Capture::corpus().remove(0);
    let mut outcomes = Vec::new();
    for skip in [true, false] {
        let capture = Recorder::new(Vec::new(), &source.key).unwrap();
        let c = capture.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _first = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| {
                if !skip || !matches!(e.action, Action::Open { .. }) { c.observe(e); }
            }).unwrap();
            let c = capture.clone();
            let _second = Client::observed(&source.key, Screen::client(80, 24), (80, 24), 0, 1, move |e| c.observe(e)).unwrap();
        }));
        let panic = result.expect_err("impossible observer order must panic");
        outcomes.push(panic.downcast_ref::<&str>().map(|s| (*s).to_owned())
            .or_else(|| panic.downcast_ref::<String>().cloned()).unwrap());
    }
    assert_eq!(outcomes, ["mosh recorder Local before Open", "mosh recorder received a second Open"]);
}
