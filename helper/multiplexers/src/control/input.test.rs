use crate::{
    control::input::{Action, Input, Progress},
    control::testing::writes,
    testing::fixture,
};
use helper::{
    api::{Error, Input as Intent, Key, Process},
    wire::body,
};

fn process() -> Process {
    let (_, _, bytes) = fixture("native-processes").remove(0);
    Process::read(&body::decode_plain(&bytes).unwrap()).unwrap()
}

fn failure(code: &'static str) -> Error {
    Error {
        code,
        message: String::new(),
    }
}
fn done(call: u64, result: Result<(), Error>) -> Action {
    Action::Complete { call, result }
}

#[test]
fn checked_write_refusal_preserves_later_user_input_and_known_prefix() {
    let bytes = writes()[0].1.clone();
    for count in 0..bytes.len() {
        let mut input = Input::new(bytes.len() * 2);
        let mut actual = Vec::new();
        input.keys(1, process(), &[Intent::Raw(bytes.clone())], &mut actual);
        input.input(2, bytes.clone(), &mut actual);
        input.ready(&mut actual);
        input.verified(Ok(()), &mut actual);
        let mut expected = vec![Action::Verify(process()), Action::Write(bytes.len())];
        if count != 0 {
            input.written(Progress::Written(count), &mut actual);
            input.ready(&mut actual);
            input.verified(Ok(()), &mut actual);
            expected.extend([
                Action::Verify(process()),
                Action::Write(bytes.len() - count),
            ]);
        }
        input.written(Progress::Refused(failure("agent_changed")), &mut actual);
        expected.push(done(
            1,
            Err(if count == 0 {
                failure("agent_changed")
            } else {
                Error {
                    code: "uncertain",
                    message: "agent_changed".into(),
                }
            }),
        ));
        input.ready(&mut actual);
        expected.push(Action::Write(bytes.len()));
        assert_eq!(input.data(), bytes);
        input.written(Progress::Written(bytes.len()), &mut actual);
        expected.push(done(2, Ok(())));
        assert_eq!(
            (actual, input.retained(), input.writable(), input.settled()),
            (expected, 0, false, true)
        );
    }
}

#[test]
#[should_panic(expected = "guard refusal for ordinary input")]
fn user_input_cannot_receive_a_guard_refusal() {
    let mut input = Input::new(32);
    let mut actual = Vec::new();
    input.input(1, writes()[0].1.clone(), &mut actual);
    input.ready(&mut actual);
    input.written(Progress::Refused(failure("agent_changed")), &mut actual);
}

#[test]
fn real_native_writes_preserve_intents_bytes_credit_and_results() {
    let records = writes();
    let bytes: Vec<_> = records
        .iter()
        .flat_map(|(_, bytes)| bytes)
        .copied()
        .collect();
    let mut input = Input::new(bytes.len());
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    input.input(1, records[0].1.clone(), &mut actual);
    input.keys(
        2,
        process(),
        &[Intent::Paste("paste".into()), Intent::Key(Key::Enter)],
        &mut actual,
    );
    input.input(
        3,
        records[3..]
            .iter()
            .flat_map(|(_, bytes)| bytes)
            .copied()
            .collect(),
        &mut actual,
    );
    let mut output = Vec::new();
    for (index, (wanted, bytes)) in records.iter().enumerate() {
        input.ready(&mut actual);
        if (1..=2).contains(&index) {
            expected.push(Action::Verify(process()));
            input.verified(Ok(()), &mut actual);
        }
        expected.push(Action::Write(*wanted));
        assert_eq!(input.data().len(), *wanted);
        output.extend_from_slice(&input.data()[..bytes.len()]);
        assert_eq!(&input.data()[..bytes.len()], bytes);
        input.written(Progress::Written(bytes.len()), &mut actual);
        if let Some(call) = match index {
            0 => Some(1),
            2 => Some(2),
            n if n + 1 == records.len() => Some(3),
            _ => None,
        } {
            expected.push(done(call, Ok(())));
        }
    }
    assert_eq!(
        (
            actual,
            output,
            input.retained(),
            input.writable(),
            input.settled()
        ),
        (expected, bytes, 0, false, true)
    );
}

#[test]
fn guarded_empty_input_keeps_its_place_and_checks_without_typing() {
    let records = writes();
    for result in [Ok(()), Err(failure("agent_changed"))] {
        let mut input = Input::new(records[0].1.len() + records[2].1.len());
        let mut actual = Vec::new();
        input.input(1, records[0].1.clone(), &mut actual);
        input.keys(2, process(), &[Intent::Raw(Vec::new())], &mut actual);
        input.input(3, records[2].1.clone(), &mut actual);
        input.keys(4, process(), &[], &mut actual);
        input.ready(&mut actual);
        input.ready(&mut actual); // Readiness can repeat while an effect is outstanding.
        input.written(Progress::Written(records[0].1.len()), &mut actual);
        input.ready(&mut actual);
        input.verified(result.clone(), &mut actual);
        input.ready(&mut actual);
        input.written(Progress::Written(records[2].1.len()), &mut actual);
        assert_eq!(
            actual,
            vec![
                done(4, Err(failure("agent_changed"))),
                Action::Write(9),
                done(1, Ok(())),
                Action::Verify(process()),
                done(2, result),
                Action::Write(1),
                done(3, Ok(()))
            ]
        );
        assert_eq!(
            (input.retained(), input.writable(), input.settled()),
            (0, false, true)
        );
    }
}

#[test]
fn close_waits_for_the_actual_outstanding_write_result() {
    let records = writes();
    for count in 0..=records[0].1.len() {
        let mut input = Input::new(32);
        let mut actual = Vec::new();
        input.input(1, records[0].1.clone(), &mut actual);
        input.input(2, records[2].1.clone(), &mut actual);
        input.ready(&mut actual);
        input.close(failure("expired"), &mut actual);
        assert_eq!(
            (&actual, input.settled(), input.data()),
            (&vec![Action::Write(9)], false, records[0].1.as_slice())
        );
        input.written(
            if count == 0 {
                Progress::Blocked
            } else {
                Progress::Written(count)
            },
            &mut actual,
        );
        let result = if count == 9 {
            Ok(())
        } else if count == 0 {
            Err(failure("expired"))
        } else {
            Err(Error {
                code: "uncertain",
                message: "expired".into(),
            })
        };
        assert_eq!(
            actual,
            vec![
                Action::Write(9),
                done(1, result),
                done(2, Err(failure("expired")))
            ]
        );
        assert_eq!(
            (input.retained(), input.writable(), input.settled()),
            (0, false, true)
        );
    }
}

#[test]
fn close_during_verification_never_emits_a_late_write() {
    let mut input = Input::new(32);
    let mut actual = Vec::new();
    input.keys(
        1,
        process(),
        &[Intent::Raw(writes()[0].1.clone())],
        &mut actual,
    );
    input.ready(&mut actual);
    input.close(failure("expired"), &mut actual);
    input.verified(Ok(()), &mut actual);
    input.ready(&mut actual);
    input.input(2, writes()[0].1.clone(), &mut actual);
    assert_eq!(
        actual,
        vec![
            Action::Verify(process()),
            done(1, Err(failure("expired"))),
            done(2, Err(failure("expired")))
        ]
    );
    assert_eq!(
        (input.retained(), input.writable(), input.settled()),
        (0, false, true)
    );
}

#[test]
fn every_known_prefix_and_remote_uncertainty_is_preserved() {
    let records = writes();
    for count in 0..records[0].1.len() {
        let mut input = Input::new(32);
        let mut actual = Vec::new();
        input.input(1, records[0].1.clone(), &mut actual);
        input.input(2, records[2].1.clone(), &mut actual);
        input.ready(&mut actual);
        if count > 0 {
            input.written(Progress::Written(count), &mut actual);
            input.ready(&mut actual);
        }
        input.written(Progress::Failed(failure("io_failure")), &mut actual);
        let result = if count == 0 {
            failure("io_failure")
        } else {
            Error {
                code: "uncertain",
                message: "io_failure".into(),
            }
        };
        let mut expected = vec![Action::Write(9)];
        if count > 0 {
            expected.push(Action::Write(9 - count));
        }
        expected.extend([done(1, Err(result)), done(2, Err(failure("io_failure")))]);
        assert_eq!(
            (actual, input.retained(), input.writable()),
            (expected, 0, false)
        );
    }
    let mut input = Input::new(32);
    let mut actual = Vec::new();
    input.input(1, records[0].1.clone(), &mut actual);
    input.ready(&mut actual);
    input.written(Progress::Failed(failure("uncertain")), &mut actual);
    assert_eq!(
        actual,
        vec![Action::Write(9), done(1, Err(failure("uncertain")))]
    );
}

#[test]
fn blocked_and_refused_guarded_input_keep_following_user_input() {
    let records = writes();
    let mut input = Input::new(32);
    let mut actual = Vec::new();
    input.keys(1, process(), &[Intent::Paste("paste".into())], &mut actual);
    input.input(2, records[0].1.clone(), &mut actual);
    input.ready(&mut actual);
    input.verified(Ok(()), &mut actual);
    input.written(Progress::Blocked, &mut actual);
    input.ready(&mut actual);
    input.verified(Ok(()), &mut actual);
    input.written(Progress::Written(5), &mut actual);
    input.ready(&mut actual);
    input.verified(Err(failure("agent_changed")), &mut actual);
    input.ready(&mut actual);
    assert_eq!(input.data(), records[0].1);
    input.written(Progress::Written(9), &mut actual);
    assert_eq!(
        actual,
        vec![
            Action::Verify(process()),
            Action::Write(17),
            Action::Verify(process()),
            Action::Write(17),
            Action::Verify(process()),
            done(
                1,
                Err(Error {
                    code: "uncertain",
                    message: "agent_changed".into()
                })
            ),
            Action::Write(9),
            done(2, Ok(()))
        ]
    );
    assert_eq!(
        (input.retained(), input.writable(), input.settled()),
        (0, false, true)
    );
}

#[test]
fn budget_and_empty_ordinary_input_are_independent_of_readiness() {
    let records = writes();
    let mut input = Input::new(9);
    let mut actual = Vec::new();
    input.input(1, records[0].1.clone(), &mut actual);
    input.input(2, records[2].1.clone(), &mut actual);
    input.input(3, Vec::new(), &mut actual);
    input.ready(&mut actual);
    input.written(Progress::Written(9), &mut actual);
    assert_eq!(
        actual,
        vec![
            done(2, Err(failure("input_unavailable"))),
            done(3, Ok(())),
            Action::Write(9),
            done(1, Ok(()))
        ]
    );
    assert_eq!(
        (input.retained(), input.writable(), input.settled()),
        (0, false, true)
    );
}
