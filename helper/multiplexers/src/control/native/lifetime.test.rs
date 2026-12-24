use super::*;

#[test]
fn an_idle_live_port_is_not_a_retired_resource() {
    let (root, _, _) = native("native").remove(0);
    let mut test = Test::new(&root);
    assert!(!test.port.settled());
    let bytes = writes()[0].1.clone();
    let length = bytes.len();
    test.step(Event::Input { call: 91, bytes }, vec![], vec![]);
    let token = test.step(
        Event::Ready,
        vec![Request::Write {
            length,
            process: None,
        }],
        vec![],
    );
    test.result(
        token,
        Output::Written(Progress::Written(length)),
        vec![],
        vec![(91, Reply::Unit(Ok(())))],
    );
    assert!(!test.port.settled());
    test.step(Event::End(failure("expired")), vec![], vec![]);
    assert!(test.port.settled());
}

#[test]
fn retired_queries_never_issue_another_job_or_change_another_resource() {
    let (root, group, members) = native("native").remove(0);
    for phase in 0..3 {
        let mut test = Test::new(&root);
        let mut token = test.step(Event::Control(1), vec![Request::Process(root.pid)], vec![]);
        let mut output = Output::Process(Ok(root.clone()));
        if phase >= 1 {
            token = test.result(token, output, vec![Request::Foreground(root.tty)], vec![]);
            output = Output::Foreground(Ok(group.clone()));
        }
        if phase >= 2 {
            token = test.result(token, output, vec![Request::Process(root.pid)], vec![]);
            output = Output::Process(Ok(root.clone()));
        }
        test.step(
            Event::End(failure("expired")),
            vec![],
            vec![(1, Reply::Process(Err(failure("expired"))))],
        );
        assert!(!test.port.settled());
        let mut next = Port::new(12, root.pid, Some(root.tty), 32);
        next.advance(
            Event::Input {
                call: 2,
                bytes: writes()[0].1.clone(),
            },
            &mut test.state,
        );
        assert_eq!(
            test.state.commit(),
            Step {
                version: test.tree.version,
                events: vec![],
                effects: vec![],
                completed: vec![],
            }
        );
        test.result(token, output, vec![], vec![]);
        assert!(test.port.settled());
        next.advance(Event::Control(3), &mut test.state);
        test.serial += 1;
        assert_eq!(
            test.state.commit(),
            Step {
                version: test.tree.version,
                events: vec![],
                effects: vec![Effect {
                    token: test.serial,
                    value: Host {
                        resource: 12,
                        request: Request::Process(root.pid)
                    }
                }],
                completed: vec![]
            }
        );
        assert!(next.writable());
        assert_eq!(members[0], root);
    }
}

#[test]
fn retired_typing_checks_cannot_emit_a_late_write() {
    let (root, group, members) = native("native").remove(0);
    for phase in 0..3 {
        let mut test = Test::new(&root);
        test.control(&root, &group, &members[0]);
        test.step(
            Event::Keys {
                call: 2,
                process: root.clone(),
                input: vec![Input::Raw(writes()[0].1.clone())],
            },
            vec![],
            vec![],
        );
        test.step(
            Event::Input {
                call: 3,
                bytes: writes()[0].1.clone(),
            },
            vec![],
            vec![],
        );
        let mut token = test.step(Event::Ready, vec![Request::Process(root.pid)], vec![]);
        let mut output = Output::Process(Ok(root.clone()));
        if phase >= 1 {
            token = test.result(token, output, vec![Request::Foreground(root.tty)], vec![]);
            output = Output::Foreground(Ok(group.clone()));
        }
        if phase >= 2 {
            token = test.result(token, output, vec![Request::Match(members.clone())], vec![]);
            output = Output::Matched(vec![]);
        }
        test.step(
            Event::End(failure("expired")),
            vec![],
            vec![
                (2, Reply::Unit(Err(failure("expired")))),
                (3, Reply::Unit(Err(failure("expired")))),
            ],
        );
        assert!(!test.port.settled());
        test.result(token, output, vec![], vec![]);
        assert_eq!((test.port.writable(), test.port.settled()), (false, true));
    }
}

#[test]
fn current_root_ownership_also_fences_queries_started_before_it_was_learned() {
    let (root, group, members) = native("native").remove(0);
    let mut test = Test::new(&root);
    let first = test.step(Event::Control(1), vec![Request::Process(root.pid)], vec![]);
    let second = test.step(Event::Control(2), vec![Request::Process(root.pid)], vec![]);
    let first = test.result(
        first,
        Output::Process(Ok(root.clone())),
        vec![Request::Foreground(root.tty)],
        vec![],
    );
    let mut changed = root.clone();
    changed.start[0] ^= 1;
    test.result(
        second,
        Output::Process(Ok(changed)),
        vec![],
        vec![(
            2,
            Reply::Process(Err(failure("control_process_unavailable"))),
        )],
    );
    let first = test.result(
        first,
        Output::Foreground(Ok(group)),
        vec![Request::Process(root.pid)],
        vec![],
    );
    test.result(
        first,
        Output::Process(Ok(root.clone())),
        vec![],
        vec![(1, Reply::Process(Ok(members[0].clone())))],
    );
    let mut test = Test::new(&root);
    test.port = Port::new(11, root.pid, Some(root.tty ^ 1), 32);
    let token = test.step(Event::Control(1), vec![Request::Process(root.pid)], vec![]);
    test.result(
        token,
        Output::Process(Ok(root)),
        vec![],
        vec![(
            1,
            Reply::Process(Err(failure("control_process_unavailable"))),
        )],
    );
}

#[test]
#[should_panic(expected = "unknown native effect token")]
fn duplicate_effect_results_are_not_reinterpreted() {
    let (root, _, _) = native("native").remove(0);
    let mut test = Test::new(&root);
    let token = test.step(Event::Control(1), vec![Request::Process(root.pid)], vec![]);
    test.result(
        token,
        Output::Process(Ok(root.clone())),
        vec![Request::Foreground(root.tty)],
        vec![],
    );
    test.port.advance(
        Event::Result {
            token,
            output: Output::Process(Ok(root)),
        },
        &mut test.state,
    );
}

#[test]
#[should_panic(expected = "native host result has the wrong kind")]
fn retirement_does_not_hide_a_wrong_result_kind() {
    let (root, _, _) = native("native").remove(0);
    let mut test = Test::new(&root);
    let token = test.step(Event::Control(1), vec![Request::Process(root.pid)], vec![]);
    test.step(
        Event::End(failure("expired")),
        vec![],
        vec![(1, Reply::Process(Err(failure("expired"))))],
    );
    test.port.advance(
        Event::Result {
            token,
            output: Output::Matched(vec![]),
        },
        &mut test.state,
    );
}
