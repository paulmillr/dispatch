use super::{public, scene};
use crate::{
    Adapter, Channel, Event as Terminal,
    control::{Effect, Step},
    herdr::{
        Herdr,
        watch::{Event, Host, Output, Progress, Request, Set},
    },
    testing::{backend, fixture},
};

fn step(
    version: crate::Version,
    requests: Vec<(u64, u64, Request)>,
    events: Vec<Terminal>,
) -> Step<(), Host> {
    Step {
        version,
        events,
        completed: vec![],
        effects: requests
            .into_iter()
            .map(|(token, watch, request)| Effect {
                token,
                value: Host {
                    source: match &request {
                        Request::Connect(source) | Request::Read { source, .. } => *source,
                        _ => 11,
                    },
                    watch,
                    request,
                },
            })
            .collect(),
    }
}

#[test]
fn latest_replacement_waits_for_owned_io_and_keeps_the_panes_public_read_floor() {
    let (mut spec, mut state) = scene("herdr-native22-release", 22, true);
    let pane = spec.pane;
    let mut version = state.model().version();
    let mut set = Set::default();
    set.set(0, 11, vec![spec.clone()], &mut state);
    assert_eq!(
        state.commit(),
        step(version, vec![(1, 1, Request::Connect(11))], vec![])
    );
    set.advance(
        0,
        1,
        Event::Result {
            token: 1,
            output: Output::Connected(Ok(401)),
        },
        &mut state,
    );
    let hello = set.data(1, 2).len();
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![(
                2,
                1,
                Request::Write {
                    resource: 401,
                    length: hello
                }
            )],
            vec![]
        )
    );
    spec.shown = false;
    state.model().show(&[]);
    set.set(0, 11, vec![spec.clone()], &mut state);
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    set.advance(
        0,
        1,
        Event::Result {
            token: 2,
            output: Output::Written(Progress::Written(1)),
        },
        &mut state,
    );
    assert_eq!(
        state.commit(),
        step(version, vec![(3, 1, Request::Close(401))], vec![])
    );
    set.advance(
        0,
        1,
        Event::Result {
            token: 3,
            output: Output::Closed,
        },
        &mut state,
    );
    let (request, reply, text) = public("herdr-native22-release");
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![(
                4,
                2,
                Request::Read {
                    source: 11,
                    bytes: request.clone()
                }
            )],
            vec![]
        )
    );
    let mut expected = state.model().clone();
    let mut bytes = b"\x1b[?1049h\x1b[?7l\x1b[H\x1b[2J".to_vec();
    bytes.extend_from_slice(&text);
    expected.output(pane).extend_from_slice(&bytes);
    expected.commit();
    version = expected.version();
    set.advance(
        0,
        2,
        Event::Result {
            token: 4,
            output: Output::Read(Ok(reply.clone())),
        },
        &mut state,
    );
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![(5, 2, Request::Wake(1000))],
            vec![Terminal::Output(pane, bytes)]
        )
    );
    assert_eq!(state.model().snapshot(), expected.snapshot());
    spec.shown = true;
    state.model().show(&[pane]);
    set.set(1, 11, vec![spec.clone()], &mut state);
    assert_eq!(
        state.commit(),
        step(version, vec![(6, 3, Request::Connect(11))], vec![])
    );
    spec.shown = false;
    state.model().show(&[]);
    set.set(2, 11, vec![spec], &mut state);
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    set.advance(
        2,
        3,
        Event::Result {
            token: 6,
            output: Output::Connected(Ok(402)),
        },
        &mut state,
    );
    assert_eq!(
        state.commit(),
        step(version, vec![(7, 3, Request::Close(402))], vec![])
    );
    set.advance(
        2,
        3,
        Event::Result {
            token: 7,
            output: Output::Closed,
        },
        &mut state,
    );
    assert_eq!(
        state.commit(),
        step(version, vec![(8, 4, Request::Wake(1000))], vec![])
    );
    set.advance(3, 1, Event::Closed(401), &mut state);
    set.tick(999, &mut state);
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    set.tick(1000, &mut state);
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![(
                9,
                4,
                Request::Read {
                    source: 11,
                    bytes: request
                }
            )],
            vec![]
        )
    );
    set.end(1000, &mut state);
    assert!(!set.settled());
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    set.advance(
        1000,
        4,
        Event::Result {
            token: 9,
            output: Output::Read(Ok(reply)),
        },
        &mut state,
    );
    assert!(set.settled());
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    assert_eq!(state.model().snapshot(), expected.snapshot());
}

#[test]
fn a_source_refresh_does_not_retire_another_sources_observers() {
    let (first, mut state) = scene("herdr-native22-release", 22, true);
    let mut adapter = Herdr::new(false, backend(state.model(), "herdr"));
    for (received, channel, line) in fixture("herdr-native22-release") {
        if received && channel == "control" {
            adapter
                .receive(state.model(), Channel::Control, &line, &mut Vec::new())
                .unwrap();
            if adapter.id(&first.terminal).is_some() {
                break;
            }
        }
    }
    let mut second = first.clone();
    second.source = 12;
    second.pane = adapter.id(&second.terminal).unwrap();
    second.shown = false;
    state.commit();
    let snapshot = state.model().snapshot();
    let version = snapshot.version;
    let mut set = Set::default();
    set.set(0, 11, vec![first], &mut state);
    set.set(0, 12, vec![second], &mut state);
    let (request, reply, _) = public("herdr-native22-release");
    assert_eq!(
        state.commit(),
        step(
            version,
            vec![
                (1, 1, Request::Connect(11)),
                (
                    2,
                    2,
                    Request::Read {
                        source: 12,
                        bytes: request
                    }
                )
            ],
            vec![]
        )
    );
    set.set(0, 11, vec![], &mut state);
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    set.advance(
        0,
        1,
        Event::Result {
            token: 1,
            output: Output::Connected(Ok(401)),
        },
        &mut state,
    );
    assert_eq!(
        state.commit(),
        step(version, vec![(3, 1, Request::Close(401))], vec![])
    );
    set.advance(
        0,
        1,
        Event::Result {
            token: 3,
            output: Output::Closed,
        },
        &mut state,
    );
    assert!(!set.settled());
    set.end(0, &mut state);
    set.advance(
        0,
        2,
        Event::Result {
            token: 2,
            output: Output::Read(Ok(reply)),
        },
        &mut state,
    );
    assert!(set.settled());
    assert_eq!(state.commit(), step(version, vec![], vec![]));
    assert_eq!(state.model().snapshot(), snapshot);
}
