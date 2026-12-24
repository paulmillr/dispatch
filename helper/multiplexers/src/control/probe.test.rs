use crate::{
    control::probe::{Action, Goal, Probe},
    control::testing::foreground as samples,
};
use helper::{api::Error, wire::body};

fn failure(code: &'static str) -> Error {
    Error {
        code,
        message: String::new(),
    }
}

#[test]
fn control_observes_the_owned_root_group_and_rechecks_before_success() {
    for (root, bytes, members) in samples("native") {
        let mut actions = Vec::new();
        let mut probe = Probe::new(root.pid, None, None, Goal::Control, &mut actions);
        probe.process(Ok(root.clone()), &mut actions);
        probe.foreground(Ok(bytes), &mut actions);
        probe.process(Ok(root.clone()), &mut actions);
        assert_eq!(
            actions,
            vec![
                Action::Process(root.pid),
                Action::Observed(root.clone()),
                Action::Foreground(root.tty),
                Action::Process(root.pid),
                Action::Complete(Ok(members[0].clone()))
            ]
        );
    }
}

#[test]
fn preflight_and_typing_apply_their_distinct_target_policy() {
    for (root, bytes, members) in samples("native") {
        for exclusive in [false, true] {
            for controlled in [false, true] {
                for matches in [vec![], vec![0], vec![0, 0]] {
                    let mut actions = Vec::new();
                    let expected = members[0].clone();
                    let mut probe = Probe::new(
                        root.pid,
                        Some(root.clone()),
                        controlled.then(|| expected.clone()),
                        Goal::Check {
                            process: expected.clone(),
                            exclusive,
                        },
                        &mut actions,
                    );
                    probe.process(Ok(root.clone()), &mut actions);
                    probe.foreground(Ok(bytes.clone()), &mut actions);
                    probe.matched(matches.clone(), &mut actions);
                    let eligible = if matches.is_empty() && controlled {
                        1
                    } else {
                        matches.len()
                    };
                    let result = if eligible != 0 && (!exclusive || eligible == 1) {
                        Ok(expected)
                    } else {
                        Err(failure("agent_changed"))
                    };
                    assert_eq!(
                        actions,
                        vec![
                            Action::Process(root.pid),
                            Action::Foreground(root.tty),
                            Action::Match(members.clone()),
                            Action::Complete(result)
                        ]
                    );
                }
            }
        }
    }
}

#[test]
fn stale_expected_identity_never_authorizes_keys() {
    for (root, bytes, members) in samples("native") {
        let mut stale = vec![members[0].clone(); 3];
        stale[0].start[0] ^= 1;
        stale[1].tty ^= 1;
        stale[2].executable.push("changed");
        for expected in stale {
            let mut actions = Vec::new();
            let mut probe = Probe::new(
                root.pid,
                Some(root.clone()),
                Some(members[0].clone()),
                Goal::Check {
                    process: expected,
                    exclusive: true,
                },
                &mut actions,
            );
            probe.process(Ok(root.clone()), &mut actions);
            probe.foreground(Ok(bytes.clone()), &mut actions);
            probe.matched(vec![], &mut actions);
            assert_eq!(
                actions,
                vec![
                    Action::Process(root.pid),
                    Action::Foreground(root.tty),
                    Action::Match(members.clone()),
                    Action::Complete(Err(failure("agent_changed")))
                ]
            );
        }
    }
}

#[test]
fn root_ownership_is_sticky_and_does_not_confuse_exec_with_pid_reuse() {
    for (root, _, _) in samples("native") {
        for mode in 0..3 {
            for control in [false, true] {
                let mut owner = root.clone();
                match mode {
                    0 => owner.start[0] ^= 1,
                    1 => owner.tty ^= 1,
                    _ => owner.executable.push("before-exec"),
                }
                let mut actions = Vec::new();
                let goal = if control {
                    Goal::Control
                } else {
                    Goal::Check {
                        process: root.clone(),
                        exclusive: false,
                    }
                };
                let mut probe = Probe::new(root.pid, Some(owner), None, goal, &mut actions);
                probe.process(Ok(root.clone()), &mut actions);
                let next = if mode == 2 {
                    Action::Foreground(root.tty)
                } else {
                    Action::Complete(Err(failure(if control {
                        "control_process_unavailable"
                    } else {
                        "agent_changed"
                    })))
                };
                assert_eq!(actions, vec![Action::Process(root.pid), next]);
            }
        }
        let mut actions = Vec::new();
        let mut probe = Probe::new(
            root.pid,
            None,
            None,
            Goal::Check {
                process: root.clone(),
                exclusive: false,
            },
            &mut actions,
        );
        probe.process(Ok(root.clone()), &mut actions);
        assert_eq!(
            actions,
            vec![
                Action::Process(root.pid),
                Action::Complete(Err(failure("agent_changed")))
            ]
        );
    }
}

#[test]
fn native_failures_and_changed_final_foreground_are_not_success() {
    for (root, bytes, _) in samples("native") {
        for stage in 0..3 {
            let mut actions = Vec::new();
            let mut expected = vec![Action::Process(root.pid)];
            let mut probe = Probe::new(
                root.pid,
                Some(root.clone()),
                None,
                Goal::Control,
                &mut actions,
            );
            if stage == 0 {
                probe.process(Err(failure("io_failure")), &mut actions);
            } else {
                probe.process(Ok(root.clone()), &mut actions);
                expected.push(Action::Foreground(root.tty));
                if stage == 1 {
                    probe.foreground(Err(failure("io_failure")), &mut actions);
                } else {
                    probe.foreground(Ok(bytes.clone()), &mut actions);
                    expected.push(Action::Process(root.pid));
                    probe.process(Err(failure("io_failure")), &mut actions);
                }
            }
            expected.push(Action::Complete(Err(failure("io_failure"))));
            assert_eq!(actions, expected);
        }
        let mut actions = Vec::new();
        let mut probe = Probe::new(
            root.pid,
            Some(root.clone()),
            None,
            Goal::Control,
            &mut actions,
        );
        probe.process(Ok(root.clone()), &mut actions);
        probe.foreground(Ok(bytes), &mut actions);
        let mut changed = root.clone();
        changed.foreground = 1;
        probe.process(Ok(changed), &mut actions);
        assert_eq!(
            actions,
            vec![
                Action::Process(root.pid),
                Action::Foreground(root.tty),
                Action::Process(root.pid),
                Action::Complete(Err(failure("control_process_unavailable")))
            ]
        );
    }
}

#[test]
#[should_panic(expected = "process result in a non-process phase")]
fn a_result_for_the_wrong_effect_is_a_host_bug() {
    let (root, _, _) = samples("native").remove(0);
    let mut actions = Vec::new();
    let mut probe = Probe::new(root.pid, None, None, Goal::Control, &mut actions);
    probe.process(Ok(root.clone()), &mut actions);
    probe.process(Ok(root), &mut actions);
}

#[test]
#[should_panic(expected = "harness matched a foreign process")]
fn a_provider_cannot_name_an_unobserved_process() {
    let (root, bytes, members) = samples("native").remove(0);
    let mut actions = Vec::new();
    let mut probe = Probe::new(
        root.pid,
        Some(root.clone()),
        None,
        Goal::Check {
            process: root.clone(),
            exclusive: true,
        },
        &mut actions,
    );
    probe.process(Ok(root), &mut actions);
    probe.foreground(Ok(bytes), &mut actions);
    probe.matched(vec![members.len()], &mut actions);
}

#[test]
fn real_pipeline_has_no_unique_control_process() {
    for (root, bytes, _) in samples("native-group") {
        let mut actions = Vec::new();
        let mut probe = Probe::new(
            root.pid,
            Some(root.clone()),
            None,
            Goal::Control,
            &mut actions,
        );
        probe.process(Ok(root.clone()), &mut actions);
        probe.foreground(Ok(bytes), &mut actions);
        assert_eq!(
            actions,
            vec![
                Action::Process(root.pid),
                Action::Foreground(root.tty),
                Action::Complete(Err(failure("control_process_unavailable")))
            ]
        );
    }
}

#[test]
fn real_pipeline_keeps_each_observed_target_distinct() {
    for (root, bytes, members) in samples("native-group") {
        for exclusive in [false, true] {
            for matches in [vec![], vec![0], vec![1], vec![0, 1]] {
                let mut actions = Vec::new();
                let expected = members[1].clone();
                let mut probe = Probe::new(
                    root.pid,
                    Some(root.clone()),
                    None,
                    Goal::Check {
                        process: expected.clone(),
                        exclusive,
                    },
                    &mut actions,
                );
                probe.process(Ok(root.clone()), &mut actions);
                probe.foreground(Ok(bytes.clone()), &mut actions);
                probe.matched(matches.clone(), &mut actions);
                let result = if matches.contains(&1) && (!exclusive || matches.len() == 1) {
                    Ok(expected)
                } else {
                    Err(failure("agent_changed"))
                };
                assert_eq!(
                    actions,
                    vec![
                        Action::Process(root.pid),
                        Action::Foreground(root.tty),
                        Action::Match(members.clone()),
                        Action::Complete(result)
                    ]
                );
            }
        }
    }
}

#[test]
fn a_partial_foreground_answer_cannot_authorize_a_target() {
    for (root, bytes, _) in samples("native") {
        for (field, code) in [
            ("group", "agent_changed"),
            ("processes", "foreground_missing"),
        ] {
            let mut value = body::decode_plain(&bytes).unwrap();
            let helper::json::Data::Object(fields) = &mut value else {
                panic!("recorded foreground is not an object");
            };
            fields.retain(|(name, _)| *name != field);
            let mut actions = Vec::new();
            let mut probe = Probe::new(
                root.pid,
                Some(root.clone()),
                None,
                Goal::Check {
                    process: root.clone(),
                    exclusive: true,
                },
                &mut actions,
            );
            probe.process(Ok(root.clone()), &mut actions);
            probe.foreground(Ok(body::encode_plain(&value).unwrap()), &mut actions);
            assert_eq!(
                actions,
                vec![
                    Action::Process(root.pid),
                    Action::Foreground(root.tty),
                    Action::Complete(Err(failure(code)))
                ]
            );
        }
    }
}
