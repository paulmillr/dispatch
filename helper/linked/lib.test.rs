use super::*;
use helper::surface::{dispatch_helper_close, dispatch_helper_send};
use messages::api::{Call, Envelope, EnvelopeCall, EnvelopeResult, Outcome, SshHostParams, SystemFinishParams, SystemCall, SystemCallParams, SystemKind, SystemNode, SystemRowsParams, SystemValue, SystemValues, commands};
use std::sync::mpsc::{self, Sender};

extern "C" fn receive(context: *mut c_void, bytes: *const u8, count: usize) {
    // SAFETY: `run` owns this sender until close has joined every callback thread.
    let sender = unsafe { &*(context as *const Sender<Option<Vec<u8>>>) };
    // SAFETY: the entry lends exactly `count` readable bytes for this callback.
    let _ = sender.send((!bytes.is_null()).then(|| unsafe { std::slice::from_raw_parts(bytes, count) }.to_vec()));
}

/// The app's side of one helper start on the entry `open` makes: `calls` sent one after another, each answer awaited
/// (until the helper's end); the answers, whether the helper ended by itself before the app closed it, and how the entry
/// ended (dispatch_helper_close's status and message).
fn run(open: impl FnOnce(extern "C" fn(*mut c_void, *const u8, usize), *mut c_void) -> *mut Entry, calls: &[EnvelopeCall]) -> (Vec<Envelope>, bool, i32, String) {
    let (sender, received) = mpsc::channel::<Option<Vec<u8>>>();
    let mut sender = Box::new(sender);
    let entry = open(receive, (&mut *sender as *mut Sender<Option<Vec<u8>>>).cast());
    assert!(!entry.is_null());
    let (mut buffer, mut answers, mut ended) = (Vec::new(), Vec::new(), false);
    for call in calls {
        if ended { break }
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Call(call.clone()).write(out));
        // SAFETY: the entry is open; `bytes` lives for the call.
        if unsafe { dispatch_helper_send(entry, bytes.as_ptr(), bytes.len()) } != 0 { break }
        for _ in 0.. {
            let chunk = match received.recv_timeout(std::time::Duration::from_secs(10)) {
                Ok(Some(chunk)) => chunk,
                Ok(None) => { ended = true; break }
                Err(_) => break,
            };
            buffer.extend(chunk);
            answers.extend(replay::peer::Peer::envelopes(&mut buffer).unwrap().into_iter().filter(|e| matches!(e, Envelope::Result(_))));
            if answers.iter().any(|e| matches!(e, Envelope::Result(r) if r.call == call.call)) { break }
        }
    }
    let mut message = [0 as c_char; 256];
    // SAFETY: open, closed once, no send running; `message` has its room.
    let status = unsafe { dispatch_helper_close(entry, message.as_mut_ptr(), message.len()) };
    // SAFETY: close wrote a NUL-terminated message when it failed.
    let why = if status == 0 { String::new() } else { unsafe { std::ffi::CStr::from_ptr(message.as_ptr()) }.to_string_lossy().into_owned() };
    (answers, ended, status, why)
}

fn call<C: Call>(call: u64, params: Vec<u8>) -> EnvelopeCall { EnvelopeCall { route: 0, call, part: C::PART, command: C::ID, params } }

fn number(number: u64) -> SystemValue { SystemValue { nodes: vec![SystemNode { kind: SystemKind::UNSIGNED, number: Some(number), ..Default::default() }] } }

/// An app I/O row as AppReplay sends it: recording, its kind, what it asked and what came back (`result`); replaying, its
/// kind, what it asks and its place in that kind and input's stream (`at`).
fn row(call: u64, kind: &str, result: Option<u64>, at: Option<u64>) -> EnvelopeCall {
    let params = SystemCallParams { kind: kind.into(), value: Some(number(0)), result: result.map(number), at, ..Default::default() };
    self::call::<commands::SystemCall>(call, params.encoded())
}

/// The phone's case as the Mac's (spec "Replays"; the Mac: the helper process recording, replay-peer replaying): a case
/// the app records through the linked helper (dispatch_helper_open with its pattern) replays through the linked peer
/// (dispatch_replay_open): the same calls get the same answers and the entry ends well; a call the recording never had is
/// not answered as recorded, and an entry that leaves the recording fails with where it did.
#[test]
fn a_case_recorded_through_the_linked_helper_replays_through_its_peer() {
    use std::os::unix::ffi::OsStrExt;
    let case = std::env::temp_dir().join(format!("linked-case-{}", std::process::id()));
    std::fs::create_dir(&case).unwrap();
    let pattern = std::ffi::CString::new(case.join("helper-%p.rpl.zst").as_os_str().as_bytes()).unwrap();
    let folder = std::ffi::CString::new(case.as_os_str().as_bytes()).unwrap();
    // Recording (AppReplay): its start's number, a value it made, a helper call, one of its I/O operations, and its close
    // (the app's last call before it closes the entry: Dispatch/Helper/Helper.swift `system.close`).
    let host = call::<commands::SshHost>(3, SshHostParams {}.encoded());
    let close = call::<commands::SystemClose>(5, SystemFinishParams::default().encoded());
    let recording = [row(1, "value.start", Some(0), None), row(2, "value.seed", Some(5), None), host.clone(), row(4, "observe.clock", Some(7), None), close.clone()];
    // SAFETY: NUL-terminated pattern and folder, alive for the opens.
    let (recorded, ended, status, why) = run(|r, c| unsafe { dispatch_helper_open(r, c, pattern.as_ptr()) }, &recording);
    assert_eq!((recorded.len(), ended, status, why), (5, false, 0, String::new()));
    // Replaying: the values made, asked up front; the helper call; the operation, answered as recorded.
    let values = call::<commands::SystemValues>(1, SystemRowsParams {}.encoded());
    let replaying = [values.clone(), host.clone(), row(4, "observe.clock", None, Some(0)), close.clone()];
    let (replayed, ended, status, why) = run(|r, c| unsafe { dispatch_replay_open(r, c, folder.as_ptr(), 0) }, &replaying);
    let answer = |call, bytes| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(bytes) });
    // The values it made and its other I/O, in the recording's order (the app checks their counts at its finish).
    let made = SystemValues { kinds: vec!["value.start".into(), "value.seed".into(), "observe.clock".into()], inputs: vec![number(0).encoded(); 3],
        outputs: vec![number(0).encoded(), number(5).encoded(), number(7).encoded()] };
    let expected = vec![answer(1, made.encoded()), recorded[2].clone(), answer(4, SystemCall { result: Some(number(7)), ..Default::default() }.encoded()), recorded[4].clone()];
    assert_eq!((replayed, ended, status, why), (expected, false, 0, String::new()));
    // A call the recording never had is answered as a helper that did not answer it; requests the app never sent end with
    // the link (upstream AppReplay), but an entry closed without the recording's system.close fails the case there, its
    // message saying where (dispatch_helper_close's status and message: the app's failure).
    let other = [values, call::<commands::SshOpen>(9, messages::api::SshOpenParams::default().encoded())];
    let (answers, ended, status, why) = run(|r, c| unsafe { dispatch_replay_open(r, c, folder.as_ptr(), 0) }, &other);
    let unrecorded = Envelope::Result(EnvelopeResult { route: 0, call: 9, outcome: Outcome::Error("unavailable: Not in the recording: the helper did not answer this request.".into()) });
    assert_eq!(answers.last(), Some(&unrecorded));
    // Where it left the recording, without the record's clock (when it was recorded).
    let why = why.split_once(" (").and_then(|(record, rest)| Some(record.to_string() + rest.split_once(" ns)")?.1)).unwrap_or(why);
    assert_eq!((ended, status, why.as_str()), (false, -1, "record 9: expected call system.close Some(System(Close(SystemFinishParams))), got close"));
    std::fs::remove_dir_all(case).unwrap();
}
