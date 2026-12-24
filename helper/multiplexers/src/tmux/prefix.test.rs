use super::{
    Tmux,
    drive::{Binding, Driver, Event, Host, Prefix, Request, Written},
};
use crate::{
    Adapter, Channel, Snapshot,
    control::{Completion, Effect, Failure, State, Step},
    testing,
};

type Value = Result<Prefix, Failure>;
type Machine = State<Value, Host>;

fn seed(version: &str) -> (Driver<Value>, Machine, crate::Id, Snapshot) {
    let mut state = Machine::new();
    let backend = testing::backend(state.model(), "tmux");
    let mut adapter = Tmux::new(false, backend);
    for (direction, channel, bytes) in testing::script(&format!("tmux-prefix-{version}")) {
        if !matches!(channel.as_str(), "startup" | "snapshot") {
            continue;
        }
        if direction == "out" {
            adapter.sent(Channel::Control, &bytes);
        } else {
            adapter
                .receive(state.model(), Channel::Control, &bytes, &mut Vec::new())
                .unwrap();
        }
    }
    state.commit();
    let before = state.model().snapshot();
    let pane = adapter.id("%0").unwrap();
    (Driver::new(91, adapter), state, pane, before)
}

fn table() -> Prefix {
    Prefix {
        key: Some("C-a".into()),
        repeat_ms: Some(777),
        bindings: vec![
            Binding {
                key: "x".into(),
                command: "display-message -p \"prefix marker ; literal\"".into(),
                repeat: false,
            },
            Binding {
                key: "Right".into(),
                command: "resize-pane -R 2".into(),
                repeat: true,
            },
        ],
    }
}

fn flush(
    driver: &mut Driver<Value>,
    state: &mut Machine,
    effects: Vec<Effect<Host>>,
) -> Vec<Vec<u8>> {
    let mut pending = std::collections::VecDeque::from(effects);
    let mut lines = Vec::new();
    for _ in 0..100 {
        let Some(effect) = pending.pop_front() else {
            return lines;
        };
        assert_eq!(
            effect.value,
            Host {
                source: 91,
                request: Request::Write
            }
        );
        let bytes = driver.data(effect.token).to_vec();
        lines.push(bytes.clone());
        driver
            .advance(
                Event::Written {
                    token: effect.token,
                    result: Written::Progress(bytes.len()),
                },
                state,
            )
            .unwrap();
        let step = state.commit();
        assert!(step.completed.is_empty());
        assert!(step.events.is_empty());
        pending.extend(step.effects);
    }
    panic!("write loop did not settle");
}

fn lines(version: &str, channel: &str) -> Vec<Vec<u8>> {
    testing::script(&format!("tmux-prefix-{version}"))
        .into_iter()
        .filter(|(direction, c, _)| direction == "in" && c == channel)
        .map(|(_, _, bytes)| bytes)
        .collect()
}

#[test]
fn real_prefix_tables_complete_in_fifo_order_after_all_replies_and_commit() {
    for version in ["3.5a", "3.7"] {
        let (mut driver, mut state, pane, before) = seed(version);
        driver.prefix(41, pane, std::convert::identity, &mut state);
        driver.prefix(42, pane, std::convert::identity, &mut state);
        let step = state.commit();
        assert_eq!(step.completed, vec![]);
        let expected = vec![
            b"show-options -gv prefix\n".to_vec(),
            b"show-options -gv repeat-time\n".to_vec(),
            b"list-keys -T prefix\n".to_vec(),
        ];
        assert_eq!(flush(&mut driver, &mut state, step.effects), expected);
        assert_eq!(state.model().snapshot(), before);
        for call in [41, 42] {
            let native = lines(version, "prefix");
            for (index, bytes) in native.iter().enumerate() {
                driver
                    .advance(Event::Line(bytes.clone()), &mut state)
                    .unwrap();
                let step = state.commit();
                if index + 1 < native.len() {
                    assert_eq!(
                        step,
                        Step {
                            version: before.version,
                            events: vec![],
                            effects: vec![],
                            completed: vec![]
                        }
                    );
                } else {
                    assert_eq!(
                        step.completed,
                        vec![Completion {
                            call,
                            version: before.version,
                            value: Ok(table())
                        }]
                    );
                    assert!(step.events.is_empty());
                    assert_eq!(
                        flush(&mut driver, &mut state, step.effects),
                        if call == 41 { expected.clone() } else { vec![] }
                    );
                }
                assert_eq!(state.model().snapshot(), before);
            }
        }
    }
}

#[test]
fn actual_native_error_is_not_a_partial_or_empty_table_and_next_call_still_correlates() {
    for version in ["3.5a", "3.7"] {
        let (mut driver, mut state, pane, before) = seed(version);
        driver.prefix(51, pane, std::convert::identity, &mut state);
        driver.prefix(52, pane, std::convert::identity, &mut state);
        let effects = state.commit().effects;
        flush(&mut driver, &mut state, effects);
        let native = lines(version, "error");
        for (index, bytes) in native.iter().enumerate() {
            driver
                .advance(Event::Line(bytes.clone()), &mut state)
                .unwrap();
            let step = state.commit();
            assert_eq!(
                step.completed,
                if index + 1 == native.len() {
                    vec![Completion {
                        call: 51,
                        version: before.version,
                        value: Err(Failure {
                            code: "native".into(),
                            message: "table prefix doesn't exist".into(),
                        }),
                    }]
                } else {
                    vec![]
                }
            );
            flush(&mut driver, &mut state, step.effects);
        }
        let native = lines(version, "prefix");
        for (index, bytes) in native.iter().enumerate() {
            driver
                .advance(Event::Line(bytes.clone()), &mut state)
                .unwrap();
            let step = state.commit();
            assert_eq!(
                step.completed,
                if index + 1 == native.len() {
                    vec![Completion {
                        call: 52,
                        version: before.version,
                        value: Ok(table()),
                    }]
                } else {
                    vec![]
                }
            );
            assert!(step.effects.is_empty());
        }
        assert_eq!(state.model().snapshot(), before);
    }
}

#[test]
fn short_and_blocked_writes_wait_without_crediting_prefix_completion() {
    let (mut driver, mut state, pane, before) = seed("3.7");
    driver.prefix(61, pane, std::convert::identity, &mut state);
    let first = state.commit();
    let token = first.effects[0].token;
    let original = driver.data(token).to_vec();
    driver
        .advance(
            Event::Written {
                token,
                result: Written::Progress(3),
            },
            &mut state,
        )
        .unwrap();
    let partial = state.commit();
    assert!(partial.completed.is_empty());
    let token = partial.effects[0].token;
    assert_eq!(driver.data(token), &original[3..]);
    driver
        .advance(
            Event::Written {
                token,
                result: Written::Blocked,
            },
            &mut state,
        )
        .unwrap();
    assert_eq!(
        state.commit(),
        Step {
            version: before.version,
            events: vec![],
            effects: vec![],
            completed: vec![]
        }
    );
    driver.advance(Event::Writable, &mut state).unwrap();
    let step = state.commit();
    assert_eq!(
        flush(&mut driver, &mut state, step.effects),
        vec![
            original[3..].to_vec(),
            b"show-options -gv repeat-time\n".to_vec(),
            b"list-keys -T prefix\n".to_vec()
        ]
    );
    assert_eq!(state.model().snapshot(), before);
}

#[test]
fn end_retires_original_write_and_distinguishes_offered_from_queued_calls() {
    for result in [
        Written::Progress(1),
        Written::Blocked,
        Written::Failed("closed original write".into()),
    ] {
        let (mut driver, mut state, pane, _) = seed("3.7");
        let session = state
            .model()
            .node(pane)
            .unwrap()
            .parent
            .and_then(|window| state.model().node(window).unwrap().parent)
            .unwrap();
        let mut expected = state.model().clone();
        expected.remove(session);
        expected.commit();
        driver.prefix(71, pane, std::convert::identity, &mut state);
        driver.prefix(72, pane, std::convert::identity, &mut state);
        let offered = state.commit().effects;
        let token = offered[0].token;
        let original = driver.data(token).to_vec();
        driver.advance(Event::End, &mut state).unwrap();
        let step = state.commit();
        assert_eq!(state.model().snapshot(), expected.snapshot());
        assert_eq!(
            step.effects,
            vec![Effect {
                token: token + 1,
                value: Host {
                    source: 91,
                    request: Request::Cancel(token)
                }
            }]
        );
        assert_eq!(
            step.completed,
            vec![
                Completion {
                    call: 71,
                    version: step.version,
                    value: Err(Failure {
                        code: "uncertain".into(),
                        message: "Tmux control stream ended".into()
                    })
                },
                Completion {
                    call: 72,
                    version: step.version,
                    value: Err(Failure {
                        code: "expired".into(),
                        message: "Tmux control stream ended".into()
                    })
                }
            ]
        );
        assert!(!driver.settled());
        assert_eq!(driver.data(token), original);
        driver
            .advance(Event::Written { token, result }, &mut state)
            .unwrap();
        assert_eq!(
            state.commit(),
            Step {
                version: step.version,
                events: vec![],
                effects: vec![],
                completed: vec![]
            }
        );
        assert!(driver.settled());
    }
}

#[test]
fn a_complete_native_read_remains_valid_when_its_last_write_later_fails() {
    let (mut driver, mut state, pane, before) = seed("3.7");
    driver.prefix(81, pane, std::convert::identity, &mut state);
    let mut effect = state.commit().effects.pop().unwrap();
    for _ in 0..2 {
        let count = driver.data(effect.token).len();
        driver
            .advance(
                Event::Written {
                    token: effect.token,
                    result: Written::Progress(count),
                },
                &mut state,
            )
            .unwrap();
        effect = state.commit().effects.pop().unwrap();
    }
    for bytes in lines("3.7", "prefix") {
        driver.advance(Event::Line(bytes), &mut state).unwrap();
    }
    assert_eq!(
        state.commit().completed,
        vec![Completion {
            call: 81,
            version: before.version,
            value: Ok(table())
        }]
    );
    driver
        .advance(
            Event::Written {
                token: effect.token,
                result: Written::Failed("late transport failure".into()),
            },
            &mut state,
        )
        .unwrap();
    assert!(state.commit().completed.is_empty());
    assert!(driver.settled());
}

#[test]
fn invalid_or_ended_targets_fail_cleanly_without_native_io() {
    let (mut driver, mut state, _, before) = seed("3.7");
    driver.prefix(91, crate::model::ROOT, std::convert::identity, &mut state);
    assert_eq!(
        state.commit(),
        Step {
            version: before.version,
            events: vec![],
            effects: vec![],
            completed: vec![Completion {
                call: 91,
                version: before.version,
                value: Err(Failure {
                    code: "expired".into(),
                    message: "Tmux target is no longer in this source".into()
                })
            }]
        }
    );
    driver.advance(Event::End, &mut state).unwrap();
    state.commit();
    assert!(driver.settled());
    let version = state.model().version();
    driver.prefix(92, crate::model::ROOT, std::convert::identity, &mut state);
    assert_eq!(
        state.commit(),
        Step {
            version,
            events: vec![],
            effects: vec![],
            completed: vec![Completion {
                call: 92,
                version,
                value: Err(Failure {
                    code: "expired".into(),
                    message: "Tmux control stream ended".into()
                })
            }]
        }
    );
}

#[test]
fn first_dcs_starts_once_and_replacement_cannot_reuse_original_write_or_calls() {
    let dcs = testing::fixture("tmux-layouts")
        .into_iter()
        .find(|(received, _, bytes)| *received && bytes.starts_with(b"\x1bP"))
        .unwrap()
        .2;
    let mut state = Machine::new();
    let backend = testing::backend(state.model(), "tmux");
    let mut fresh = Driver::new(91, Tmux::new(true, backend));
    fresh.advance(Event::Line(dcs.clone()), &mut state).unwrap();
    let effects = state.commit().effects;
    // The first DCS starts the client's subscriptions and its snapshot queries, once.
    assert_eq!(flush(&mut fresh, &mut state, effects).len(), super::SUBSCRIBE.len() + super::SNAPSHOT.len());
    fresh.advance(Event::End, &mut state).unwrap();
    state.commit();
    assert!(fresh.settled());

    let (mut driver, mut state, pane, _) = seed("3.7");
    driver.prefix(101, pane, std::convert::identity, &mut state);
    driver.prefix(102, pane, std::convert::identity, &mut state);
    let token = state.commit().effects[0].token;
    let original = driver.data(token).to_vec();
    driver.advance(Event::Line(dcs), &mut state).unwrap();
    let step = state.commit();
    let reason = "Tmux control stream restarted; replace its source capability";
    assert_eq!(
        step.completed,
        vec![
            Completion {
                call: 101,
                version: step.version,
                value: Err(Failure {
                    code: "uncertain".into(),
                    message: reason.into()
                })
            },
            Completion {
                call: 102,
                version: step.version,
                value: Err(Failure {
                    code: "expired".into(),
                    message: reason.into()
                })
            }
        ]
    );
    assert_eq!(
        step.effects,
        vec![
            Effect {
                token: token + 1,
                value: Host {
                    source: 91,
                    request: Request::Cancel(token)
                }
            },
            Effect {
                token: token + 2,
                value: Host {
                    source: 91,
                    request: Request::Unavailable(reason.into())
                }
            }
        ]
    );
    assert_eq!(driver.data(token), original);
    driver
        .advance(
            Event::Written {
                token,
                result: Written::Blocked,
            },
            &mut state,
        )
        .unwrap();
    assert_eq!(
        state.commit(),
        Step {
            version: step.version,
            events: vec![],
            effects: vec![],
            completed: vec![]
        }
    );
    assert!(driver.settled());
}

#[test]
fn final_result_uses_the_committed_tree_after_interleaved_native_notifications() {
    let (mut driver, mut state, pane, _) = seed("3.7");
    let notification = testing::fixture("tmux-control")
        .into_iter()
        .find(|(received, _, bytes)| *received && bytes.starts_with(b"%window-renamed @0 "))
        .unwrap()
        .2;
    let window = state.model().node(pane).unwrap().parent.unwrap();
    let name = std::str::from_utf8(&notification)
        .unwrap()
        .trim_end_matches('\r')
        .splitn(3, ' ')
        .nth(2)
        .unwrap();
    let mut expected = state.model().clone();
    expected.set(window, |w: &mut crate::Window| &mut w.name, name);
    expected.commit();
    driver.prefix(111, pane, std::convert::identity, &mut state);
    let effects = state.commit().effects;
    flush(&mut driver, &mut state, effects);
    driver
        .advance(Event::Line(notification), &mut state)
        .unwrap();
    let opening = testing::fixture("tmux-layouts")
        .into_iter()
        .filter(|(received, _, _)| *received)
        .take(2)
        .map(|(_, _, bytes)| bytes)
        .collect::<Vec<_>>();
    // This real initial attach block has native flag0; it is not a reply to a prefix query.
    for mut bytes in opening {
        if bytes.starts_with(b"\x1bP") {
            let marker = bytes.iter().position(|b| *b == b'p').unwrap();
            bytes.drain(..=marker);
        }
        driver.advance(Event::Line(bytes), &mut state).unwrap();
    }
    for bytes in lines("3.7", "prefix") {
        driver.advance(Event::Line(bytes), &mut state).unwrap();
    }
    let step = state.commit();
    assert_eq!(
        step,
        Step {
            version: expected.version(),
            events: vec![],
            effects: vec![],
            completed: vec![Completion {
                call: 111,
                version: expected.version(),
                value: Ok(table())
            }]
        }
    );
    assert_eq!(state.model().snapshot(), expected.snapshot());
}
