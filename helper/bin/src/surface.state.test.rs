use super::*;
use messages::api::{self, notify};
use std::io::Write;

fn state(object: u32, version: u64) -> Notify { Notify::Pty(notify::Pty::State(api::PtyUpdate { object, version, ..Default::default() })) }
fn on(route: u64, notify: Notify) -> Envelope { Out::notice(route, &notify) }
fn frame(envelope: &Envelope) -> Vec<u8> { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| envelope.write(out)); bytes }
fn beat(bytes: u64) -> Envelope { on(0, Notify::Ssh(notify::Ssh::Received(api::SshReceived { bytes }))) }

/// Spec mosh.md:345-349 and :9-16: keys, then commands (a result still waits for an earlier event, upstream's fence),
/// notifications (pty.event, :29), whole states, files (pty.history, :47). An object's state waits while its last one
/// is unprocessed (`flying`), the newest taking the waiting one's place; other objects' states pass it (:24), nothing
/// else of its route and part does (a gone does not say whose stream it ends). A state pushed after its object's gone
/// never takes the place of one before it (an object reopened under its id).
#[test]
fn a_state_waits_for_its_objects_last_one_and_goes_as_the_newest() {
    let event = on(0, Notify::Pty(notify::Pty::Event(api::PtyEvent { object: Some(1), position: 1, ..Default::default() })));
    let history = on(0, Notify::Pty(notify::Pty::History(api::PtyHistoryUpdate { object: 3, version: 1, ..Default::default() })));
    let gone = |object| on(0, Notify::Pty(notify::Pty::Gone(api::StateGone { object, version: 1 })));
    let result = Envelope::Result(api::EnvelopeResult { route: 0, call: 7, outcome: Outcome::Ok(Vec::new()) });
    let key = Envelope::Call(api::EnvelopeCall { route: 0, call: 8, part: commands::PtySend::PART, command: commands::PtySend::ID, params: vec![1] });
    let mut queue = Queue::default();
    for e in [on(0, state(1, 1)), history.clone(), on(0, state(2, 1)), event.clone(), result.clone(), on(0, state(1, 2)), key.clone(), on(0, state(1, 3)), on(5, state(1, 1)), gone(4)] { queue.push(e); }
    queue.flying.insert(stream(&on(0, state(1, 1))).unwrap());
    let first: Vec<_> = std::iter::from_fn(|| queue.pop(Class::Keys, Class::Files)).collect();
    queue.flying.clear();
    let rest: Vec<_> = std::iter::from_fn(|| queue.pop(Class::Keys, Class::Files)).collect();
    let reopened = [on(0, state(6, 1)), gone(6), on(0, state(6, 2))];
    for e in &reopened { queue.push(e.clone()); }
    let again: Vec<_> = std::iter::from_fn(|| queue.pop(Class::Keys, Class::Files)).collect();
    assert_eq!((first, rest, again), (vec![key, event, result, on(0, state(2, 1)), on(5, state(1, 1)), history], vec![on(0, state(1, 3)), gone(4)], reopened.to_vec()));
}

/// Spec :399 and the user's "no screen N+1 while N isn't processed": a link whose peer says what it took (its first
/// heartbeat opts in) sends an object's next state only once the peer took the last one, then the newest; before any
/// heartbeat a link sends as it always did.
#[test]
fn a_link_heard_from_sends_an_objects_next_state_once_its_last_one_was_taken() {
    let (mut app, helper) = UnixStream::pair().unwrap();
    app.set_nonblocking(true).unwrap();
    let mut pipe = pipe(helper).unwrap();
    let ready = vec![(true, false); pipe.descriptors().len()];
    let (mut taken, mut buffer) = (0, Vec::new());
    // What the app reads now, then its heartbeat: all it took.
    let mut read = |app: &mut UnixStream| -> Vec<Envelope> {
        let mut chunk = [0; 1 << 16];
        for _ in 0.. {
            match app.read(&mut chunk) { Ok(n) if n > 0 => { taken += n as u64; buffer.extend_from_slice(&chunk[..n]) }, _ => break }
        }
        app.write_all(&frame(&beat(taken))).unwrap();
        envelopes(&mut buffer).unwrap().into_iter().filter(|e| !matches!(e, Envelope::Notify(n) if (n.part, n.notify) == RECEIVED)).collect()
    };
    for version in [1, 2] { pipe.send(0, vec![on(0, state(9, version))]).unwrap(); }
    let unheard = read(&mut app);
    pipe.receive(1, &ready).unwrap();
    pipe.send(1, vec![on(0, state(1, 1))]).unwrap();
    pipe.send(1, vec![on(0, state(1, 2)), on(0, state(1, 3)), on(0, state(2, 1))]).unwrap();
    let first = read(&mut app);
    pipe.receive(2, &ready).unwrap();
    let rest = read(&mut app);
    assert_eq!((unheard, first, rest), (vec![on(0, state(9, 1)), on(0, state(9, 2))], vec![on(0, state(1, 1)), on(0, state(2, 1))], vec![on(0, state(1, 3))]));
}

/// An `Out` no link filled (a part's own reply, a test's) has every stream open: its states are made by construction.
/// One its link filled is closed only for the objects whose last state the receiver has not taken.
#[test]
fn a_stream_is_open_unless_its_link_says_its_last_state_is_untaken() {
    let mut out = Out::default();
    let opens = |out: &Out| [out.open(0, &state(1, 0)), out.open(0, &state(2, 0)), out.open(5, &state(1, 0))];
    let before = opens(&out);
    out.busy.insert(stream(&on(0, state(1, 9))).unwrap());
    assert_eq!((before, opens(&out)), ([true; 3], [false, true, true]));
}

fn history(object: u32, start: u64) -> Notify {
    let range = api::PtyHistoryRange { start, end: start + 1 };
    Notify::Pty(notify::Pty::History(api::PtyHistoryUpdate { object, version: 1, history: api::PtyHistory { range, ..Default::default() } }))
}

/// Spec :399 (rows go once) and :47 (scrollback after the main view): a view's history is its object's stream like its
/// states (a part makes the next one only once its link took the last), but each one is kept: a second one of an object
/// waits behind the first, never in its place; another object's passes it.
#[test]
fn a_views_history_waits_for_its_last_one_and_is_never_replaced() {
    let mut queue = Queue::default();
    for e in [on(0, history(1, 0)), on(0, history(1, 1)), on(0, history(2, 0))] { queue.push(e); }
    let busy = queue.busy();
    let opens = [open(&busy, 0, &history(1, 2)), open(&busy, 0, &history(3, 0))];
    let (first, stream, _) = queue.next(Class::Files, Class::Files).unwrap();
    queue.flying.extend(stream);
    let held: Vec<_> = std::iter::from_fn(|| queue.pop(Class::Files, Class::Files)).collect();
    queue.flying.clear();
    let rest: Vec<_> = std::iter::from_fn(|| queue.pop(Class::Files, Class::Files)).collect();
    assert_eq!((opens, first, held, rest), ([false, true], on(0, history(1, 0)), vec![on(0, history(2, 0))], vec![on(0, history(1, 1))]));
}

fn event(object: Option<u32>, position: u64, what: api::PtyHappened) -> Envelope { on(0, Notify::Pty(notify::Pty::Event(api::PtyEvent { object, position, what }))) }
fn copy(text: &str) -> api::PtyHappened { api::PtyHappened::Copy(api::PtyHappenedCopy { location: 0, contents: vec![api::PtyData { data: text.into(), mime: "text/plain".into() }] }) }
fn ended(code: i32) -> api::PtyHappened { api::PtyHappened::Step(api::PtyStep::End(api::PtyStepEnd { code: Some(code), error: String::new() })) }

/// Spec mosh.md:33-34 and :39: a once-notification lives its kind's lifetime (the protocol's `limit`: a copy 10 s, a
/// shell step 60 s) from when its link took it, and is dropped (counted) past it; while it waits, a newer one of its
/// pane and kind takes its place; other kinds and other panes keep theirs; a state has no lifetime.
#[test]
fn a_once_notification_goes_within_its_lifetime_as_the_newest_of_its_kind() {
    let mut queue = Queue::default();
    let pushed = [(0, event(Some(1), 1, copy("a"))), (0, event(Some(1), 2, ended(0))), (0, event(Some(2), 3, copy("b"))),
        (0, on(0, state(1, 1))), (1_000, event(Some(1), 4, copy("c"))), (1_000, event(None, 0, copy("d")))];
    for (now, e) in pushed { queue.now = now; queue.push(e); }
    queue.now = 10_500;
    let got: Vec<_> = std::iter::from_fn(|| queue.pop(Class::Keys, Class::Files)).collect();
    assert_eq!((got, queue.expired), (vec![event(Some(1), 4, copy("c")), event(Some(1), 2, ended(0)), event(None, 0, copy("d")), on(0, state(1, 1))], 1));
}

/// Spec mosh.md:514 (both ends of a helper link say what they took) and :10-15: every stream link between helpers
/// (`pipe`: the plain-SSH stand-in, an attached launcher, a viewer's door) says what it took, and paces what it sends
/// once the other end said so: after their first exchange, an object's next state goes only after the reading end took
/// the last one, and then the newest.
#[test]
fn both_ends_of_a_helper_link_say_what_they_took() {
    let (a, b) = UnixStream::pair().unwrap();
    let (mut writer, mut reader) = (pipe(a).unwrap(), pipe(b).unwrap());
    let (to_writer, to_reader) = (vec![(true, false); writer.descriptors().len()], vec![(true, false); reader.descriptors().len()]);
    let states = |got: Option<Vec<Envelope>>| got.unwrap().into_iter().filter(|e| stream(e).is_some()).collect::<Vec<_>>();
    writer.send(0, vec![on(0, state(1, 1))]).unwrap();
    let first = states(reader.receive(1, &to_reader).unwrap());
    writer.receive(2, &to_writer).unwrap();
    for version in [2, 3, 4] { writer.send(3, vec![on(0, state(1, version))]).unwrap(); }
    let second = states(reader.receive(4, &to_reader).unwrap());
    writer.receive(5, &to_writer).unwrap();
    let third = states(reader.receive(6, &to_reader).unwrap());
    assert_eq!((first, second, third), (vec![on(0, state(1, 1))], vec![on(0, state(1, 2))], vec![on(0, state(1, 4))]));
}

/// Any chunking of what the other end sends (every split in two, and byte by byte): this end says it took every byte
/// it read, heartbeats included, at once when a read completes an envelope that is not a heartbeat (a state, a result),
/// and for files when their shared acknowledgement is due, before the next timed beat either way. A hang seen live: a
/// heartbeat split across reads left what followed it unsaid, so the other end kept a state flying and every result
/// queued behind it.
#[test]
fn any_chunking_is_said_taken() {
    let file = Envelope::Notify(api::EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![7; 40] });
    // The smallest envelope there is (a notification with no data), smaller than a heartbeat.
    let small = Envelope::Notify(api::EnvelopeNotify { route: 0, part: commands::MuxOpen::PART, notify: 99, data: Vec::new() });
    let head = [beat(0), on(0, state(1, 1)), beat(0), small.clone(), beat(0), file.clone(), beat(0)];
    // (what comes, how long this end may wait after the last read: none for a state, less than a beat for files)
    let cases = [(vec![small], 0), (vec![file], BEAT - 1)].map(|(tail, wait)| (head.iter().chain(&tail).flat_map(frame).collect::<Vec<u8>>(), wait));
    let mut wrong = Vec::new();
    for (case, (stream, wait)) in cases.iter().enumerate() {
        let chunkings = (1..stream.len()).map(|at| vec![stream[..at].to_vec(), stream[at..].to_vec()]).chain([stream.iter().map(|b| vec![*b]).collect()]);
        for (index, chunks) in chunkings.enumerate() {
            let (mut app, helper) = UnixStream::pair().unwrap();
            app.set_nonblocking(true).unwrap();
            let mut pipe = pipe(helper).unwrap();
            let (read, idle) = (vec![(true, false); pipe.descriptors().len()], vec![(false, false); pipe.descriptors().len()]);
            let mut said = Vec::new();
            let mut heard = |app: &mut UnixStream, said: &mut Vec<u64>| {
                let (mut bytes, mut buffer) = ([0; 1 << 16], Vec::new());
                for _ in 0.. { match app.read(&mut bytes) { Ok(n) if n > 0 => buffer.extend_from_slice(&bytes[..n]), _ => break } }
                said.extend(envelopes(&mut buffer).unwrap().into_iter().filter_map(|e| match e {
                    Envelope::Notify(n) if (n.part, n.notify) == RECEIVED => match Notify::read(n.part, n.notify, &n.data) { Some(Notify::Ssh(notify::Ssh::Received(r))) => Some(r.bytes), _ => None },
                    _ => None,
                }));
            };
            for (at, chunk) in chunks.iter().enumerate() {
                app.write_all(chunk).unwrap();
                pipe.receive(at as u64, &read).unwrap();
                heard(&mut app, &mut said);
            }
            let last = chunks.len() as u64 - 1;
            for now in (last + 1..=last + wait).step_by(10) { pipe.receive(now, &idle).unwrap(); heard(&mut app, &mut said); }
            if said.last() != Some(&(stream.len() as u64)) { wrong.push((case, index, said)); }
        }
    }
    assert_eq!(wrong, Vec::new(), "chunkings whose end was not said taken in time (case, chunking: what was said)");
}

/// A peer that says it took more bytes than this end sent breaks the protocol (spec mosh.md:385: an unreachable state
/// fails, it is not papered over): the link ends with an error that names both counts, in any build.
#[test]
fn a_peer_acknowledging_more_than_was_sent_ends_the_link() {
    let (mut app, helper) = UnixStream::pair().unwrap();
    let mut pipe = pipe(helper).unwrap();
    let ready = vec![(true, false); pipe.descriptors().len()];
    pipe.send(0, vec![on(0, state(1, 1))]).unwrap();
    let sent = frame(&on(0, state(1, 1))).len() as u64;
    app.write_all(&frame(&beat(sent + 1))).unwrap();
    let error = pipe.receive(1, &ready).map(|_| ()).unwrap_err();
    assert_eq!((error.kind(), error.to_string()), (io::ErrorKind::InvalidData, format!("peer acknowledged {} bytes, only {sent} were sent", sent + 1)));
}
