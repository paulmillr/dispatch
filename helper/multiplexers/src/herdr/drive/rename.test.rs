use super::Root;
use crate::{
    Adapter, Body, Channel, Id, Model,
    control::{Completion, Failure, State, Step},
    herdr::{
        Herdr,
        drive::{Driver, Event, Host, Request},
        watch,
    },
    json,
    testing::{backend, fixture},
};
use std::collections::{BTreeMap, BTreeSet};

type Outcome = Result<(), Failure>;

#[path = "ratio.test.rs"]
mod ratio_tests;
#[path = "seek.test.rs"]
mod seek_tests;
#[path = "restore.test.rs"]
mod restore_tests;
#[path = "order.test.rs"]
mod order_tests;

struct Case {
    call: u64,
    kind: String,
    name: String,
    request: Vec<u8>,
    reply: Vec<u8>,
    snapshot: Vec<u8>,
}
fn records(name: &str) -> (Vec<u8>, Vec<Case>) {
    let mut records = fixture(name);
    let before = records.remove(0).2;
    let cases = records
        .chunks_exact(4)
        .map(|records| {
            let value = json::parse(&records[0].2).unwrap();
            let value = value.root();
            Case {
                call: value
                    .get("id")
                    .unwrap()
                    .str()
                    .unwrap()
                    .strip_prefix("command:")
                    .unwrap()
                    .parse()
                    .unwrap(),
                kind: value
                    .get("method")
                    .unwrap()
                    .str()
                    .unwrap()
                    .split_once('.')
                    .unwrap()
                    .0
                    .into(),
                name: value
                    .get("params")
                    .unwrap()
                    .get("label")
                    .unwrap()
                    .str()
                    .unwrap()
                    .into(),
                request: records[0].2.clone(),
                reply: records[1].2.clone(),
                snapshot: records[3].2.clone(),
            }
        })
        .collect();
    (before, cases)
}

struct Harness {
    state: State<Outcome, Root>,
    driver: Driver<Outcome>,
    jobs: BTreeSet<u64>,
    /// Each pending watch effect: its watch, and whether it is an observer's connect (a hidden pane is streamed too).
    reads: BTreeMap<u64, (u64, bool)>,
}
impl Harness {
    fn new() -> (Self, Step<Outcome, Root>) {
        let mut state = State::new();
        let back = backend(state.model(), "herdr");
        state.commit();
        let driver = Driver::new(11, back, 0, &mut state);
        let mut host = Self {
            state,
            driver,
            jobs: BTreeSet::new(),
            reads: BTreeMap::new(),
        };
        let step = host.commit();
        (host, step)
    }
    fn commit(&mut self) -> Step<Outcome, Root> {
        let step: Step<Outcome, Root> = self.state.commit();
        for effect in &step.effects {
            match &effect.value {
                Root::Source(Host {
                    request: Request::Api(_),
                    ..
                }) => {
                    assert!(self.jobs.insert(effect.token));
                }
                Root::Source(Host {
                    request: Request::Cancel(token),
                    ..
                }) => assert!(self.jobs.contains(token)),
                Root::Watch(watch::Host {
                    watch,
                    request: watch::Request::Read { .. },
                    ..
                }) => {
                    assert!(self.reads.insert(effect.token, (*watch, false)).is_none());
                }
                Root::Watch(watch::Host {
                    watch,
                    request: watch::Request::Connect(_),
                    ..
                }) => {
                    assert!(self.reads.insert(effect.token, (*watch, true)).is_none());
                }
                Root::Source(_) | Root::Watch(_) => {}
            }
        }
        step
    }
    fn event(&mut self, event: Event) -> Step<Outcome, Root> {
        if let Event::Finished { token, .. } = &event {
            assert!(self.jobs.remove(token));
        }
        if let Event::Observe {
            event: watch::Event::Result { token, .. },
            ..
        } = &event
        {
            assert!(self.reads.remove(token).is_some());
        }
        self.driver.advance(0, event, &mut self.state).unwrap();
        self.commit()
    }
    fn line(&mut self, token: u64, bytes: &[u8]) -> Step<Outcome, Root> {
        self.event(Event::Line {
            token,
            bytes: bytes.into(),
        })
    }
    fn finish(&mut self, token: u64) -> Step<Outcome, Root> {
        self.event(Event::Finished { token, error: None })
    }
    fn node(&mut self, kind: &str) -> Id {
        self.state
            .model()
            .nodes()
            .iter()
            .find_map(|(id, node)| {
                matches!(
                    (&node.body, kind),
                    (Body::Session(_), "workspace")
                        | (Body::Window(_), "tab")
                        | (Body::Pane(_), "pane")
                )
                .then_some(*id)
            })
            .unwrap()
    }
    fn close(&mut self) {
        self.event(Event::End);
        for token in self.jobs.clone() {
            self.finish(token);
        }
        for (token, (watch, connect)) in self.reads.clone() {
            let output = if connect {
                watch::Output::Connected(Err("source ended".into()))
            } else {
                watch::Output::Read(Err("source ended".into()))
            };
            self.event(Event::Observe {
                watch,
                event: watch::Event::Result { token, output },
            });
        }
        assert!(self.driver.settled());
        assert_eq!(
            (
                self.jobs.len(),
                self.reads.len(),
                self.state.model().nodes().len()
            ),
            (0, 0, 2)
        );
    }
}

fn sent<T>(step: &Step<T, Root>, method: &str) -> Vec<(u64, Vec<u8>)> {
    step.effects
        .iter()
        .filter_map(|effect| {
            let Root::Source(Host {
                request: Request::Api(bytes),
                ..
            }) = &effect.value
            else {
                return None;
            };
            let data = json::parse(bytes).unwrap();
            (data.root().get("method").unwrap().str() == Some(method))
                .then(|| (effect.token, bytes.clone()))
        })
        .collect()
}
fn observed(model: &mut Model, adapter: &mut Herdr, bytes: &[u8]) -> Vec<crate::Event> {
    adapter
        .receive(model, Channel::Control, bytes, &mut Vec::new())
        .unwrap();
    model.commit();
    model.events()
}

#[test]
fn scoped_renames_complete_in_fifo_order_only_after_a_new_confirmation_snapshot() {
    for name in ["herdr-rename19", "herdr-rename22"] {
        let (before, cases) = records(name);
        let (mut host, initial) = Harness::new();
        let mut expected = Model::new();
        let back = backend(&mut expected, "herdr");
        let mut oracle = Herdr::new(false, back);
        let query = sent(&initial, "session.snapshot")[0].0;
        let step = host.line(query, &before);
        let events = observed(&mut expected, &mut oracle, &before);
        assert_eq!(
            (step.events.clone(), step.completed.clone()),
            (events, vec![])
        );
        assert_eq!(host.state.model().snapshot(), expected.snapshot());
        host.finish(query);
        // Start a real subscription acknowledgement's refresh before admitting the first mutation.
        let subscription = sent(&step, "events.subscribe")[0].0;
        let ack = fixture("herdr-moves")
            .into_iter()
            .find(|r| {
                r.0 && r.1 == "control"
                    && json::parse(&r.2).ok().is_some_and(|j| {
                        j.root()
                            .get("result")
                            .and_then(|v| v.get("type"))
                            .and_then(|v| v.str())
                            == Some("subscription_started")
                    })
            })
            .unwrap()
            .2;
        let old = host.line(subscription, &ack);
        let old = sent(&old, "session.snapshot")[0].0;
        let mut offered = Vec::new();
        for case in &cases {
            let node = host.node(&case.kind);
            host.driver.rename(
                case.call,
                node,
                &case.name,
                std::convert::identity,
                &mut host.state,
            );
            let step = host.commit();
            assert_eq!(
                (step.events.clone(), step.completed.clone()),
                (vec![], vec![])
            );
            offered.extend(sent(&step, &format!("{}.rename", case.kind)));
        }
        assert_eq!(offered.len(), 1);
        for (index, case) in cases.iter().enumerate() {
            let (token, request) = offered.remove(0);
            assert_eq!(request, case.request);
            let reply = host.line(token, &case.reply);
            assert!(reply.completed.is_empty());
            assert_eq!(host.state.model().snapshot(), expected.snapshot());
            let confirmation = if index == 0 {
                assert!(sent(&reply, "session.snapshot").is_empty());
                let stale = host.line(old, &before);
                assert!(stale.completed.is_empty());
                observed(&mut expected, &mut oracle, &before);
                assert_eq!(host.state.model().snapshot(), expected.snapshot());
                host.finish(old);
                sent(&stale, "session.snapshot")[0].0
            } else {
                sent(&reply, "session.snapshot")[0].0
            };
            host.finish(token);
            let step = host.line(confirmation, &case.snapshot);
            let events = observed(&mut expected, &mut oracle, &case.snapshot);
            assert_eq!(
                (step.events.clone(), step.completed.clone()),
                (
                    events,
                    vec![Completion {
                        call: case.call,
                        version: expected.version(),
                        value: Ok(())
                    }]
                )
            );
            assert_eq!(host.state.model().snapshot(), expected.snapshot());
            host.finish(confirmation);
            if let Some(next) = cases.get(index + 1) {
                offered.extend(sent(&step, &format!("{}.rename", next.kind)));
                assert_eq!(offered.len(), 1);
            }
        }
        host.close();
    }
}

#[test]
fn invalid_and_foreign_renames_have_no_native_effect_and_end_settles_accepted_calls() {
    let (before, cases) = records("herdr-rename22");
    let (mut host, initial) = Harness::new();
    let query = sent(&initial, "session.snapshot")[0].0;
    host.line(query, &before);
    host.finish(query);
    let expected = host.state.model().snapshot();
    let node = host.node("pane");
    for (call, name) in [
        (1, String::new()),
        (2, "x".repeat(257)),
        (3, "bad\nlabel".into()),
    ] {
        host.driver
            .rename(call, node, &name, std::convert::identity, &mut host.state);
        let step = host.commit();
        assert_eq!(
            step,
            Step {
                version: expected.version,
                events: vec![],
                effects: vec![],
                completed: vec![Completion {
                    call,
                    version: expected.version,
                    value: Err(Failure {
                        code: "herdr".into(),
                        message: "Invalid Herdr label.".into()
                    })
                }]
            }
        );
        assert_eq!(host.state.model().snapshot(), expected);
    }
    host.driver
        .rename(4, 0, "foreign", std::convert::identity, &mut host.state);
    let step = host.commit();
    assert_eq!(
        step,
        Step {
            version: expected.version,
            events: vec![],
            effects: vec![],
            completed: vec![Completion {
                call: 4,
                version: expected.version,
                value: Err(Failure {
                    code: "expired".into(),
                    message: "This Herdr terminal is no longer available.".into()
                })
            }]
        }
    );
    for case in &cases {
        let node = host.node(&case.kind);
        host.driver.rename(
            case.call,
            node,
            &case.name,
            std::convert::identity,
            &mut host.state,
        );
    }
    host.commit();
    let step = host.event(Event::End);
    let expected = vec![
        Completion {
            call: 41,
            version: step.version,
            value: Err(Failure {
                code: "uncertain".into(),
                message: "The Herdr command could not be confirmed.".into(),
            }),
        },
        Completion {
            call: 42,
            version: step.version,
            value: Err(Failure {
                code: "ended".into(),
                message: "Herdr source ended.".into(),
            }),
        },
        Completion {
            call: 43,
            version: step.version,
            value: Err(Failure {
                code: "ended".into(),
                message: "Herdr source ended.".into(),
            }),
        },
    ];
    assert_eq!(step.completed, expected);
    host.close();
}

#[test]
fn closing_an_answered_snapshot_cannot_fail_the_next_confirmation() {
    for name in ["herdr-rename19", "herdr-rename22"] {
        let (before, cases) = records(name);
        let (mut host, initial) = Harness::new();
        let mut old = sent(&initial, "session.snapshot")[0].0;
        host.line(old, &before);
        let mut offered = Vec::new();
        for case in &cases {
            let node = host.node(&case.kind);
            host.driver.rename(
                case.call,
                node,
                &case.name,
                std::convert::identity,
                &mut host.state,
            );
            offered.extend(sent(&host.commit(), &format!("{}.rename", case.kind)));
        }
        for case in &cases {
            let (token, _) = offered.remove(0);
            let reply = host.line(token, &case.reply);
            let confirmation = sent(&reply, "session.snapshot")[0].0;
            let expected = host.state.model().snapshot();
            let step = host.event(Event::Finished {
                token: old,
                error: Some("socket failed after its complete reply".into()),
            });
            assert_eq!(
                step,
                Step {
                    version: expected.version,
                    events: vec![],
                    effects: vec![],
                    completed: vec![]
                }
            );
            assert_eq!(host.state.model().snapshot(), expected);
            host.finish(token);
            let step = host.line(confirmation, &case.snapshot);
            assert_eq!(
                step.completed,
                vec![Completion {
                    call: case.call,
                    version: step.version,
                    value: Ok(())
                }]
            );
            if let Some(next) = cases.iter().find(|next| next.call == case.call + 1) {
                offered.extend(sent(&step, &format!("{}.rename", next.kind)));
            }
            old = confirmation;
        }
        host.finish(old);
        host.close();
    }
}

#[test]
fn unconfirmed_replies_and_transport_loss_reconcile_before_completing() {
    for name in ["herdr-rename19", "herdr-rename22"] {
        for fault in [
            "id",
            "type",
            "key",
            "label",
            "api",
            "transport",
            "restart-before",
            "restart-after",
        ] {
            let (before, cases) = records(name);
            let case = &cases[0];
            let (mut host, initial) = Harness::new();
            let query = sent(&initial, "session.snapshot")[0].0;
            host.line(query, &before);
            host.finish(query);
            let node = host.node(&case.kind);
            host.driver.rename(
                case.call,
                node,
                &case.name,
                std::convert::identity,
                &mut host.state,
            );
            let token = sent(&host.commit(), "workspace.rename")[0].0;
            let expected = host.state.model().snapshot();
            let reply = String::from_utf8(case.reply.clone()).unwrap();
            let changed = match fault {
                "id" => reply.replace("command:41", "command:99").into_bytes(),
                "type" => reply.replace("workspace_info", "pane_info").into_bytes(),
                "key" => reply
                    .replace("\"workspace_id\":\"w1\"", "\"workspace_id\":\"missing\"")
                    .into_bytes(),
                "label" => reply
                    .replace("workspace renamed", "different label")
                    .into_bytes(),
                "api" => {
                    fixture("herdr-api-error")
                        .into_iter()
                        .find(|r| r.0)
                        .unwrap()
                        .2
                }
                _ => case.reply.clone(),
            };
            let step = match fault {
                "transport" => host.event(Event::Finished {
                    token,
                    error: Some("connection lost after offer".into()),
                }),
                "restart-before" => host.event(Event::Restart),
                _ => host.line(token, &changed),
            };
            assert!(step.completed.is_empty());
            assert_eq!(host.state.model().snapshot(), expected);
            let mut confirmation = sent(&step, "session.snapshot")[0].0;
            if fault == "restart-after" {
                let step = host.event(Event::Restart);
                let ignored = host.line(confirmation, &case.snapshot);
                assert_eq!(
                    ignored,
                    Step {
                        version: expected.version,
                        events: vec![],
                        effects: vec![],
                        completed: vec![]
                    }
                );
                host.finish(confirmation);
                confirmation = sent(&step, "session.snapshot")[0].0;
            }
            if fault == "restart-before" {
                let step = host.line(token, &case.reply);
                assert_eq!(
                    step,
                    Step {
                        version: expected.version,
                        events: vec![],
                        effects: vec![],
                        completed: vec![]
                    }
                );
            }
            if fault != "transport" {
                host.event(Event::Finished {
                    token,
                    error: Some("close after complete reply".into()),
                });
            }
            let step = host.line(confirmation, &case.snapshot);
            let value = if fault == "restart-after" {
                Ok(())
            } else {
                Err(Failure {
                    code: "uncertain".into(),
                    message: "The Herdr command could not be confirmed.".into(),
                })
            };
            assert_eq!(
                step.completed,
                vec![Completion {
                    call: case.call,
                    version: step.version,
                    value
                }],
                "{name} {fault}"
            );
            host.finish(confirmation);
            host.close();
        }
    }
}

#[test]
fn failed_confirmation_keeps_later_calls_queued_until_recovery() {
    for name in ["herdr-rename19", "herdr-rename22"] {
        let (before, cases) = records(name);
        let (mut host, initial) = Harness::new();
        let query = sent(&initial, "session.snapshot")[0].0;
        host.line(query, &before);
        host.finish(query);
        let mut offered = Vec::new();
        for case in &cases[..2] {
            let node = host.node(&case.kind);
            host.driver.rename(
                case.call,
                node,
                &case.name,
                std::convert::identity,
                &mut host.state,
            );
            offered.extend(sent(&host.commit(), &format!("{}.rename", case.kind)));
        }
        let token = offered[0].0;
        let step = host.line(token, &cases[0].reply);
        let confirmation = sent(&step, "session.snapshot")[0].0;
        host.finish(token);
        let expected = host.state.model().snapshot();
        let error = fixture("herdr-api-error")
            .into_iter()
            .find(|r| r.0)
            .unwrap()
            .2;
        let step = host.line(confirmation, &error);
        assert_eq!(host.state.model().snapshot(), expected);
        assert_eq!(
            step.completed,
            vec![Completion {
                call: 41,
                version: expected.version,
                value: Err(Failure {
                    code: "uncertain".into(),
                    message: "The Herdr command could not be confirmed.".into()
                })
            }]
        );
        assert!(sent(&step, "tab.rename").is_empty());
        assert!(sent(&step, "session.snapshot").is_empty());
        host.finish(confirmation);
        let step = host.event(Event::Restart);
        assert!(step.completed.is_empty());
        assert!(sent(&step, "tab.rename").is_empty());
        let recovery = sent(&step, "session.snapshot")[0].0;
        let step = host.line(recovery, &cases[0].snapshot);
        assert!(step.completed.is_empty());
        let (token, bytes) = sent(&step, "tab.rename").remove(0);
        assert_eq!(bytes, cases[1].request);
        host.finish(recovery);
        let step = host.line(token, &cases[1].reply);
        host.finish(token);
        let confirmation = sent(&step, "session.snapshot")[0].0;
        let step = host.line(confirmation, &cases[1].snapshot);
        assert_eq!(
            step.completed,
            vec![Completion {
                call: 42,
                version: step.version,
                value: Ok(())
            }]
        );
        host.finish(confirmation);
        host.close();
    }
}

/// A lost server settles every accepted call as End does, but keeps every herdr id: the last tree stays what the app
/// showed, so a rolled back optimistic change has a tree to come back to.
#[test]
fn a_lost_server_settles_accepted_calls_and_keeps_the_model() {
    let (before, cases) = records("herdr-rename22");
    let (mut host, initial) = Harness::new();
    let query = sent(&initial, "session.snapshot")[0].0;
    host.line(query, &before);
    host.finish(query);
    for case in &cases {
        let node = host.node(&case.kind);
        host.driver.rename(case.call, node, &case.name, std::convert::identity, &mut host.state);
    }
    host.commit();
    let expected = host.state.model().snapshot();
    let step = host.event(Event::Lost);
    let failure = |code: &str, message: &str| Err(Failure { code: code.into(), message: message.into() });
    assert_eq!(
        (step.completed, host.driver.ready(), host.state.model().snapshot().nodes),
        (
            vec![
                Completion { call: 41, version: step.version, value: failure("uncertain", "The Herdr command could not be confirmed.") },
                Completion { call: 42, version: step.version, value: failure("ended", "Herdr source ended.") },
                Completion { call: 43, version: step.version, value: failure("ended", "Herdr source ended.") },
            ],
            false,
            expected.nodes
        )
    );
    host.close();
}
