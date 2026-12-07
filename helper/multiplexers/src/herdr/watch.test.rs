use super::watch::{Event, Failure, Host, Output, Port, Progress, Request, Spec};
use crate::{
    Adapter, Channel, Event as Terminal,
    control::{Effect, State, Step},
    herdr::Herdr,
    json, simd,
    testing::{backend, fixture},
};

fn scene(name: &str, protocol: u32, shown: bool) -> (Spec, State<(), Host>) {
    let records = fixture(name);
    let line = records
        .iter()
        .find_map(|(received, channel, bytes)| {
            if !received || channel != "control" {
                return None;
            }
            let data = json::parse(bytes).unwrap();
            data.root()
                .get("result")?
                .get("snapshot")?
                .get("panes")?
                .array()
                .next()?;
            Some(bytes)
        })
        .unwrap();
    let data = json::parse(line).unwrap();
    let pane = data
        .root()
        .get("result")
        .unwrap()
        .get("snapshot")
        .unwrap()
        .get("panes")
        .unwrap()
        .array()
        .next()
        .unwrap();
    let terminal = pane.get("terminal_id").unwrap().str().unwrap().to_owned();
    let target = pane.get("pane_id").unwrap().str().unwrap().to_owned();
    let frame = records
        .iter()
        .find(|(received, channel, _)| *received && channel == "render")
        .unwrap();
    let render = json::parse(&frame.2).unwrap();
    let mut state = State::new();
    let mut adapter = Herdr::new(false, backend(state.model(), "herdr"));
    adapter
        .receive(state.model(), Channel::Control, line, &mut Vec::new())
        .unwrap();
    let pane = adapter.id(&terminal).unwrap();
    if shown {
        state.model().show(&[pane]);
    }
    state.commit();
    (
        Spec {
            source: 11,
            pane,
            terminal,
            target,
            protocol,
            cols: render.root().get("width").unwrap().u64().unwrap() as u16,
            rows: render.root().get("height").unwrap().u64().unwrap() as u16,
            shown,
            interval: 100,
        },
        state,
    )
}

fn step(
    version: crate::Version,
    effects: Vec<(u64, Request)>,
    events: Vec<Terminal>,
) -> Step<(), Host> {
    Step {
        version,
        events,
        effects: effects
            .into_iter()
            .map(|(token, request)| Effect {
                token,
                value: Host {
                    source: 11,
                    watch: 7,
                    request,
                },
            })
            .collect(),
        completed: vec![],
    }
}

#[test]
fn public_clock_exhaustion_cannot_reuse_a_saturated_deadline() {
    for (now, interval) in [(u64::MAX, 1000), (1, u64::MAX)] {
        let (mut spec, mut state) = scene("herdr-native22-release", 22, false);
        spec.interval = interval;
        let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Port::new(7, spec, now, &mut state)
        }))
        .expect_err("an exhausted observation clock must fail");
        let message = failure
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| failure.downcast_ref::<String>().map(String::as_str));
        assert_eq!(message, Some("observation clock exhausted"));
    }
}

fn public(name: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut result = (Vec::new(), Vec::new(), Vec::new());
    for (received, channel, bytes) in fixture(name) {
        if channel != "control" {
            continue;
        }
        let data = json::parse(&bytes).unwrap();
        if !received && data.root().get("method").and_then(|v| v.str()) == Some("pane.read") {
            result.0 = bytes.clone();
        }
        if received
            && data
                .root()
                .get("result")
                .and_then(|r| r.get("type"))
                .and_then(|v| v.str())
                == Some("pane_read")
        {
            result.2 = data
                .root()
                .get("result")
                .unwrap()
                .get("read")
                .unwrap()
                .get("text")
                .unwrap()
                .str()
                .unwrap()
                .as_bytes()
                .to_vec();
            result.1 = bytes.clone();
        }
    }
    assert!(!result.0.is_empty() && !result.1.is_empty());
    result
}

#[test]
fn released_streams_drive_the_committed_model_from_real_frames() {
    for (name, protocol) in [
        ("herdr-native19", 19),
        ("herdr-native19-wide", 19),
        ("herdr-native22", 22),
        ("herdr-native22-release", 22),
    ] {
        let (spec, mut state) = scene(name, protocol, true);
        let pane = spec.pane;
        let snapshot = state.model().snapshot();
        let version = snapshot.version;
        let mut port = Port::new(7, spec, 0, &mut state);
        assert_eq!(
            state.commit(),
            step(version, vec![(1, Request::Connect(11))], vec![])
        );
        port.advance(
            0,
            Event::Result {
                token: 1,
                output: Output::Connected(Ok(401)),
            },
            &mut state,
        );
        let records = fixture(name);
        let outgoing: Vec<_> = records
            .iter()
            .filter(|r| !r.0 && r.1 == "native")
            .map(|r| r.2.clone())
            .collect();
        assert_eq!(port.data(2), outgoing[0]);
        assert_eq!(
            state.commit(),
            step(
                version,
                vec![(
                    2,
                    Request::Write {
                        resource: 401,
                        length: outgoing[0].len()
                    }
                )],
                vec![]
            )
        );
        port.advance(
            0,
            Event::Result {
                token: 2,
                output: Output::Written(Progress::Written(outgoing[0].len())),
            },
            &mut state,
        );
        assert_eq!(state.commit(), step(version, vec![], vec![]));
        let incoming: Vec<_> = records
            .iter()
            .filter(|r| r.0 && r.1 == "native")
            .map(|r| r.2.clone())
            .collect();
        port.advance(
            0,
            Event::Bytes {
                resource: 401,
                bytes: incoming[0].clone(),
            },
            &mut state,
        );
        assert_eq!(port.data(3), outgoing[1]);
        assert_eq!(
            state.commit(),
            step(
                version,
                vec![(
                    3,
                    Request::Write {
                        resource: 401,
                        length: outgoing[1].len()
                    }
                )],
                vec![]
            )
        );
        port.advance(
            0,
            Event::Result {
                token: 3,
                output: Output::Written(Progress::Written(outgoing[1].len())),
            },
            &mut state,
        );
        state.commit();
        let renders: Vec<_> = records.iter().filter(|r| r.0 && r.1 == "render").collect();
        assert_eq!(incoming.len() - 1, renders.len());
        for (index, (native, render)) in incoming[1..].iter().zip(renders).enumerate() {
            let data = json::parse(&render.2).unwrap();
            let mut expected = if index == 0 {
                b"\x1b[?1049h\x1b[?7l".to_vec()
            } else {
                vec![]
            };
            simd::base64(
                data.root().get("bytes").unwrap().bytes().unwrap(),
                &mut expected,
            )
            .unwrap();
            for bytes in native.chunks(3) {
                port.advance(
                    0,
                    Event::Bytes {
                        resource: 401,
                        bytes: bytes.to_vec(),
                    },
                    &mut state,
                );
            }
            assert_eq!(
                state.commit(),
                step(version, vec![], vec![Terminal::Output(pane, expected)]),
                "{name}/{index}"
            );
            assert_eq!(state.model().snapshot(), snapshot);
        }
        port.advance(0, Event::End, &mut state);
        assert_eq!(
            state.commit(),
            step(version, vec![(4, Request::Close(401))], vec![])
        );
        assert!(!port.settled());
        port.advance(
            0,
            Event::Result {
                token: 4,
                output: Output::Closed,
            },
            &mut state,
        );
        assert!(port.settled());
        assert_eq!(state.commit(), step(version, vec![], vec![]));
    }
}

#[test]
fn public_fallback_uses_real_requests_replaces_changed_text_and_preserves_source_dimensions() {
    let (request, reply, text) = public("herdr-native22-release");
    for (protocol, shown) in [(20, true), (23, true), (19, false), (22, false)] {
        let (spec, mut state) = scene("herdr-native22-release", protocol, shown);
        let pane = spec.pane;
        let mut expected = state.model().clone();
        let mut version = expected.version();
        let mut port = Port::new(7, spec, 0, &mut state);
        let unsupported = ![19, 22].contains(&protocol);
        let mut effects = Vec::new();
        if unsupported {
            effects.push((
                1,
                Request::Fallback {
                    pane,
                    reason: Failure::Unsupported(protocol),
                },
            ));
        }
        let token = effects.len() as u64 + 1;
        effects.push((
            token,
            Request::Read {
                source: 11,
                bytes: request.clone(),
            },
        ));
        assert_eq!(state.commit(), step(version, effects, vec![]));
        port.advance(0, Event::Tick, &mut state);
        assert_eq!(state.commit(), step(version, vec![], vec![]));
        port.advance(
            0,
            Event::Result {
                token,
                output: Output::Read(Ok(reply.clone())),
            },
            &mut state,
        );
        let mut bytes = b"\x1b[?1049h\x1b[?7l\x1b[H\x1b[2J".to_vec();
        bytes.extend_from_slice(&text);
        expected.output(pane).extend_from_slice(&bytes);
        expected.commit();
        version = expected.version();
        assert_eq!(
            state.commit(),
            step(
                version,
                vec![(token + 1, Request::Wake(1000))],
                vec![Terminal::Output(pane, bytes)]
            )
        );
        assert_eq!(state.model().snapshot(), expected.snapshot());
        port.advance(999, Event::Tick, &mut state);
        assert_eq!(state.commit(), step(version, vec![], vec![]));
        port.advance(1000, Event::Tick, &mut state);
        assert_eq!(
            state.commit(),
            step(
                version,
                vec![(
                    token + 2,
                    Request::Read {
                        source: 11,
                        bytes: request.clone()
                    }
                )],
                vec![]
            )
        );
        port.advance(
            1000,
            Event::Result {
                token: token + 2,
                output: Output::Read(Ok(reply.clone())),
            },
            &mut state,
        );
        assert_eq!(
            state.commit(),
            step(version, vec![(token + 3, Request::Wake(2000))], vec![])
        );
        port.advance(1000, Event::End, &mut state);
        assert!(port.settled());
        assert_eq!(state.model().snapshot(), expected.snapshot());
    }
}

#[test]
fn retirement_settles_connect_write_and_read_without_reaching_another_lifetime() {
    for phase in 0..3 {
        let (spec, mut state) = scene("herdr-native19", if phase == 2 { 20 } else { 19 }, true);
        let version = state.model().version();
        let mut port = Port::new(7, spec, 0, &mut state);
        state.commit();
        if phase == 1 {
            port.advance(
                0,
                Event::Result {
                    token: 1,
                    output: Output::Connected(Ok(401)),
                },
                &mut state,
            );
            state.commit();
        }
        port.advance(0, Event::End, &mut state);
        assert_eq!(state.commit(), step(version, vec![], vec![]));
        assert!(!port.settled());
        match phase {
            0 => port.advance(
                0,
                Event::Result {
                    token: 1,
                    output: Output::Connected(Ok(401)),
                },
                &mut state,
            ),
            1 => {
                port.advance(
                    0,
                    Event::Bytes {
                        resource: 401,
                        bytes: vec![0],
                    },
                    &mut state,
                );
                port.advance(
                    0,
                    Event::Result {
                        token: 2,
                        output: Output::Written(Progress::Written(1)),
                    },
                    &mut state,
                );
            }
            _ => port.advance(
                0,
                Event::Result {
                    token: 2,
                    output: Output::Read(Ok(public("herdr-native19").1)),
                },
                &mut state,
            ),
        }
        if phase != 2 {
            let token = if phase == 0 { 2 } else { 3 };
            assert_eq!(
                state.commit(),
                step(version, vec![(token, Request::Close(401))], vec![])
            );
            port.advance(
                0,
                Event::Result {
                    token,
                    output: Output::Closed,
                },
                &mut state,
            );
        }
        assert!(port.settled());
        assert_eq!(state.commit(), step(version, vec![], vec![]));
    }
}

#[test]
fn blocked_and_short_writes_keep_the_exact_pending_handshake() {
    let (spec, mut state) = scene("herdr-native19", 19, true);
    let version = state.model().version();
    let mut port = Port::new(7, spec, 0, &mut state);
    state.commit();
    port.advance(
        0,
        Event::Result {
            token: 1,
            output: Output::Connected(Ok(401)),
        },
        &mut state,
    );
    state.commit();
    let original = port.data(2).to_vec();
    port.advance(
        0,
        Event::Result {
            token: 2,
            output: Output::Written(Progress::Blocked),
        },
        &mut state,
    );
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    port.advance(0, Event::Writable(401), &mut state);
    assert_eq!(port.data(3), original);
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![(
                3,
                Request::Write {
                    resource: 401,
                    length: original.len()
                }
            )],
            vec![]
        )
    );
    port.advance(
        0,
        Event::Result {
            token: 3,
            output: Output::Written(Progress::Written(1)),
        },
        &mut state,
    );
    assert_eq!(port.data(4), &original[1..]);
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![(
                4,
                Request::Write {
                    resource: 401,
                    length: original.len() - 1
                }
            )],
            vec![]
        )
    );
    port.advance(0, Event::End, &mut state);
    state.commit();
    port.advance(
        0,
        Event::Result {
            token: 4,
            output: Output::Written(Progress::Failed("closed".into())),
        },
        &mut state,
    );
    assert_eq!(
        state.commit(),
        step(version, vec![(5, Request::Close(401))], vec![])
    );
}

#[test]
#[should_panic(expected = "wrong observation result kind")]
fn result_kinds_are_fenced_even_after_retirement() {
    let (spec, mut state) = scene("herdr-native19", 19, true);
    let mut port = Port::new(7, spec, 0, &mut state);
    state.commit();
    port.advance(0, Event::End, &mut state);
    port.advance(
        0,
        Event::Result {
            token: 1,
            output: Output::Closed,
        },
        &mut state,
    );
}

#[path = "watch/set.test.rs"]
mod ownership;
