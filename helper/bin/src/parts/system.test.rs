use super::*;
use messages::api::{Envelope, EnvelopeResult, SystemCall, SystemCallParams, SystemAnswerParams, SystemEventParams, SystemFailureParams, SystemFinishParams, SystemMadeParams, SystemOpenParams, SystemRowsParams, SystemSeedParams};

/// A journal's rows and the app's own I/O (system.call) as the app sends them, one call each: every one reads and is
/// answered at once, in order (serve's recorder keeps the calls); system.rows and system.values are a replay's own; a
/// row that does not read is said so.
#[test]
fn every_journal_row_is_answered_as_it_comes() {
    // Values as the journal stores them (the app's value encoding); this part never reads inside.
    let value = |bytes: &[u8]| bytes.to_vec();
    let rows = [
        (commands::SystemSeed::ID, SystemSeedParams { seed: "1B4E28BA-2FA1-11D2-883F-0016D3CCA427".into() }.encoded()),
        (commands::SystemOpen::ID, SystemOpenParams { ticket: 1, kind: "open.observe.file.exists".into(), input: value(b"/tmp/x"), poll: false }.encoded()),
        (commands::SystemAnswer::ID, SystemAnswerParams { ticket: 1, value: value(&[0]) }.encoded()),
        (commands::SystemOpen::ID, SystemOpenParams { ticket: 2, kind: "open.pty".into(), input: value(&[7, 80]), poll: false }.encoded()),
        (commands::SystemOutput::ID, SystemEventParams { ticket: 2, kind: "out.input".into(), value: value(b"ls\r") }.encoded()),
        (commands::SystemInput::ID, SystemEventParams { ticket: 2, kind: "in.exit".into(), value: value(&[1]) }.encoded()),
        (commands::SystemFailure::ID, SystemFailureParams { ticket: 3, failure: value(b"gone") }.encoded()),
        (commands::SystemMade::ID, SystemMadeParams { ids: value(&[2]) }.encoded()),
        (commands::SystemFinish::ID, SystemFinishParams {}.encoded()),
        (commands::SystemCall::ID, SystemCallParams { kind: "file".into(), input: value(b"/tmp/x"), output: Some(value(b"x")), failure: None, at: None, value: None, result: None, error: None, operation: None }.encoded()),
        (commands::SystemRows::ID, SystemRowsParams {}.encoded()),
        (commands::SystemValues::ID, SystemRowsParams {}.encoded()),
        (commands::SystemOpen::ID, vec![0xff]),
    ];
    let (mut part, mut out) = (System, Out::default());
    for (call, (command, params)) in rows.iter().enumerate() { part.call(call as u64, *command, params, 0, &mut out); }
    let outcome = |call: usize| match call {
        9 => Outcome::Ok(SystemCall::default().encoded()),
        10 | 11 => Outcome::Unsupported,
        12 => Outcome::Error("system params do not read".into()),
        _ => Outcome::Ok(Vec::new()),
    };
    let expected: Vec<Envelope> = (0..rows.len()).map(|call| Envelope::Result(EnvelopeResult { route: 0, call: call as u64, outcome: outcome(call) })).collect();
    assert_eq!(out.envelopes, expected);
}
