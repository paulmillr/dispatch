use crate::{
    Snapshot,
    control::testing::{foreground as native, writes},
    control::{
        Completion, Effect, State, Step,
        input::Progress,
        native::{Event, Host, Output, Port, Reply, Request},
    },
};
use helper::api::{Error, Input, Key, Process};
use std::io;

fn failure(code: &'static str) -> Error {
    Error {
        code,
        message: String::new(),
    }
}

struct Test {
    port: Port,
    state: State<Reply, Host>,
    tree: Snapshot,
    serial: u64,
}
impl Test {
    fn new(root: &Process) -> Self {
        let mut state = State::new();
        let tree = state.model().snapshot();
        Self {
            port: Port::new(11, root.pid, Some(root.tty), 1_048_576),
            state,
            tree,
            serial: 0,
        }
    }
    fn step(&mut self, event: Event, requests: Vec<Request>, completed: Vec<(u64, Reply)>) -> u64 {
        self.port.advance(event, &mut self.state);
        let effects = requests
            .into_iter()
            .map(|request| {
                self.serial += 1;
                Effect {
                    token: self.serial,
                    value: Host {
                        resource: 11,
                        request,
                    },
                }
            })
            .collect();
        assert_eq!(
            self.state.commit(),
            Step {
                version: self.tree.version,
                events: vec![],
                effects,
                completed: completed
                    .into_iter()
                    .map(|(call, value)| Completion {
                        call,
                        version: self.tree.version,
                        value,
                    })
                    .collect(),
            }
        );
        assert_eq!(self.state.model().snapshot(), self.tree);
        self.serial
    }
    fn result(
        &mut self,
        token: u64,
        output: Output,
        requests: Vec<Request>,
        completed: Vec<(u64, Reply)>,
    ) -> u64 {
        self.step(Event::Result { token, output }, requests, completed)
    }
    fn control(&mut self, root: &Process, group: &[u8], target: &Process) {
        let token = self.step(Event::Control(1), vec![Request::Process(root.pid)], vec![]);
        let token = self.result(
            token,
            Output::Process(Ok(root.clone())),
            vec![Request::Foreground(root.tty)],
            vec![],
        );
        let token = self.result(
            token,
            Output::Foreground(Ok(group.to_vec())),
            vec![Request::Process(root.pid)],
            vec![],
        );
        self.result(
            token,
            Output::Process(Ok(root.clone())),
            vec![],
            vec![(1, Reply::Process(Ok(target.clone())))],
        );
    }
    fn verify(&mut self, root: &Process, group: &[u8], members: &[Process], length: usize) -> u64 {
        let token = self.step(Event::Ready, vec![Request::Process(root.pid)], vec![]);
        let token = self.result(
            token,
            Output::Process(Ok(root.clone())),
            vec![Request::Foreground(root.tty)],
            vec![],
        );
        let token = self.result(
            token,
            Output::Foreground(Ok(group.to_vec())),
            vec![Request::Match(members.to_vec())],
            vec![],
        );
        self.result(
            token,
            Output::Matched(vec![]),
            vec![Request::Write {
                length,
                process: Some(members[0].clone()),
            }],
            vec![],
        )
    }
}

#[test]
fn native_control_and_all_actual_short_writes_share_one_committed_barrier() {
    let (root, group, members) = native("native").remove(0);
    let mut test = Test::new(&root);
    test.control(&root, &group, &members[0]);
    let records = writes();
    test.step(
        Event::Input {
            call: 2,
            bytes: records[0].1.clone(),
        },
        vec![],
        vec![],
    );
    test.step(
        Event::Keys {
            call: 3,
            process: members[0].clone(),
            input: vec![Input::Paste("paste".into()), Input::Key(Key::Enter)],
        },
        vec![],
        vec![],
    );
    test.step(
        Event::Input {
            call: 4,
            bytes: records[3..]
                .iter()
                .flat_map(|(_, bytes)| bytes)
                .copied()
                .collect(),
        },
        vec![],
        vec![],
    );
    let mut delivered = Vec::new();
    for (index, (length, bytes)) in records.iter().enumerate() {
        let token = if (1..=2).contains(&index) {
            test.verify(&root, &group, &members, *length)
        } else {
            test.step(
                Event::Ready,
                vec![Request::Write {
                    length: *length,
                    process: None,
                }],
                vec![],
            )
        };
        let offered = if index < 3 {
            bytes.clone()
        } else {
            records[index..]
                .iter()
                .flat_map(|(_, bytes)| bytes)
                .copied()
                .collect()
        };
        assert_eq!(offered.len(), *length);
        assert_eq!(test.port.data(token), offered);
        delivered.extend_from_slice(bytes);
        test.step(Event::Ready, vec![], vec![]);
        let completed = match index {
            0 => vec![(2, Reply::Unit(Ok(())))],
            2 => vec![(3, Reply::Unit(Ok(())))],
            18 => vec![(4, Reply::Unit(Ok(())))],
            _ => vec![],
        };
        test.result(
            token,
            Output::Written(Progress::Written(bytes.len())),
            vec![],
            completed,
        );
    }
    assert_eq!(
        delivered,
        records
            .iter()
            .flat_map(|(_, bytes)| bytes)
            .copied()
            .collect::<Vec<_>>()
    );
    assert_eq!((test.port.writable(), test.port.settled()), (false, false));
    test.step(Event::End(failure("expired")), vec![], vec![]);
    assert_eq!((test.port.writable(), test.port.settled()), (false, true));
}

#[test]
fn check_refusal_waits_for_independent_liveness_and_preserves_replacement_bindings() {
    for (root, group, members) in native("native-group") {
        for mode in 0..5 {
            let expected = members[1].clone();
            let mut test = Test::new(&root);
            // Control cannot select a pipeline, but its root observation is still learned.
            let token = test.step(Event::Control(1), vec![Request::Process(root.pid)], vec![]);
            let token = test.result(
                token,
                Output::Process(Ok(root.clone())),
                vec![Request::Foreground(root.tty)],
                vec![],
            );
            test.result(
                token,
                Output::Foreground(Ok(group.clone())),
                vec![],
                vec![(
                    1,
                    Reply::Process(Err(failure("control_process_unavailable"))),
                )],
            );
            test.step(Event::Binding(Some(expected.clone())), vec![], vec![]);
            let token = test.step(
                Event::Check {
                    call: 2,
                    process: expected.clone(),
                },
                vec![Request::Process(root.pid)],
                vec![],
            );
            let token = test.result(
                token,
                Output::Process(Ok(root.clone())),
                vec![Request::Foreground(root.tty)],
                vec![],
            );
            let token = test.result(
                token,
                Output::Foreground(Ok(group.clone())),
                vec![Request::Match(members.clone())],
                vec![],
            );
            let token = test.result(
                token,
                Output::Matched(vec![]),
                vec![Request::Process(expected.pid)],
                vec![],
            );
            let mut changed = expected.clone();
            changed.start[0] ^= 1;
            if mode == 4 {
                test.step(Event::Binding(Some(changed.clone())), vec![], vec![]);
            }
            let result = match mode {
                0 => Ok(expected.clone()),
                1 => Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
                2 => Err(io::Error::new(io::ErrorKind::NotFound, "gone")),
                _ => Ok(changed),
            };
            test.result(
                token,
                Output::Process(result),
                if (2..=3).contains(&mode) {
                    vec![Request::Unbound(expected.clone())]
                } else {
                    vec![]
                },
                vec![(2, Reply::Unit(Err(failure("agent_changed"))))],
            );
        }
    }
}

#[test]
fn missing_root_is_not_proof_of_binding_death_and_successful_check_sends_no_keys() {
    for (root, group, members) in native("native") {
        let mut test = Test::new(&root);
        test.control(&root, &group, &members[0]);
        test.step(Event::Binding(Some(root.clone())), vec![], vec![]);
        let token = test.step(
            Event::Check {
                call: 2,
                process: root.clone(),
            },
            vec![Request::Process(root.pid)],
            vec![],
        );
        let token = test.result(
            token,
            Output::Process(Ok(root.clone())),
            vec![Request::Foreground(root.tty)],
            vec![],
        );
        let token = test.result(
            token,
            Output::Foreground(Ok(group.clone())),
            vec![Request::Match(members.clone())],
            vec![],
        );
        // A remembered successful Control target remains eligible.
        test.result(
            token,
            Output::Matched(vec![]),
            vec![],
            vec![(2, Reply::Unit(Ok(())))],
        );
        // A fresh lifetime has not learned a root yet. Foreground refusal alone cannot clear its binding.
        let mut test = Test::new(&root);
        test.step(Event::Binding(Some(root.clone())), vec![], vec![]);
        let token = test.step(
            Event::Check {
                call: 3,
                process: root.clone(),
            },
            vec![Request::Process(root.pid)],
            vec![],
        );
        let token = test.result(
            token,
            Output::Process(Ok(root.clone())),
            vec![Request::Process(root.pid)],
            vec![],
        );
        test.result(
            token,
            Output::Process(Err(io::Error::new(io::ErrorKind::NotFound, "gone"))),
            vec![],
            vec![(3, Reply::Unit(Err(failure("agent_changed"))))],
        );
    }
}

#[test]
fn checked_boundary_refusal_keeps_ordinary_input_and_retirement_settles_actual_progress() {
    let (root, group, members) = native("native").remove(0);
    let bytes = writes()[0].1.clone();
    for count in 0..=bytes.len() {
        for retire in [false, true] {
            let mut test = Test::new(&root);
            test.control(&root, &group, &members[0]);
            test.step(
                Event::Keys {
                    call: 2,
                    process: root.clone(),
                    input: vec![Input::Raw(bytes.clone())],
                },
                vec![],
                vec![],
            );
            test.step(
                Event::Input {
                    call: 3,
                    bytes: bytes.clone(),
                },
                vec![],
                vec![],
            );
            let mut token = test.verify(&root, &group, &members, bytes.len());
            if retire {
                test.step(Event::End(failure("expired")), vec![], vec![]);
                test.step(Event::End(failure("expired")), vec![], vec![]);
                assert!(!test.port.settled());
            } else if count != 0 {
                test.result(
                    token,
                    Output::Written(Progress::Written(count)),
                    vec![],
                    if count == bytes.len() {
                        vec![(2, Reply::Unit(Ok(())))]
                    } else {
                        vec![]
                    },
                );
                if count < bytes.len() {
                    token = test.verify(&root, &group, &members, bytes.len() - count);
                }
            }
            if retire || count < bytes.len() {
                let code = if retire { "expired" } else { "agent_changed" };
                let result = if count == bytes.len() {
                    Ok(())
                } else if count == 0 {
                    Err(failure(code))
                } else {
                    Err(Error {
                        code: "uncertain",
                        message: code.into(),
                    })
                };
                let mut completed = vec![(2, Reply::Unit(result))];
                if retire {
                    completed.push((3, Reply::Unit(Err(failure("expired")))));
                }
                let progress = if retire {
                    if count == 0 {
                        Progress::Blocked
                    } else {
                        Progress::Written(count)
                    }
                } else {
                    Progress::Refused(failure("agent_changed"))
                };
                test.result(token, Output::Written(progress), vec![], completed);
            }
            if !retire {
                let token = test.step(
                    Event::Ready,
                    vec![Request::Write {
                        length: bytes.len(),
                        process: None,
                    }],
                    vec![],
                );
                assert_eq!(test.port.data(token), bytes);
                test.result(
                    token,
                    Output::Written(Progress::Written(bytes.len())),
                    vec![],
                    vec![(3, Reply::Unit(Ok(())))],
                );
            }
            if !retire {
                assert_eq!((test.port.writable(), test.port.settled()), (false, false));
                test.step(Event::End(failure("expired")), vec![], vec![]);
            }
            assert_eq!((test.port.writable(), test.port.settled()), (false, true));
        }
    }
}

#[path = "native/lifetime.test.rs"]
mod lifetimes;
