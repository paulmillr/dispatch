use crate::{
    Adapter, Channel, Model,
    control::{Completion, Effect, State, Step},
    herdr::Herdr,
    json,
    testing::{backend, fixture},
};

#[test]
fn results_leave_with_their_committed_tree_and_terminal_events() {
    let line = fixture("herdr-native22")
        .into_iter()
        .find_map(|(received, channel, bytes)| {
            if !received || channel != "control" {
                return None;
            }
            let json = json::parse(&bytes).unwrap();
            let snapshot = json.root().get("result")?.get("snapshot")?;
            snapshot.get("panes")?.array().next()?;
            Some(bytes)
        })
        .unwrap();
    let json = json::parse(&line).unwrap();
    let key = json
        .root()
        .get("result")
        .unwrap()
        .get("snapshot")
        .unwrap()
        .get("panes")
        .unwrap()
        .array()
        .next()
        .unwrap()
        .get("terminal_id")
        .unwrap()
        .str()
        .unwrap();
    let mut expected = Model::new();
    let mut oracle = Herdr::new(false, backend(&mut expected, "herdr"));
    oracle
        .receive(&mut expected, Channel::Control, &line, &mut Vec::new())
        .unwrap();
    let pane = oracle.id(key).unwrap();
    expected.commit();
    let version = expected.version();
    let events = expected.events();
    let mut state = State::<Result<crate::Id, &str>, ()>::new();
    let mut herdr = Herdr::new(false, backend(state.model(), "herdr"));
    herdr
        .receive(state.model(), Channel::Control, &line, &mut Vec::new())
        .unwrap();
    state.finish(42, Err("native_error"));
    state.finish(41, Ok(herdr.id(key).unwrap()));
    let step = state.commit();
    assert_eq!(
        step,
        Step {
            version,
            events,
            effects: vec![],
            completed: vec![
                Completion {
                    call: 42,
                    version,
                    value: Err("native_error")
                },
                Completion {
                    call: 41,
                    version,
                    value: Ok(pane)
                }
            ]
        }
    );
    assert_eq!(state.model().snapshot(), expected.snapshot());
    state.finish(43, Ok(pane));
    assert_eq!(
        state.commit(),
        Step {
            version,
            events: vec![],
            effects: vec![],
            completed: vec![Completion {
                call: 43,
                version,
                value: Ok(pane)
            }]
        }
    );
    assert_eq!(
        state.commit(),
        Step {
            version,
            events: vec![],
            effects: vec![],
            completed: vec![]
        }
    );
}

#[test]
#[should_panic(expected = "command completed twice in one step")]
fn duplicate_producer_results_are_a_bug() {
    let mut state = State::<(), ()>::new();
    state.finish(1, ());
    state.finish(1, ());
}

#[test]
fn native_effects_leave_once_in_order_without_completing_their_calls() {
    let writes: Vec<_> = fixture("herdr-native22")
        .into_iter()
        .filter(|(received, channel, _)| !received && channel == "native")
        .map(|(_, _, bytes)| bytes)
        .collect();
    let mut state = State::<Result<(), &str>, Vec<u8>>::new();
    let original = state.model().snapshot();
    let tokens: Vec<_> = writes
        .iter()
        .map(|bytes| state.emit(bytes.clone()))
        .collect();
    assert_eq!(tokens, vec![1, 2]);
    assert_eq!(
        state.commit(),
        Step {
            version: original.version,
            events: vec![],
            effects: writes
                .iter()
                .enumerate()
                .map(|(index, bytes)| Effect {
                    token: index as u64 + 1,
                    value: bytes.clone()
                })
                .collect(),
            completed: vec![],
        }
    );
    // An effect result is interpreted by its producer; only that producer can finish its call.
    state.finish(51, Err("native_rejected"));
    assert_eq!(state.emit(writes[0].clone()), 3);
    assert_eq!(
        state.commit(),
        Step {
            version: original.version,
            events: vec![],
            effects: vec![Effect {
                token: 3,
                value: writes[0].clone()
            }],
            completed: vec![Completion {
                call: 51,
                version: original.version,
                value: Err("native_rejected")
            }],
        }
    );
    assert_eq!(
        state.commit(),
        Step {
            version: original.version,
            events: vec![],
            effects: vec![],
            completed: vec![]
        }
    );
    assert_eq!(state.emit(writes[1].clone()), 4);
    assert_eq!(
        state.commit(),
        Step {
            version: original.version,
            events: vec![],
            effects: vec![Effect {
                token: 4,
                value: writes[1].clone()
            }],
            completed: vec![]
        }
    );
    assert_eq!(state.model().snapshot(), original);
}
