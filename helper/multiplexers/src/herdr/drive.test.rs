use super::{
    Herdr,
    drive::{Driver, Event, Host, Request},
    watch,
};

#[path = "drive/rename.test.rs"]
mod rename_tests;
use crate::{
    Adapter, Channel, Out,
    control::{Effect, State, Step},
    json,
    testing::{backend, fixture},
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Root {
    Source(Host),
    Watch(watch::Host),
}
impl From<Host> for Root {
    fn from(host: Host) -> Self {
        Self::Source(host)
    }
}
impl From<watch::Host> for Root {
    fn from(host: watch::Host) -> Self {
        Self::Watch(host)
    }
}

fn records(name: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut result = (vec![], vec![], vec![]);
    for (received, channel, line) in fixture(name) {
        if channel != "control" {
            continue;
        }
        let data = json::parse(&line).unwrap();
        if received
            && result.0.is_empty()
            && data
                .root()
                .get("result")
                .and_then(|r| r.get("snapshot"))
                .and_then(|s| s.get("panes"))
                .is_some_and(|p| p.array().next().is_some())
        {
            result.0 = line.clone();
        }
        if !received && data.root().get("method").and_then(|m| m.str()) == Some("pane.read") {
            result.1 = line.clone();
        }
        if received
            && data
                .root()
                .get("result")
                .and_then(|r| r.get("type"))
                .and_then(|t| t.str())
                == Some("pane_read")
        {
            result.2 = line.clone();
        }
    }
    assert!(!result.0.is_empty() && !result.1.is_empty() && !result.2.is_empty());
    result
}

#[test]
fn native_api_errors_retire_their_job_and_retry_after_the_floor() {
    let reply = fixture("herdr-api-error")
        .into_iter()
        .find(|record| record.0)
        .unwrap()
        .2;
    let mut state = State::<(), Root>::new();
    let back = backend(state.model(), "herdr");
    state.commit();
    let expected = state.model().snapshot();
    let version = expected.version;
    let source = |request| {
        Root::Source(Host {
            source: 11,
            request,
        })
    };
    let mut driver = Driver::new(11, back, 0, &mut state);
    state.commit();
    driver
        .advance(
            0,
            Event::Line {
                token: 2,
                bytes: reply.clone(),
            },
            &mut state,
        )
        .unwrap();
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![
                (3, source(Request::Cancel(2))),
                (
                    4,
                    source(Request::Unavailable(format!(
                        "Herdr API: {}",
                        String::from_utf8(reply).unwrap()
                    )))
                ),
                (5, source(Request::Wake(1000))),
            ],
            vec![]
        )
    );
    assert_eq!(state.model().snapshot(), expected);
    driver
        .advance(
            1,
            Event::Finished {
                token: 2,
                error: None,
            },
            &mut state,
        )
        .unwrap();
    driver.advance(999, Event::Tick, &mut state).unwrap();
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    let mut oracle = Herdr::new(true, back);
    oracle.start(state.model(), &mut Vec::new());
    oracle.asking = false;
    let mut outgoing = Vec::new();
    oracle.snapshot(&mut outgoing);
    driver.advance(1000, Event::Tick, &mut state).unwrap();
    assert_eq!(
        state.commit(),
        step(version, vec![(6, api(outgoing.remove(0)))], vec![])
    );
    driver.advance(1001, Event::End, &mut state).unwrap();
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![
                (7, source(Request::Cancel(1))),
                (8, source(Request::Cancel(6)))
            ],
            vec![]
        )
    );
    for token in [1, 6] {
        driver
            .advance(1001, Event::Finished { token, error: None }, &mut state)
            .unwrap();
    }
    assert!(driver.settled());
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    assert_eq!(state.model().snapshot(), expected);
}

#[test]
fn a_failed_subscription_cannot_start_a_second_snapshot_while_one_is_pending() {
    let reply = fixture("herdr-api-error")
        .into_iter()
        .find(|r| r.0)
        .unwrap()
        .2;
    let mut state = State::<(), Root>::new();
    let back = backend(state.model(), "herdr");
    state.commit();
    let version = state.model().version();
    let mut driver = Driver::new(11, back, 0, &mut state);
    state.commit();
    driver
        .advance(
            0,
            Event::Line {
                token: 1,
                bytes: reply.clone(),
            },
            &mut state,
        )
        .unwrap();
    let source = |request| {
        Root::Source(Host {
            source: 11,
            request,
        })
    };
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![
                (3, source(Request::Cancel(1))),
                (
                    4,
                    source(Request::Unavailable(format!(
                        "Herdr API: {}",
                        String::from_utf8(reply).unwrap()
                    )))
                ),
                (5, source(Request::Wake(1000))),
            ],
            vec![]
        )
    );
    driver
        .advance(
            1,
            Event::Finished {
                token: 1,
                error: None,
            },
            &mut state,
        )
        .unwrap();
    driver.advance(1000, Event::Tick, &mut state).unwrap();
    let mut oracle = Herdr::new(true, back);
    oracle.start(state.model(), &mut Vec::new());
    let mut outgoing = Vec::new();
    oracle.subscribe(vec![], &mut outgoing);
    assert_eq!(
        state.commit(),
        step(version, vec![(6, api(outgoing.remove(0)))], vec![])
    );
    driver.advance(1000, Event::End, &mut state).unwrap();
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![
                (7, source(Request::Cancel(2))),
                (8, source(Request::Cancel(6)))
            ],
            vec![]
        )
    );
    for token in [2, 6] {
        driver
            .advance(1000, Event::Finished { token, error: None }, &mut state)
            .unwrap();
    }
    assert!(driver.settled());
    assert_eq!(state.commit(), step(version, vec![], vec![]));
}

#[test]
fn an_incomplete_snapshot_cannot_remove_or_replace_committed_source_state() {
    let (snapshot, _, _) = records("herdr-native22-release");
    for field in ["panes", "tabs", "workspaces", "layouts"] {
        let text = String::from_utf8(snapshot.clone()).unwrap();
        let text = text.replacen(&format!("\"{field}\":"), "\"unrecognized\":", 1);
        let malformed = json::parse(text.as_bytes()).unwrap();
        assert!(
            malformed
                .root()
                .get("result")
                .unwrap()
                .get("snapshot")
                .unwrap()
                .get(field)
                .is_none()
        );
        let mut state = State::<(), Root>::new();
        let back = backend(state.model(), "herdr");
        state.commit();
        let expected = state.model().snapshot();
        let mut driver = Driver::new(11, back, 0, &mut state);
        state.commit();
        assert_eq!(
            driver.advance(
                0,
                Event::Line {
                    token: 2,
                    bytes: text.into_bytes()
                },
                &mut state
            ),
            Err(crate::Error::Malformed)
        );
        let source = |request| {
            Root::Source(Host {
                source: 11,
                request,
            })
        };
        assert_eq!(
            state.commit(),
            step(
                expected.version,
                vec![
                    (3, source(Request::Cancel(2))),
                    (
                        4,
                        source(Request::Unavailable("Herdr API: Malformed".into()))
                    ),
                    (5, source(Request::Wake(1000))),
                ],
                vec![]
            )
        );
        assert_eq!(state.model().snapshot(), expected);
    }
}

fn api(out: Out) -> Root {
    let Out::Write(Channel::Control, bytes) = out else {
        panic!("oracle emitted non-API output")
    };
    Root::Source(Host {
        source: 11,
        request: Request::Api(bytes),
    })
}

fn step(
    version: crate::Version,
    effects: Vec<(u64, Root)>,
    events: Vec<crate::Event>,
) -> Step<(), Root> {
    Step {
        version,
        effects: effects
            .into_iter()
            .map(|(token, value)| Effect { token, value })
            .collect(),
        events,
        completed: vec![],
    }
}

#[test]
fn source_drives_every_recorded_pane_and_retires_all_owned_jobs_before_settling() {
    for name in ["herdr-native19", "herdr-native22-release"] {
        let (snapshot, _request, _reply) = records(name);
        let mut state = State::<(), Root>::new();
        let back = backend(state.model(), "herdr");
        state.commit();
        let mut expected = state.model().clone();
        let mut oracle = Herdr::new(true, back);
        let mut outgoing = Vec::new();
        oracle.start(&mut expected, &mut outgoing);
        let mut driver = Driver::new(11, back, 0, &mut state);
        let version = state.model().version();
        assert_eq!(
            state.commit(),
            step(
                version,
                outgoing
                    .drain(..)
                    .enumerate()
                    .map(|(i, out)| (i as u64 + 1, api(out)))
                    .collect(),
                vec![]
            )
        );
        oracle
            .receive(&mut expected, Channel::Control, &snapshot, &mut outgoing)
            .unwrap();
        expected.commit();
        let events = expected.events();
        let version = expected.version();
        assert_eq!(outgoing.len(), 1);
        driver
            .advance(
                0,
                Event::Line {
                    token: 2,
                    bytes: snapshot.clone(),
                },
                &mut state,
            )
            .unwrap();
        assert_eq!(
            state.commit(),
            step(
                version,
                vec![
                    (
                        3,
                        Root::Source(Host {
                            source: 11,
                            request: Request::Cancel(1)
                        })
                    ),
                    (4, api(outgoing.remove(0))),
                    // Hidden, the pane is streamed all the same: its observer connects (frames only when it changes).
                    (
                        5,
                        Root::Watch(watch::Host {
                            source: 11,
                            watch: 1,
                            request: watch::Request::Connect(11)
                        })
                    ),
                ],
                events
            )
        );
        assert_eq!(state.model().snapshot(), expected.snapshot());
        let descriptors = oracle.observations(&expected, 11, 1000);
        assert_eq!(descriptors.len(), 1);
        assert_eq!(
            descriptors[0].protocol,
            if name == "herdr-native19" { 19 } else { 22 }
        );
        let pane = descriptors[0].pane;
        // A replaced subscription's late data cannot apply the same snapshot a second time.
        driver
            .advance(
                0,
                Event::Line {
                    token: 1,
                    bytes: snapshot,
                },
                &mut state,
            )
            .unwrap();
        driver
            .advance(
                0,
                Event::Finished {
                    token: 1,
                    error: None,
                },
                &mut state,
            )
            .unwrap();
        driver
            .advance(
                0,
                Event::Finished {
                    token: 2,
                    error: None,
                },
                &mut state,
            )
            .unwrap();
        assert_eq!(state.commit(), step(version, vec![], vec![]));
        state.model().show(&[pane]);
        driver.advance(1, Event::Refresh, &mut state).unwrap();
        assert_eq!(state.commit(), step(version, vec![], vec![]));
        let ids: Vec<_> = oracle.keys.ids().map(|(_, id)| id).collect();
        for id in ids {
            expected.remove(id);
        }
        expected.commit();
        let events = expected.events();
        let version = expected.version();
        driver.advance(1, Event::End, &mut state).unwrap();
        assert_eq!(
            state.commit(),
            step(
                version,
                vec![(
                    6,
                    Root::Source(Host {
                        source: 11,
                        request: Request::Cancel(4)
                    })
                )],
                events
            )
        );
        assert_eq!(state.model().snapshot(), expected.snapshot());
        assert!(!driver.settled());
        driver
            .advance(
                1,
                Event::Observe {
                    watch: 1,
                    event: watch::Event::Result {
                        token: 5,
                        output: watch::Output::Connected(Ok(401)),
                    },
                },
                &mut state,
            )
            .unwrap();
        assert_eq!(
            state.commit(),
            step(
                version,
                vec![(
                    7,
                    Root::Watch(watch::Host {
                        source: 11,
                        watch: 1,
                        request: watch::Request::Close(401)
                    })
                )],
                vec![]
            )
        );
        driver
            .advance(
                1,
                Event::Finished {
                    token: 4,
                    error: None,
                },
                &mut state,
            )
            .unwrap();
        driver
            .advance(
                1,
                Event::Observe {
                    watch: 1,
                    event: watch::Event::Result {
                        token: 7,
                        output: watch::Output::Closed,
                    },
                },
                &mut state,
            )
            .unwrap();
        assert!(driver.settled());
        assert_eq!(state.commit(), step(version, vec![], vec![]));
    }
}

#[test]
fn a_snapshot_job_without_a_reply_retries_without_erasing_the_model_or_spinning() {
    let (snapshot, _, _) = records("herdr-native22-release");
    let mut state = State::<(), Root>::new();
    let back = backend(state.model(), "herdr");
    state.commit();
    let original = state.model().snapshot();
    let version = original.version;
    let mut driver = Driver::new(11, back, 0, &mut state);
    state.commit();
    driver
        .advance(
            0,
            Event::Finished {
                token: 2,
                error: None,
            },
            &mut state,
        )
        .unwrap();
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![
                (
                    3,
                    Root::Source(Host {
                        source: 11,
                        request: Request::Unavailable("Herdr API closed before its reply".into())
                    })
                ),
                (
                    4,
                    Root::Source(Host {
                        source: 11,
                        request: Request::Wake(1000)
                    })
                ),
            ],
            vec![]
        )
    );
    assert_eq!(state.model().snapshot(), original);
    driver.advance(999, Event::Tick, &mut state).unwrap();
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    driver.advance(1000, Event::Tick, &mut state).unwrap();
    let mut oracle = Herdr::new(true, back);
    let mut outgoing = Vec::new();
    oracle.start(state.model(), &mut outgoing);
    outgoing.clear();
    oracle.asking = false;
    oracle.snapshot(&mut outgoing);
    assert_eq!(
        state.commit(),
        step(version, vec![(5, api(outgoing.remove(0)))], vec![])
    );
    driver
        .advance(
            1000,
            Event::Line {
                token: 5,
                bytes: snapshot,
            },
            &mut state,
        )
        .unwrap();
    state.commit();
    assert_ne!(state.model().snapshot(), original);
}
