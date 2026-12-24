//! The surface on envelopes (surface.rs: the framing; parts.rs): every call answered once, by its part or as
//! `Unsupported`; a call on a route nobody opened, params that do not read and a server or route that is not there
//! answered as errors; a cancelled opening answered at once and the next call whole; bytes that do not read end the
//! link; a parent helper on ssh's channel hearing how many bytes were received; each envelope in its class, and a
//! keystroke overtaking files that wait on a slow output, and between two helpers on a slow link waiting about a
//! round trip; what came from a host going through the part it is for, and that part's own calls there. ssh.open and udp.open themselves, over a real sshd, and
//! pacing by the heartbeat, are helper/ssh's `open` test.
//!
//! The old calls' tests went with the old frames (files.list and its cached reads, terminals.watch with its viewer
//! values, tree.watch): the files, pty and mux parts bring them back when they register.
use super::*;
use messages::api;
#[path = "relay.numbering.test.rs"]
mod numbering;
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use messages::api::{Call, EnvelopeCall, EnvelopeCancel, EnvelopeNotify, SshOpenParams, SshReceived, SshRoute, SshTransport, SshTransportOpenssh};
#[cfg_attr(not(feature = "local"), allow(unused_imports))]
use messages::api::{SshTransportSwift, UdpCloseParams, commands};

#[test]
fn revocation_cancels_pending_calls_and_discards_late_results() {
    struct Pending(bool);
    impl Part for Pending {
        fn id(&self) -> u16 { commands::FilesRead::PART }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, out: &mut Out) { if self.0 { out.result(0, call, Outcome::Ok(vec![1, 2, 3])); } }
    }
    for queued in [false, true] {
    let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Pending(queued))];
    let permissions = std::rc::Rc::new(std::cell::RefCell::new(Some(std::collections::BTreeSet::from(["file.text".into()]))));
    let mut out = Out { permissions: permissions.clone(), admitted: Some(Default::default()), ..Default::default() };
    take(&mut parts, call::<commands::FilesRead>(0, 1, messages::api::FilesReadParams::default().encoded()), 0, &mut out);
    *permissions.borrow_mut() = Some(Default::default());
    take(&mut parts, Envelope::Unknown(99, vec![]), 0, &mut out);
    out.result(0, 1, Outcome::Ok(vec![1, 2, 3]));
    assert_eq!(out.envelopes, vec![answer(1, Outcome::Error("permission_denied: This SSH feature is disabled".into()))]);
    }
}

#[test]
fn a_call_whose_part_drops_what_was_queued_before_it_is_answered() {
    // A part may drop envelopes queued before its call while it answers (permission.set's grant change `retain`s the
    // queue): the call is still answered once, and judging that answer reads no index past the queue's end.
    struct Dropping(Outcome);
    impl Part for Dropping {
        fn id(&self) -> u16 { commands::FilesRead::PART }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, out: &mut Out) {
            out.envelopes.retain(|_| false);
            out.result(0, call, self.0.clone());
        }
    }
    for outcome in [Outcome::Ok(vec![]), Outcome::Error("refused".into())] {
        let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Dropping(outcome.clone()))];
        let mut out = Out::default();
        out.result(0, 7, Outcome::Ok(vec![]));
        out.result(0, 8, Outcome::Ok(vec![]));
        let read = messages::api::FilesReadParams { object: 3, ..Default::default() };
        take(&mut parts, call::<commands::FilesRead>(0, 1, read.encoded()), 0, &mut out);
        assert_eq!(out.envelopes, vec![answer(1, outcome)]);
    }
}

#[test]
fn owned_releases_survive_revocation_without_authorizing_other_objects() {
    use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
    struct Releases { owned: Rc<RefCell<BTreeSet<u32>>> }
    impl Part for Releases {
        fn id(&self) -> u16 { commands::PtyClose::PART }
        fn owns_release(&self, command: u16, params: &[u8]) -> bool {
            command == commands::PtyClose::ID && api::PtyCloseParams::decode(params).is_some_and(|p| self.owned.borrow().contains(&p.object))
        }
        fn call(&mut self, call: u64, command: u16, params: &[u8], _: u64, out: &mut Out) {
            if command == commands::PtyClose::ID {
                self.owned.borrow_mut().remove(&api::PtyCloseParams::decode(params).unwrap().object);
                if call != 1 { out.result(0, call, Outcome::Ok(vec![])); }
            }
        }
    }
    // Every close (mux, chat, ssh, pty) needs no grant, but only for an object this client owns (permission/policy.rs).
    let owned = Rc::new(RefCell::new(BTreeSet::from([1, 2])));
    let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Releases { owned: owned.clone() })];
    let permissions = Rc::new(RefCell::new(Some(BTreeSet::from(["shell.lifecycle".into()]))));
    let mut out = Out { permissions: permissions.clone(), admitted: Some(Default::default()), ..Default::default() };
    let close = |number, object| call::<commands::PtyClose>(0, number, api::PtyCloseParams { object }.encoded());
    take(&mut parts, close(1, 1), 0, &mut out);
    *permissions.borrow_mut() = Some(Default::default());
    take(&mut parts, Envelope::Unknown(99, vec![]), 0, &mut out);
    out.result(0, 1, Outcome::Ok(vec![]));
    take(&mut parts, close(2, 2), 0, &mut out);
    take(&mut parts, close(3, 3), 0, &mut out);
    take(&mut parts, close(4, 99), 0, &mut out);
    take(&mut parts, call::<commands::MuxOpen>(0, 5, api::MuxOpenParams { features: None, object: 5, key: api::MuxKey::Backends }.encoded()), 0, &mut out);
    let (unowned, denied) = (Outcome::Error("permission_denied: this connection does not own that object".into()), Outcome::Error("permission_denied: This SSH feature is disabled".into()));
    assert_eq!(out.envelopes, vec![answer(1, Outcome::Ok(vec![])), answer(2, Outcome::Ok(vec![])),
        answer(3, unowned.clone()), answer(4, unowned), answer(5, denied)]);
    assert!(owned.borrow().is_empty());
}

#[test]
fn local_power_and_flagged_debug_use_the_registered_surface() {
    if isolation::isolated() { return; }
    use messages::api::{LocalLink, LocalLinks, LocalLinksParams, LocalPowerParams};
    let (mut app, server) = start(Peer::App);
    let calls = [
        call::<commands::LocalPower>(0, 1, LocalPowerParams { enabled: true }.encoded()),
        call::<commands::LocalLinks>(0, 2, LocalLinksParams { debug: false }.encoded()),
        call::<commands::LocalPower>(0, 3, LocalPowerParams { enabled: false }.encoded()),
    ];
    send(&mut app, &calls);
    assert_eq!(read(&mut app, |got| got.len() >= 3), vec![answer(1, Outcome::Ok(Vec::new())), answer(2, Outcome::Unsupported), answer(3, Outcome::Ok(Vec::new()))]);
    send(&mut app, &[call::<commands::LocalLinks>(0, 4, LocalLinksParams { debug: true }.encoded())]);
    let got = read(&mut app, |got| !got.is_empty());
    let [Envelope::Result(EnvelopeResult { call: 4, outcome: Outcome::Ok(bytes), .. })] = &got[..] else { panic!("debug result: {got:?}") };
    let mut links = LocalLinks::decode(bytes).unwrap();
    // Startup scheduling can change the stream byte counts; the counters themselves are tested on the packet link.
    for link in &mut links.links { link.sent_bytes = 0; link.received_bytes = 0; }
    assert_eq!(links, LocalLinks { links: vec![LocalLink::default()] });
    drop(app);
    server.join().unwrap().unwrap();
}

#[test]
fn linked_entry_uses_the_embedding_transport() {
    if isolation::isolated() { return; }
    use std::sync::mpsc::{self, Sender};
    extern "C" fn receive(context: *mut c_void, bytes: *const u8, count: usize) {
        // SAFETY: Context owns this sender until close has joined every callback thread.
        let sender = unsafe { &*(context as *const Sender<Option<Vec<u8>>>) };
        let bytes = if bytes.is_null() { None } else {
            // SAFETY: The entry lends exactly count readable bytes for this callback.
            Some(unsafe { std::slice::from_raw_parts(bytes, count) }.to_vec())
        };
        sender.send(bytes).unwrap();
    }
    fn transport(_: &SshOpenParams, _: crate::ssh::Ask) -> io::Result<Box<dyn crate::ssh::Transport>> {
        Err(io::Error::other("embedding transport"))
    }
    struct Context {
        entry: *mut Entry,
        _sender: Box<Sender<Option<Vec<u8>>>>,
    }
    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: This guard closes its live entry once, before releasing its callback context.
            unsafe { dispatch_helper_close(self.entry, std::ptr::null_mut(), 0) };
        }
    }
    let (sender, received) = mpsc::channel();
    let mut sender = Box::new(sender);
    let pointer = (&mut *sender as *mut Sender<Option<Vec<u8>>>).cast();
    // SAFETY: no capture pattern.
    let linked = unsafe { entry(receive, pointer, std::ptr::null(), crate::ssh::Provider { open: std::sync::Arc::new(transport), ..Default::default() }) };
    assert!(!linked.is_null());
    let context = Context { entry: linked, _sender: sender };
    let params = SshOpenParams {
        destination: "host".into(), server: None, payload: Vec::new(), pipe: Some(true),
        transport: SshTransport::Swift(SshTransportSwift { port: None, user: "u".into(), identity: Vec::new(), known: Vec::new(), credentials: None }),
        permission: crate::parts::permission::fixture::grant(), scope: None,
     client: None, plain: false, launcher: None };
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| call::<commands::SshOpen>(0, 1, params.encoded()).write(out));
    // SAFETY: The context keeps the entry live and lends these bytes for the duration of send.
    assert_eq!(unsafe { dispatch_helper_send(linked, bytes.as_ptr(), bytes.len()) }, 0);
    let (mut buffer, mut results) = (Vec::new(), Vec::new());
    for _ in 0.. {
        let bytes = received.recv_timeout(std::time::Duration::from_secs(30)).unwrap().expect("the entry remains open");
        buffer.extend(bytes);
        results.extend(envelopes(&mut buffer).unwrap().into_iter().filter(|e| matches!(e, Envelope::Result(_))));
        if !results.is_empty() { break; }
    }
    assert_eq!(results, vec![answer(1, Outcome::Error("embedding transport".into()))]);
    drop(context);
    assert_eq!(received.try_iter().filter(|v| v.is_none()).collect::<Vec<_>>(), vec![None]);
}

/// A helper served in the app's own process (the C entry: the iPhone's linked helper) writes to peers that left as it
/// does in its own process, where Rust's runtime ignores SIGPIPE: the write fails (EPIPE), the app goes on. The app's
/// process has the default (ends on SIGPIPE): on the iPhone a backend's last word to a terminal its owner already let go
/// (ssh.rs Events after the Lease is dropped: plain.rs on mux.kill) ended the test app. Here the write is a File's
/// (write(2), as a terminal channel's): Linux's UnixStream sends with MSG_NOSIGNAL, Apple's has no such flag.
#[test]
fn a_linked_helpers_write_to_a_peer_that_left_never_ends_the_app() {
    if isolation::isolated() { return; }
    use std::io::Write;
    unsafe extern "C" { fn signal(number: i32, handler: usize) -> usize; }
    // SAFETY: SIGPIPE (13) back to SIG_DFL (0), as an app's process has it; this run is a process of its own.
    unsafe { signal(13, 0) };
    extern "C" fn receive(_: *mut c_void, _: *const u8, _: usize) {}
    let entry = serving(receive, std::ptr::null_mut(), |_, _| {
        let (mine, theirs) = UnixStream::pair()?;
        drop(theirs);
        let failed = File::from(OwnedFd::from(mine)).write(b"x").map_err(|e| e.kind());
        assert_eq!(failed, Err(io::ErrorKind::BrokenPipe));
        Ok(())
    });
    assert!(!entry.is_null());
    // SAFETY: open, closed once; no message room asked.
    assert_eq!(unsafe { dispatch_helper_close(entry, std::ptr::null_mut(), 0) }, 0);
}

/// A peer flooding calls whose answers it does not take stops being read at BACKLOG answers waiting, or at
/// BACKLOG_BYTES of them, and is read again once they went (upstream 2dc162c9
/// requests_backlog_stops_reading_past_its_bound_of_waiting_replies, test_flood_requests_are_read); output waiting
/// (files) does not count. Only while the peer does not take bytes (the stream busy): answers waiting for this end's
/// own pace wait for the peer's heartbeats, read from the same input.
#[test]
fn a_flood_of_calls_stops_being_read_past_the_backlog() {
    let (_app, peer) = UnixStream::pair().unwrap();
    let mut pipe = pipe(peer).unwrap();
    let reading = |pipe: &Pipe| pipe.descriptors().iter().map(|(_, read, _)| *read).collect::<Vec<_>>();
    let (open, closed) = (reading(&pipe), vec![false, false]);
    let answer = |call: u64, size: usize| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(vec![0; size]) });
    pipe.queue.push(Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![0; BACKLOG_BYTES] }));
    for call in 1..BACKLOG as u64 { pipe.queue.push(answer(call, 5)); }
    pipe.link.hold(&[0]);
    assert_eq!(reading(&pipe), open);
    pipe.queue.push(answer(BACKLOG as u64, 5));
    assert_eq!(reading(&pipe), closed);
    let waiting = std::mem::take(&mut pipe.queue);
    assert_eq!(reading(&pipe), open);
    pipe.queue.push(answer(0, BACKLOG_BYTES));
    assert_eq!(reading(&pipe), closed);
    let (_app, peer) = UnixStream::pair().unwrap();
    let mut paced = Pipe::new(File::from(OwnedFd::from(peer.try_clone().unwrap())), File::from(OwnedFd::from(peer)), None, true).unwrap();
    paced.queue = waiting;
    assert_eq!(reading(&paced), open);
}

/// States waiting untaken never stop the peer being read (upstream's requests.backlog, which its terminals.window implies:
/// the acknowledgements must be read while the window holds output): with every state in flight and the link's own
/// output waiting, its heartbeats, keys and cancels are still read; only the backlog of answers above stops it.
#[test]
fn states_in_flight_never_stop_the_peer_being_read() {
    let (_app, peer) = UnixStream::pair().unwrap();
    let mut pipe = pipe(peer).unwrap();
    let reading = |pipe: &Pipe| pipe.descriptors().iter().map(|(_, read, _)| *read).collect::<Vec<_>>();
    let open = reading(&pipe);
    assert!(open.iter().any(|read| *read), "its input is read");
    let notify = api::Notify::Pty(api::notify::Pty::State(api::PtyUpdate { object: 1, version: 1, ..Default::default() }));
    let (part, id) = notify.id();
    let state = Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() });
    pipe.queue.flying.insert(stream(&state).unwrap());
    pipe.queue.push(state);
    pipe.link.hold(&[0]);
    assert_eq!(reading(&pipe), open);
}

#[test]
fn output_budget_accounts_for_priority_and_pace() {
    let (app, peer) = UnixStream::pair().unwrap();
    let mut pipe = pipe(peer).unwrap();
    let mut out = Out::default();
    let budgets = |out: &Out| Class::ALL.map(|class| out.budget(class));
    assert_eq!(budgets(&out), [0; 5]);
    out.room = Class::ALL.map(|class| pipe.budget(0, class));
    let initial = pipe.chunk.len();
    assert_eq!(budgets(&out), [initial; 5]);
    let file = Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![3; 97] });
    let mut encoded = Vec::new();
    messages::wire::sized(&mut encoded, |out| file.write(out));
    out.envelope(&file);
    assert_eq!(budgets(&out), [initial, initial, initial, initial, initial - encoded.len()]);
    pipe.queue.push(file);
    out.envelopes.clear();
    out.room = Class::ALL.map(|class| pipe.budget(0, class));
    assert_eq!(budgets(&out), [initial, initial, initial, initial, initial - encoded.len()]);
    pipe.link.hold(&[0]);
    assert_eq!(Class::ALL.map(|class| pipe.budget(0, class)), [0; 5]);
    let _ = app;

    let (_app, peer) = UnixStream::pair().unwrap();
    let mut pipe = Pipe::new(File::from(OwnedFd::from(peer.try_clone().unwrap())), File::from(OwnedFd::from(peer)), None, true).unwrap();
    let initial = pipe.room();
    pipe.sent = initial as u64;
    assert_eq!(Class::ALL.map(|class| pipe.budget(0, class)), [0; 5]);
    pipe.paced.as_mut().unwrap().heard = pipe.sent;
    assert_eq!(Class::ALL.map(|class| pipe.budget(0, class)), [initial; 5]);
}

/// Both ends of one stream finishing at once (a broker and its renderer when their host ends), each with more waiting
/// than the stream holds (a socket pair holds 8 KB on macOS, about 200 KB on Linux), both finish: neither waits for
/// the other to read first.
#[test]
fn ends_finishing_together_never_wait_on_each_other() {
    let (a, b) = UnixStream::pair().unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    for end in [a, b] {
        let done = done.clone();
        std::thread::spawn(move || {
            let mut pipe = pipe(end).unwrap();
            pipe.send(0, vec![Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![3; 1 << 20] })]).unwrap();
            done.send(pipe.finish().map(drop).map_err(|e| e.kind())).unwrap();
        });
    }
    let ends = [(); 2].map(|()| finished.recv_timeout(std::time::Duration::from_secs(10)));
    assert_eq!(ends, [Ok(Ok(())), Ok(Ok(()))]);
}

/// The surface for `peer` over a socket pair, with this build's transports; the other end (a read waits 30 s at most).
fn start(peer: Peer) -> (UnixStream, JoinHandle<io::Result<()>>) {
    start_with(peer, crate::ssh::open)
}

fn start_with(peer: Peer, open: crate::ssh::Open) -> (UnixStream, JoinHandle<io::Result<()>>) {
    let provider = crate::ssh::Provider { open: std::sync::Arc::new(open), ..Default::default() };
    let (app, helper) = UnixStream::pair().unwrap();
    app.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let (input, output) = (File::from(OwnedFd::from(helper.try_clone().unwrap())), File::from(OwnedFd::from(helper)));
    (app, std::thread::spawn(move || local(input, output, provider, peer)))
}

#[test]
fn opening_questions_are_answered_or_withdrawn_with_the_opening() {
    if isolation::isolated() { return; }
    struct Transport(crate::ssh::Ask);
    impl crate::ssh::Transport for Transport {
        fn exec(&self, _: String) -> crate::ssh::Future<crate::ssh::Channel> {
            let ask = self.0.clone();
            Box::pin(async move {
                assert_eq!(ask.parent(), 1);
                let host = ask.call::<commands::SshHost>(Vec::new()).await?;
                assert_eq!(host, messages::api::SshHost::default());
                Err(io::Error::other("question answered"))
            })
        }
    }
    fn transport(_: &SshOpenParams, ask: crate::ssh::Ask) -> io::Result<Box<dyn crate::ssh::Transport>> { Ok(Box::new(Transport(ask))) }
    for cancel in [false, true] {
        let (mut app, server) = start_with(Peer::App, transport);
        let params = SshOpenParams { destination: "host".into(), server: None, payload: Vec::new(), pipe: Some(true), transport: SshTransport::default(), permission: crate::parts::permission::fixture::grant(), scope: None , client: None, plain: false, launcher: None };
        send(&mut app, &[call::<commands::SshOpen>(0, 1, params.encoded())]);
        let got = read(&mut app, |got| got.iter().any(|e| matches!(e, Envelope::Call(_))));
        let question = 1;
        assert_eq!(got, vec![call::<commands::SshHost>(0, question, Vec::new())]);
        let mut bytes = Vec::new();
        commands::SshHost::write_result(&messages::api::SshHost::default(), &mut bytes);
        if cancel {
            send(&mut app, &[Envelope::Cancel(EnvelopeCancel { route: 0, call: 1 })]);
            let got = read(&mut app, |got| got.len() >= 2);
            assert_eq!(got, vec![Envelope::Cancel(EnvelopeCancel { route: 0, call: question }), error(0, 1, "cancelled")]);
            send(&mut app, &[answer(question, Outcome::Ok(bytes)), Envelope::Call(EnvelopeCall { route: 0, call: 2, part: 99, command: 0, params: Vec::new() })]);
            assert_eq!(read(&mut app, |got| !got.is_empty()), vec![answer(2, Outcome::Unsupported)]);
        } else {
            send(&mut app, &[answer(question, Outcome::Ok(bytes))]);
            assert_eq!(read(&mut app, |got| !got.is_empty()), vec![error(0, 1, "question answered")]);
        }
        drop(app);
        server.join().unwrap().unwrap();
    }
}

fn send(app: &mut UnixStream, envelopes: &[Envelope]) {
    let mut bytes = Vec::new();
    envelopes.iter().for_each(|e| messages::wire::sized(&mut bytes, |out| e.write(out)));
    std::io::Write::write_all(app, &bytes).unwrap();
}

fn call<C: Call>(route: u64, call: u64, params: Vec<u8>) -> Envelope {
    Envelope::Call(EnvelopeCall { route, call, part: C::PART, command: C::ID, params })
}

/// What the surface wrote until `enough` says it is.
fn read(app: &mut UnixStream, enough: impl Fn(&[Envelope]) -> bool) -> Vec<Envelope> {
    reading(app, None, enough)
}

/// `read` as a parent helper reads (spec "helper interfaces"): after each read it says how many bytes it took in all
/// (`taken`, kept across reads), so its paced link sends an object's next state.
fn heard(app: &mut UnixStream, taken: &mut u64, enough: impl Fn(&[Envelope]) -> bool) -> Vec<Envelope> {
    reading(app, Some(taken), enough)
}

fn reading(app: &mut UnixStream, mut taken: Option<&mut u64>, enough: impl Fn(&[Envelope]) -> bool) -> Vec<Envelope> {
    let (mut buffer, mut got, mut chunk) = (Vec::new(), Vec::new(), vec![0; 1 << 16]);
    for _ in 0.. {
        if enough(&got) {
            break;
        }
        let n = match app.read(&mut chunk) {
            // A read with a timeout is not restarted after a signal handler ran (signal(7)).
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            n => n.expect("the surface answers within the read timeout"),
        };
        assert!(n > 0, "the surface ended");
        if let Some(taken) = &mut taken {
            **taken += n as u64;
            let beat = Notify::Ssh(api::notify::Ssh::Received(SshReceived { bytes: **taken }));
            let (part, id) = beat.id();
            send(app, &[Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: beat.encoded() })]);
        }
        buffer.extend(&chunk[..n]);
        got.extend(envelopes(&mut buffer).unwrap());
    }
    got
}

fn answer(call: u64, outcome: Outcome) -> Envelope {
    Envelope::Result(EnvelopeResult { route: 0, call, outcome })
}

fn error(route: u64, call: u64, why: &str) -> Envelope {
    Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Error(why.into()) })
}

/// Each call answered once, in order: a part this helper does not serve, a command its part does not have, params
/// that do not read, a server and a route that are not there, a call on a route nobody opened.
#[cfg(feature = "local")]
#[test]
fn calls_are_answered_by_their_part_or_unsupported() {
    if isolation::isolated() { return; }
    let (mut app, server) = start(Peer::App);
    let other = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 99, command: 0, params: Vec::new() });
    let unknown = Envelope::Call(EnvelopeCall { route: 0, call: 2, part: commands::SshOpen::PART, command: 99, params: Vec::new() });
    send(&mut app, &[
        other,
        unknown,
        call::<commands::SshOpen>(0, 3, vec![0xff]),
        call::<commands::UdpClose>(0, 4, UdpCloseParams { port: 1, ..Default::default() }.encoded()),
        call::<commands::SshClose>(0, 5, SshRoute { route: 7, host: None, ..Default::default() }.encoded()),
        call::<commands::UdpClose>(7, 6, UdpCloseParams { port: 1, ..Default::default() }.encoded()),
    ]);
    assert_eq!(read(&mut app, |got| got.len() >= 6), vec![
        answer(1, Outcome::Unsupported),
        answer(2, Outcome::Unsupported),
        error(0, 3, "ssh.open params do not read"),
        error(0, 4, "no UDP server on port 1 here"),
        error(0, 5, "route 7 is not open"),
        error(7, 6, "route 7 is not open"),
    ]);
    drop(app);
    server.join().unwrap().unwrap();
}

/// ssh.open names a transport this build does not have (the in-process ssh comes with helper/ssh's build): an error
/// saying so. One whose ssh never answers (a stand-in that only waits) is cancelled: answered at once, and the next
/// call's answer is whole.
#[cfg(feature = "local")]
#[test]
fn an_opening_fails_or_is_cancelled_alone() {
    if isolation::isolated() { return; }
    let (mut app, server) = start(Peer::App);
    let swift = SshTransport::Swift(SshTransportSwift { port: None, user: "u".into(), identity: b"/none".to_vec(), known: b"/none".to_vec(), credentials: None });
    let open = |transport| SshOpenParams { destination: "host".into(), transport, server: None, payload: Vec::new(), pipe: Some(true), permission: crate::parts::permission::fixture::grant(), scope: None , client: None, plain: false, launcher: None };
    let waits = SshTransport::Openssh(SshTransportOpenssh { command: ["/bin/sh", "-c", "exec sleep 30", "sh"].map(String::from).to_vec() });
    send(&mut app, &[
        call::<commands::SshOpen>(0, 1, open(swift).encoded()),
        call::<commands::SshOpen>(0, 2, open(waits).encoded()),
        Envelope::Cancel(EnvelopeCancel { route: 0, call: 2 }),
        Envelope::Call(EnvelopeCall { route: 0, call: 3, part: 99, command: 0, params: Vec::new() }),
    ]);
    // The opening's error comes from its thread, whenever that is: by call number.
    let mut got = read(&mut app, |got| got.len() >= 3);
    got.sort_by_key(|e| if let Envelope::Result(r) = e { r.call } else { 0 });
    assert_eq!(got, vec![
        error(0, 1, "this helper is built without the in-process ssh (the app's Swift engine)"),
        error(0, 2, "cancelled"),
        answer(3, Outcome::Unsupported),
    ]);
    drop(app);
    server.join().unwrap().unwrap();
}

/// Bytes that are not envelopes end the link with an error: an envelope that does not read, and a length not in the
/// varint's shortest form (whole, so not one to wait for).
#[test]
fn bytes_that_do_not_read_end_the_link() {
    if isolation::isolated() { return; }
    for broken in [&[3, 0xff, 0xff, 0xff][..], &[0x80, 0x05, 0, 0, 0, 0, 0]] {
        let (app, helper) = UnixStream::pair().unwrap();
        let (input, output) = (File::from(OwnedFd::from(helper.try_clone().unwrap())), File::from(OwnedFd::from(helper)));
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(local(input, output, crate::ssh::Provider::default(), Peer::App).map_err(|e| e.kind()));
        });
        std::io::Write::write_all(&mut &app, broken).unwrap();
        // Bounded: a reader that waits for more bytes never ends.
        assert_eq!(ended.recv_timeout(std::time::Duration::from_secs(10)), Ok(Err(io::ErrorKind::InvalidData)), "{broken:?}");
    }
}

/// A parent helper on ssh's channel hears how many bytes this side received (ssh.received on route 0): the heartbeat a
/// call causes counts every byte up to that call, its length too, and the call is answered.
#[test]
fn a_parent_helper_hears_every_byte_received() {
    if isolation::isolated() { return; }
    let (mut app, server) = start(Peer::Ssh);
    let other = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 99, command: 0, params: vec![7; 300] });
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| other.write(out));
    send(&mut app, &[other]);
    let heard = Envelope::Notify(EnvelopeNotify { route: 0, part: commands::SshOpen::PART, notify: 1, data: SshReceived { bytes: bytes.len() as u64 }.encoded() });
    let got = read(&mut app, |got| got.contains(&heard) && got.contains(&answer(1, Outcome::Unsupported)));
    assert!(got.contains(&heard), "{got:?}");
    drop(app);
    server.join().unwrap().unwrap();
}

/// Each envelope in its class by its part and command: the pty's input calls keys; other calls, cancels and results
/// commands; the pty's and the mux's notifications their state, the files part's and chat.text files, others
/// notifications.
#[test]
fn envelopes_go_in_their_class() {
    let call = |part, command| Envelope::Call(EnvelopeCall { route: 0, call: 1, part, command, params: Vec::new() });
    let notify = |part| Envelope::Notify(EnvelopeNotify { route: 0, part, notify: 0, data: Vec::new() });
    let pty = commands::PtySend::PART;
    let cases = [
        (call(pty, commands::PtySend::ID), Class::Keys),
        (call(pty, commands::PtyKey::ID), Class::Keys),
        (call(pty, commands::PtyPaste::ID), Class::Keys),
        (call(pty, commands::PtyMouse::ID), Class::Keys),
        (call(pty, commands::PtyOpen::ID), Class::Commands),
        (call(commands::StatsGet::PART, commands::StatsGet::ID), Class::Commands),
        (Envelope::Cancel(EnvelopeCancel { route: 0, call: 1 }), Class::Commands),
        (answer(1, Outcome::Unsupported), Class::Commands),
        (notify(pty), Class::State),
        (notify(commands::MuxOpen::PART), Class::State),
        (notify(commands::FilesOpen::PART), Class::Files),
        (Envelope::Notify(EnvelopeNotify { route: 0, part: commands::ChatOpen::PART, notify: 4, data: Vec::new() }), Class::Files),
        (notify(commands::ChatOpen::PART), Class::Notifications),
        (notify(commands::StatsGet::PART), Class::Notifications),
        (notify(commands::SshOpen::PART), Class::Commands),
    ];
    let got: Vec<Class> = cases.iter().map(|(envelope, _)| Class::of(envelope)).collect();
    assert_eq!(got, cases.iter().map(|(_, class)| *class).collect::<Vec<_>>());
}

#[test]
fn route_retirement_precedes_the_calls_it_ends() {
    let notify = Notify::Ssh(api::notify::Ssh::Ended(api::SshEnded { route: 7, why: "the host ended".into(), ..Default::default() }));
    let (part, id) = notify.id();
    let ended = Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() });
    let accepted = Envelope::Result(api::EnvelopeResult { route: 7, call: 1, outcome: Outcome::Ok(vec![1]) });
    let lost = Envelope::Result(api::EnvelopeResult { route: 7, call: 2, outcome: Outcome::Error("lost".into()) });
    let other = Envelope::Result(api::EnvelopeResult { route: 8, call: 3, outcome: Outcome::Ok(vec![2]) });
    let expected = vec![accepted, ended, lost, other];
    let mut queue = Queue::default();
    for envelope in &expected { queue.push(envelope.clone()); }
    let got: Vec<_> = std::iter::from_fn(|| queue.pop(Class::Keys, Class::Files)).collect();
    assert_eq!(got, expected);
}

/// A slow output (nobody reads yet): a keystroke written after a long run of file-class envelopes goes out before the
/// ones still waiting in the pipe; the ones already written (in the stream, past overtaking) go first.
#[test]
fn a_keystroke_overtakes_waiting_files() {
    let (reader, writer) = UnixStream::pair().unwrap();
    reader.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let (input, output) = (File::from(OwnedFd::from(writer.try_clone().unwrap())), File::from(OwnedFd::from(writer)));
    let mut pipe = Pipe::new(input, output, None, false).unwrap();
    let file = |i: u32| Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: i.to_le_bytes().repeat(256) });
    let files: Vec<Envelope> = (0..2048).map(file).collect();
    pipe.send(0, files.clone()).unwrap();
    let waiting = pipe.queue.len();
    let key = call::<commands::PtySend>(0, 1, vec![1]);
    pipe.send(0, vec![key.clone()]).unwrap();
    let count = files.len() + 1;
    let got = std::thread::spawn(move || read(&mut { reader }, |got| got.len() >= count));
    for _ in 0..count {
        if pipe.queue.len() == 0 && !pipe.link.busy() {
            break;
        }
        let ready = crate::io::wait_on(&pipe.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(), Some(10_000));
        pipe.receive(0, &ready).unwrap();
    }
    let mut expected = files.clone();
    expected.insert(files.len() - waiting, key);
    assert_eq!((waiting > 0, got.join().unwrap()), (true, expected));
}

/// Between two helpers on ssh's channel, through a slow link on a clock of its own (a bottleneck that drains `RATE`
/// bytes a millisecond, its queue as deep as ssh's and TCP's buffers; `DELAY` ms each way): a keystroke written after
/// a run of files arrives about a round trip later, not behind the files that went before it. The pace, measured
/// from the heartbeats, keeps the rest waiting in the pipe, and every file envelope arrives exactly once and in order.
#[test]
fn a_keystroke_waits_about_a_round_trip_on_a_slow_link() {
    const RATE: usize = 125;
    const DELAY: u64 = 50;
    let end = || {
        let (mine, wire) = UnixStream::pair().unwrap();
        wire.set_nonblocking(true).unwrap();
        let pipe = Pipe::new(File::from(OwnedFd::from(mine.try_clone().unwrap())), File::from(OwnedFd::from(mine)), None, true);
        (pipe.unwrap(), wire)
    };
    let ((mut a, mut at_a), (mut b, mut at_b)) = (end(), end());
    let file = |i: u32| Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: i.to_le_bytes().repeat(1024) });
    let files: Vec<_> = (0..512).map(file).collect();
    a.send(0, files.clone()).unwrap();
    let key = call::<commands::PtySend>(0, 1, vec![1]);
    // The bottleneck's queue, and what is on the way each way: (when it arrives, bytes).
    let (mut queue, mut ahead, mut back) = (std::collections::VecDeque::new(), std::collections::VecDeque::new(), std::collections::VecDeque::new());
    let mut chunk = vec![0; 1 << 16];
    let mut drain = |wire: &mut UnixStream| -> Vec<u8> {
        let n = wire.read(&mut chunk).unwrap_or(0);
        chunk[..n].to_vec()
    };
    let (written, mut arrived, mut got) = (5000, None, Vec::new());
    for now in 0..60_000 {
        if now == written {
            a.send(now, vec![key.clone()]).unwrap();
        }
        let ready = crate::io::wait_on(&a.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(), Some(0));
        if ready.iter().any(|&(read, write)| read || write) || a.deadline(now).is_some_and(|due| due <= now) {
            a.receive(now, &ready).unwrap().unwrap();
        }
        queue.extend(drain(&mut at_a));
        let out: Vec<u8> = queue.drain(..RATE.min(queue.len())).collect();
        ahead.push_back((now + DELAY, out));
        for _ in 0..ahead.len() {
            if ahead.front().is_some_and(|(at, _)| *at <= now) {
                std::io::Write::write_all(&mut at_b, &ahead.pop_front().unwrap().1).unwrap();
            }
        }
        let ready = crate::io::wait_on(&b.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(), Some(0));
        for envelope in b.receive(now, &ready).unwrap().unwrap() {
            if envelope == key { arrived = Some(now); } else { got.push(envelope); }
        }
        if arrived.is_some() && got.len() == files.len() { break; }
        back.push_back((now + DELAY, drain(&mut at_b)));
        for _ in 0..back.len() {
            if back.front().is_some_and(|(at, _)| *at <= now) {
                std::io::Write::write_all(&mut at_a, &back.pop_front().unwrap().1).unwrap();
            }
        }
    }
    // A round trip, the pace's queue, and the way there.
    let bound = 2 * DELAY + crate::udp::pace::QUEUE + DELAY;
    let delay = arrived.map(|at| at - written);
    assert!(delay.is_some_and(|delay| delay <= bound), "the keystroke took {delay:?} ms, at most {bound} expected");
    assert!(got == files, "file envelopes differ: received {} of {}", got.len(), files.len());
}

/// A part that looks at what comes from hosts: a notification of its own becomes two for the app and makes a call of
/// its own on that host's route; what it gets back for that call it keeps.
struct Looking(std::rc::Rc<std::cell::RefCell<Vec<Envelope>>>);

#[test]
fn own_calls_on_route_zero_go_to_the_peer_and_answers_return_to_the_part() {
    let kept = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Looking(kept.clone()))];
    let mut out = Out::default();
    let call = out.call(0, 77, 3, vec![9]);
    settle(&mut parts, 0, &mut out);
    let sent = Envelope::Call(EnvelopeCall { route: 0, call, part: 77, command: 3, params: vec![9] });
    assert_eq!(std::mem::take(&mut out.envelopes), vec![sent]);
    assert_eq!(*kept.borrow(), Vec::<Envelope>::new());
    let result = answer(call, Outcome::Ok(vec![4]));
    take(&mut parts, result.clone(), 0, &mut out);
    take(&mut parts, result.clone(), 0, &mut out);
    settle(&mut parts, 0, &mut out);
    assert_eq!(*kept.borrow(), vec![result]);
    assert_eq!(out.envelopes, Vec::<Envelope>::new());

    let call = out.call(0, 77, 3, vec![8]);
    settle(&mut parts, 0, &mut out);
    out.envelopes.clear();
    let cancel = Envelope::Cancel(EnvelopeCancel { route: 0, call });
    out.envelope(&cancel);
    take(&mut parts, answer(call, Outcome::Ok(vec![5])), 0, &mut out);
    settle(&mut parts, 0, &mut out);
    assert_eq!(kept.borrow().len(), 1);
    assert_eq!(out.envelopes, vec![cancel]);
}

#[test]
fn a_question_withdrawn_in_one_pass_keeps_call_before_cancel() {
    let kept = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Looking(kept.clone()))];
    let mut out = Out::default();
    let call = out.call(0, 77, 3, vec![9]);
    let cancel = Envelope::Cancel(EnvelopeCancel { route: 0, call });
    out.envelope(&cancel);
    settle(&mut parts, 0, &mut out);
    take(&mut parts, answer(call, Outcome::Ok(vec![4])), 0, &mut out);
    settle(&mut parts, 0, &mut out);
    assert_eq!((out.envelopes, kept.borrow().clone()), (vec![Envelope::Call(EnvelopeCall { route: 0, call, part: 77, command: 3, params: vec![9] }), cancel], Vec::<Envelope>::new()));
}

impl Part for Looking {
    fn id(&self) -> u16 {
        77
    }

    fn call(&mut self, call: u64, _command: u16, _params: &[u8], _now: u64, out: &mut Out) {
        out.result(0, call, Outcome::Unsupported);
    }

    fn heard(&mut self, route: u64, envelope: Envelope, _now: u64, out: &mut Out) -> Vec<Envelope> {
        match envelope {
            Envelope::Notify(n) => {
                out.call(route, 77, 1, n.data.clone());
                vec![Envelope::Notify(n.clone()), Envelope::Notify(EnvelopeNotify { notify: n.notify + 1, ..n })]
            }
            kept => (self.0.borrow_mut().push(kept), Vec::new()).1,
        }
    }
}

/// What came from a host goes through the part it is for (`Part::heard`), in the order it came: its notification
/// (here doubled), the result of its own call (here: on a route nobody serves, the error, kept by the part); the app's
/// own result, and a notification of a part this helper does not have, as they came. The app can use every call number.
#[test]
fn what_came_from_a_host_goes_through_its_part() {
    let kept = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Looking(kept.clone()))];
    let mut out = Out::default();
    let notify = |part, notify| Envelope::Notify(EnvelopeNotify { route: 5, part, notify, data: vec![9] });
    out.came(Some(77), notify(77, 2));
    out.numbers.entry(5).or_default().send(0, None, call::<commands::SshHost>(5, 3, Vec::new())).unwrap();
    out.came(None, error(5, 1, "done"));
    out.came(Some(78), notify(78, 0));
    settle(&mut parts, 0, &mut out);
    take(&mut parts, Envelope::Call(EnvelopeCall { route: 5, call: crate::relay::RESERVED, part: 77, command: 1, params: Vec::new() }), 0, &mut out);
    settle(&mut parts, 0, &mut out);
    let missing = error(5, crate::relay::RESERVED, "route 5 is not open");
    assert_eq!(out.take().unwrap(), vec![notify(77, 2), notify(77, 3), error(5, 3, "done"), notify(78, 0), missing]);
    assert_eq!(*kept.borrow(), vec![error(5, crate::relay::RESERVED, "route 5 is not open")]);
}

/// A host's route that ends (`Out::end`): what already came on it is heard first, in the order it came (an answer past
/// a pass's settle; a notification its part has not looked at yet, here of a part this helper does not have; an answer
/// not settled yet), then the end, then each call still unanswered is lost: the app's to the app, a part's own through
/// its `heard`. An end notice its grants do not let the app hear is not heard: an ssh one needs shell.lifecycle as every
/// ssh notification does (permission policy `notified`), and is heard with it.
#[test]
fn a_route_that_ends_answers_what_came_then_loses_the_rest() {
    let kept = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Looking(kept.clone()))];
    let mut out = Out::default();
    for n in [11, 12, 13] { out.numbers.entry(5).or_default().send(0, None, call::<commands::SshHost>(5, n, Vec::new())).unwrap(); }
    out.numbers.entry(5).or_default().call(0, Some(77), call::<commands::SshHost>(5, 21, Vec::new())).unwrap();
    let seen = Envelope::Notify(EnvelopeNotify { route: 5, part: 78, notify: 0, data: vec![9] });
    out.envelopes.push(error(5, 1, "first"));
    out.came(Some(78), seen.clone());
    out.came(None, error(5, 2, "second"));
    let notice = |n: &Notify| { let (part, notify) = n.id(); Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: n.encoded() }) };
    let ended = |route| Notify::Ssh(api::notify::Ssh::Ended(api::SshEnded { route, why: "gone".into(), ..Default::default() }));
    out.end(5, Some(&ended(5)));
    settle(&mut parts, 0, &mut out);
    assert_eq!(out.take().unwrap(), vec![error(5, 11, "first"), seen, error(5, 12, "second"), notice(&ended(5)), error(5, 13, "lost")]);
    assert_eq!(*kept.borrow(), vec![error(5, 21, "lost")]);
    *out.permissions.borrow_mut() = Some(Default::default());
    out.end(6, Some(&Notify::Mux(api::notify::Mux::Backends(api::MuxBackendsState::default()))));
    out.end(8, Some(&ended(8)));
    settle(&mut parts, 0, &mut out);
    assert_eq!(out.take().unwrap(), Vec::new());
    *out.permissions.borrow_mut() = Some([api::permission_capability_names::SHELL_LIFECYCLE.to_owned()].into());
    out.end(9, Some(&ended(9)));
    settle(&mut parts, 0, &mut out);
    assert_eq!(out.take().unwrap(), vec![notice(&ended(9))]);
}

/// A part keeping what a route brought, and what it heard about the route's end.
struct Remembering(std::rc::Rc<std::cell::RefCell<Vec<String>>>);
impl Part for Remembering {
    fn id(&self) -> u16 { 77 }
    fn call(&mut self, call: u64, _command: u16, _params: &[u8], _now: u64, out: &mut Out) { out.result(0, call, Outcome::Unsupported); }
    fn heard(&mut self, route: u64, envelope: Envelope, _now: u64, _out: &mut Out) -> Vec<Envelope> {
        self.0.borrow_mut().push(format!("heard {route}"));
        vec![envelope]
    }
    fn route_ended(&mut self, route: u64) { self.0.borrow_mut().push(format!("ended {route}")); }
}

/// A route that ends tells every part once (`Part::route_ended`), after its lost answers went through their parts, so
/// what a part keeps for the route (a host's replicas, its stats) can go: route numbers are never used again.
#[test]
fn a_route_that_ends_tells_each_part_once_after_its_lost_answers() {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut parts: Vec<Box<dyn Part>> = vec![Box::new(Remembering(log.clone()))];
    let mut out = Out::default();
    out.numbers.entry(5).or_default().call(0, Some(77), call::<commands::SshHost>(5, 21, Vec::new())).unwrap();
    out.end(5, None);
    settle(&mut parts, 0, &mut out);
    assert_eq!(*log.borrow(), vec!["heard 5".to_string(), "ended 5".to_string()]);
    settle(&mut parts, 0, &mut out);
    out.end(7, None);
    out.end(8, None);
    settle(&mut parts, 0, &mut out);
    assert_eq!(log.borrow()[2..], ["ended 7".to_string(), "ended 8".to_string()]);
}

/// The session's own login terminal (a mux.create saying `login`: `dispatch-helper ssh`'s shell, upstream core's Login
/// PTY) is the shell itself: under a grant without features its resize and its view (pty.open, pty.send) are still
/// admitted while any other terminal's are refused, and a helper makes one login terminal, once. (Moved from the old
/// shared helper's tests, parts/helper.test.rs, with the native mux it tested.)
#[cfg(feature = "local")]
#[test]
fn the_login_terminal_alone_stays_usable_under_a_grant_without_features() {
    if isolation::isolated() { return; }
    use messages::api::{notify, MuxCreateParams, MuxKey, MuxKeyBackend, MuxOpenParams, MuxResizeParams, PermissionGrant, PtyOpenParams, PtySendParams, permission_capability_names as cap};
    let (mut app, server) = start(Peer::Ssh);
    // Its peer is a parent helper: it says what it took (a paced link holds an object's next state until then).
    let mut taken = 0;
    let grant = |capabilities: Vec<String>| PermissionGrant { capabilities }.encoded();
    let notes = |got: &[Envelope]| got.iter().filter_map(|e| match e { Envelope::Notify(n) => api::Notify::read(n.part, n.notify, &n.data), _ => None }).collect::<Vec<_>>();
    let outcome = |got: &[Envelope], call: u64| got.iter().find_map(|e| match e { Envelope::Result(r) if r.call == call => Some(r.outcome.clone()), _ => None });
    // A granted feature is admitted once its permission.set is answered (after the reactor's reduction). Native
    // terminals outside the login are the client's under tmux.pane with shell.lifecycle (parts/mux.rs Client::allows).
    send(&mut app, &[call::<commands::PermissionSet>(0, 1, grant(vec![cap::SHELL_LIFECYCLE.into(), cap::TMUX_PANE.into()]))]);
    heard(&mut app, &mut taken, |got| outcome(got, 1).is_some());
    send(&mut app, &[call::<commands::MuxOpen>(0, 2, MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded())]);
    let native = |got: &[Envelope]| notes(got).into_iter().find_map(|n| match n {
        api::Notify::Mux(notify::Mux::Backends(b)) => b.backends.backends.iter().find(|b| b.default).map(|b| b.id), _ => None });
    let got = heard(&mut app, &mut taken, |got| native(got).is_some());
    send(&mut app, &[call::<commands::MuxOpen>(0, 3, MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(MuxKeyBackend { id: native(&got).unwrap() }) }.encoded())]);
    let session = |got: &[Envelope]| notes(got).into_iter().find_map(|n| match n {
        api::Notify::Mux(notify::Mux::Tree(t)) if t.object == 2 => t.tree.sessions.first().map(|s| s.id), _ => None });
    let session = session(&heard(&mut app, &mut taken, |got| session(got).is_some())).unwrap();
    let create = |id, login| call::<commands::MuxCreate>(0, id, MuxCreateParams { parent: if login { 0 } else { session }, login: login.then_some(true), ..Default::default() }.encoded());
    let pane = |outcome: Option<Outcome>| match outcome { Some(Outcome::Ok(bytes)) => commands::MuxCreate::read_result(&bytes).map(|c| c.pane), other => panic!("a terminal: {other:?}") };
    send(&mut app, &[create(4, true), create(5, false)]);
    let got = heard(&mut app, &mut taken, |got| outcome(got, 4).is_some() && outcome(got, 5).is_some());
    let (login, other) = (pane(outcome(&got, 4)).unwrap(), pane(outcome(&got, 5)).unwrap());
    send(&mut app, &[create(6, true)]);
    let again = outcome(&heard(&mut app, &mut taken, |got| outcome(got, 6).is_some()), 6);
    send(&mut app, &[call::<commands::PermissionSet>(0, 7, grant(Vec::new()))]);
    heard(&mut app, &mut taken, |got| outcome(got, 7).is_some());
    let resize = |id, node| call::<commands::MuxResize>(0, id, MuxResizeParams { node, cols: 80, rows: 24 }.encoded());
    let view = |id, object, pane| call::<commands::PtyOpen>(0, id, PtyOpenParams { object, pane, grid: None, above: None }.encoded());
    let input = |id, object| call::<commands::PtySend>(0, id, PtySendParams { object, bytes: b"true\n".to_vec() }.encoded());
    send(&mut app, &[resize(8, login), view(9, 1, login), input(10, 1), resize(11, other), view(12, 2, other), input(13, 2)]);
    let got = heard(&mut app, &mut taken, |got| (8..14).all(|call| outcome(got, call).is_some()));
    let denied = Some(Outcome::Error("permission_denied: This SSH feature is disabled".into()));
    assert_eq!((again, (8..14).map(|call| outcome(&got, call)).collect::<Vec<_>>()), (
        Some(Outcome::Error("permission_denied: this mux request is outside the owned login".into())),
        vec![Some(Outcome::Ok(Vec::new())), Some(Outcome::Ok(Vec::new())), Some(Outcome::Ok(Vec::new())), denied.clone(), denied.clone(), denied],
    ));
    drop(app);
    server.join().unwrap().unwrap();
}

/// Only the SSH viewer's login carries its session's socket. It leaves the helper and app-created shells alone.
#[cfg(feature = "local")]
#[test]
fn a_session_environment_belongs_only_to_the_ssh_viewers_login() {
    if isolation::isolated() { return; }
    use messages::api::{MuxCreateParams, PtyOpenParams, PtySendParams};
    let inherited = std::env::var_os("SSH_AUTH_SOCK");
    let root = std::env::temp_dir().join(format!("dispatch-login-environment-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    struct Root(std::path::PathBuf);
    impl Drop for Root { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let root = Root(root);
    let output = root.0.join("socket");
    let outcome = |got: &[Envelope], call: u64| got.iter().find_map(|e| match e {
        Envelope::Result(r) if r.call == call => Some(r.outcome.clone()), _ => None });
    for peer in [Peer::App, Peer::Ssh] {
        let (mut app, server) = start(peer);
        let mut taken = 0;
        if peer == Peer::Ssh {
            // Exercise the environment guard after normal create permission has been admitted.
            send(&mut app, &[call::<commands::PermissionSet>(0, 99, api::PermissionGrant {
                capabilities: vec![api::permission_capability_names::SHELL_LIFECYCLE.into()]
            }.encoded())]);
            heard(&mut app, &mut taken, |got| outcome(got, 99).is_some());
        }
        let create = |id, login| call::<commands::MuxCreate>(0, id, MuxCreateParams {
            parent: 0, login, environment: Some(vec!["SSH_AUTH_SOCK=/fixture/session-agent".into()]), ..Default::default()
        }.encoded());
        send(&mut app, &[create(1, None)]);
        let got = heard(&mut app, &mut taken, |got| outcome(got, 1).is_some());
        assert!(matches!(outcome(&got, 1), Some(Outcome::Error(why)) if why.contains("only the SSH viewer's own login")), "{got:?}");
        send(&mut app, &[create(2, Some(true))]);
        let got = heard(&mut app, &mut taken, |got| outcome(got, 2).is_some());
        if peer == Peer::App {
            assert!(matches!(outcome(&got, 2), Some(Outcome::Error(why)) if why.contains("only the SSH viewer's own login")));
        } else {
            let Some(Outcome::Ok(bytes)) = outcome(&got, 2) else { panic!("the viewer's login: {got:?}") };
            let pane = commands::MuxCreate::read_result(&bytes).unwrap().pane;
            send(&mut app, &[call::<commands::PtyOpen>(0, 3, PtyOpenParams { object: 1, pane, grid: None, above: None }.encoded())]);
            heard(&mut app, &mut taken, |got| outcome(got, 3).is_some());
            // No explicit command: the helper prepares its normal integrated login shell, then receives ordinary input.
            let input = format!("printf '%s' \"$SSH_AUTH_SOCK\" > {}\n", crate::bootstrap::quote(output.to_str().unwrap()));
            send(&mut app, &[call::<commands::PtySend>(0, 4, PtySendParams { object: 1, bytes: input.into_bytes() }.encoded())]);
            heard(&mut app, &mut taken, |got| outcome(got, 4).is_some());
            let started = std::time::Instant::now();
            while std::fs::read(&output).ok().as_deref() != Some(b"/fixture/session-agent") {
                assert!(started.elapsed() < std::time::Duration::from_secs(5), "the login shell received its socket");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        drop(app);
        server.join().unwrap().unwrap();
        assert_eq!(std::env::var_os("SSH_AUTH_SOCK"), inherited, "the helper never adopts the session environment");
    }
}

/// A peer cannot raise the envelope limit (upstream SSHTransportTests testRemoteHelperCannotRaiseTheFrameLimit): a
/// declared length past `LIMIT` breaks the link as soon as the length reads, before any of its body is buffered; one
/// at the limit is an envelope still cut, waited for.
#[test]
fn a_peer_cannot_raise_the_envelope_limit() {
    let declared = |size: u64| { let mut out = Vec::new(); messages::wire::varint(&mut out, size); out };
    let got = |size: u64| { let mut buffer = declared(size); envelopes(&mut buffer).map(|e| (e.len(), buffer.len())).map_err(|e| e.kind()) };
    assert_eq!([LIMIT, LIMIT + 1, u64::MAX].map(got), [Ok((0, declared(LIMIT).len())), Err(io::ErrorKind::InvalidData), Err(io::ErrorKind::InvalidData)]);
}

/// The app's own journal (the linked recorder, `Peer::Journal`) is no peer to bound: it carries what the app records
/// whole (a file the app read, as large as it is; upstream's app wrote its journal itself, never framed), up to a
/// capture record's bound. Every other peer's link still ends at a declared length past `LIMIT`.
#[cfg(feature = "capture")]
#[test]
fn the_journal_reads_what_the_app_records_whole() {
    use std::io::Write;
    let got = |peer: Peer| {
        let (mine, theirs) = UnixStream::pair().unwrap();
        let mut pipe = Pipe::serving(File::from(OwnedFd::from(mine.try_clone().unwrap())), File::from(OwnedFd::from(mine)), peer).unwrap();
        let mut declared = Vec::new();
        messages::wire::varint(&mut declared, LIMIT + 1);
        (&theirs).write_all(&declared).unwrap();
        let ready = crate::io::wait_on(&pipe.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(), Some(10_000));
        pipe.receive(0, &ready).map(|got| got.map(|envelopes| envelopes.len())).map_err(|e| e.kind())
    };
    assert_eq!([Peer::App, Peer::Ssh, Peer::Journal].map(got), [Err(io::ErrorKind::InvalidData), Err(io::ErrorKind::InvalidData), Ok(Some(0))]);
}

/// Envelopes cut anywhere (in two at every offset, a byte at a time) read whole and in order, and an envelope cut at
/// the end waits, kept, for the rest (upstream SSHTransportTests.testFramesSurviveEverySplitAndRejectInvalidLengths on
/// the sized envelopes; bytes that do not read are bytes_that_do_not_read_end_the_link; an unknown kind is kept, not
/// refused, and the link has no size limit).
#[test]
fn envelopes_read_whole_across_every_cut() {
    let frames = vec![call::<commands::PtySend>(0, 0, b"{}".to_vec()),
        Envelope::Notify(EnvelopeNotify { route: 0x1234_5678_9abc, part: commands::FilesOpen::PART, notify: 1, data: (0..=255).collect() }),
        answer(42, Outcome::Ok(Vec::new()))];
    let mut wire = Vec::new();
    frames.iter().for_each(|e| messages::wire::sized(&mut wire, |out| e.write(out)));
    let read = |parts: &[&[u8]]| {
        let (mut buffer, mut got) = (Vec::new(), Vec::new());
        for part in parts { buffer.extend_from_slice(part); got.extend(envelopes(&mut buffer).unwrap()); }
        (got, buffer)
    };
    for at in 0..=wire.len() { assert_eq!(read(&[&wire[..at], &wire[at..]]), (frames.clone(), Vec::new()), "cut at {at}"); }
    assert_eq!(read(&wire.chunks(1).collect::<Vec<_>>()), (frames.clone(), Vec::new()));
    let mut last = Vec::new();
    messages::wire::sized(&mut last, |out| frames[2].write(out));
    assert_eq!(read(&[&wire[..wire.len() - 1]]), (frames[..2].to_vec(), last[..last.len() - 1].to_vec()));
}

/// Written in rounds while the reader drains only part of each round (a pipe full most of the time), every envelope
/// arrives once and in order (upstream SSHTransportTests.testQueuedFramesPreserveOrderAcrossPartialDrainsAndReuse: 30
/// rounds of 300, 250 drained a round).
#[test]
fn envelopes_keep_their_order_across_partial_drains() {
    let (mut reader, writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    let (input, output) = (File::from(OwnedFd::from(writer.try_clone().unwrap())), File::from(OwnedFd::from(writer)));
    let mut pipe = Pipe::new(input, output, None, false).unwrap();
    let (mut expected, mut got, mut buffer, mut chunk, mut waited) = (Vec::new(), Vec::new(), Vec::new(), vec![0; 1 << 16], false);
    let size = |e: &Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| e.write(out)); bytes.len() };
    // Reads no further than the `count`th envelope's end: the rest stays in the pipe.
    let mut drain = |pipe: &mut Pipe, got: &mut Vec<Envelope>, expected: &[Envelope], count: usize| {
        for _ in 0.. {
            if got.len() >= count { break; }
            let ready = crate::io::wait_on(&pipe.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(), Some(0));
            pipe.receive(0, &ready).unwrap();
            let need = expected[got.len()..count].iter().map(size).sum::<usize>() - buffer.len();
            match reader.read(&mut chunk[..need.min(1 << 16)]) {
                Ok(n) => { assert!(n > 0, "the pipe ended"); buffer.extend(&chunk[..n]); got.extend(envelopes(&mut buffer).unwrap()); }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => drop(crate::io::wait_on(&[(reader.as_raw_fd(), true, false)], Some(10))),
                Err(e) => panic!("{e}"),
            }
        }
    };
    for round in 0..30u64 {
        let sent: Vec<_> = (0..300).map(|i| answer(round * 300 + i, Outcome::Ok(vec![i as u8; 1000]))).collect();
        pipe.send(0, sent.clone()).unwrap();
        expected.extend(sent);
        waited |= pipe.queue.len() > 0 || pipe.link.busy();
        let count = got.len() + 250;
        drain(&mut pipe, &mut got, &expected, count);
        assert_eq!(got[..], expected[..got.len()], "round {round}");
    }
    drain(&mut pipe, &mut got, &expected, expected.len());
    assert_eq!((waited, got.len(), got == expected), (true, expected.len(), true));
}

/// Upstream limits.test.rs: saturation refuses the new work, and cancellation/results reclaim its admission.
#[test]
fn requests_are_bounded_and_refusal_cannot_release_an_existing_number() {
    use std::{cell::RefCell,rc::Rc};
    struct Pending(Rc<RefCell<Vec<u64>>>);
    impl Part for Pending {
        fn id(&self)->u16 { commands::FilesRead::PART }
        fn call(&mut self,call:u64,_:u16,_:&[u8],_:u64,_:&mut Out) { self.0.borrow_mut().push(call); }
        fn cancel(&mut self,call:u64,_:u64,out:&mut Out)->bool {out.result(0,call,Outcome::Error("cancelled".into()));true}
    }
    let ran=Rc::new(RefCell::new(Vec::new()));let mut parts:Vec<Box<dyn Part>>=vec![Box::new(Pending(ran.clone()))];
    let mut out=Out{limits:Limits{pending:2,objects:2,route:2},admitted:Some(Default::default()),..Default::default()};
    let request=|number|call::<commands::FilesRead>(0,number,api::FilesReadParams::default().encoded());
    take(&mut parts,request(1),0,&mut out);take(&mut parts,request(2),0,&mut out);
    for number in [1,3] {take(&mut parts,request(number),0,&mut out);}
    let refused=out.take().unwrap();
    assert_eq!(*ran.borrow(),vec![1,2]);assert_eq!(out.admitted.as_ref().unwrap().len(),2);
    assert!(refused.iter().all(|e|matches!(e,Envelope::Result(r) if matches!(&r.outcome,Outcome::Error(why) if why.starts_with("busy:")))));
    assert_eq!(refused.len(),2);
    take(&mut parts,Envelope::Cancel(api::EnvelopeCancel{route:0,call:1}),0,&mut out);
    assert_eq!(out.take().unwrap(),vec![answer(1,Outcome::Error("cancelled".into()))]);
    take(&mut parts,request(4),0,&mut out);assert_eq!(*ran.borrow(),vec![1,2,4]);
    // Results count too: an answer queued but not sent has not released its request's slot.
    out.result(0,2,Outcome::Ok(Vec::new()));take(&mut parts,request(5),0,&mut out);
    assert_eq!(ran.borrow().len(),3);out.take().unwrap();
    take(&mut parts,request(6),0,&mut out);assert_eq!(*ran.borrow(),vec![1,2,4,6]);
}

/// Upstream subscription flood/cancellation: typed objects share the cap, replacing or closing one remains possible.
#[test]
fn state_objects_are_bounded_and_closing_reclaims_room() {
    use std::collections::BTreeSet;
    struct Objects(BTreeSet<u32>);
    impl Part for Objects {
        fn id(&self)->u16 {commands::FilesOpen::PART}
        fn objects(&self)->usize {self.0.len()}
        fn new_object(&self,command:u16,params:&[u8])->bool {
            command==commands::FilesOpen::ID&&api::FilesOpenParams::decode(params).is_some_and(|p|!self.0.contains(&p.object))
        }
        fn call(&mut self,call:u64,command:u16,params:&[u8],_:u64,out:&mut Out) {
            if command==commands::FilesOpen::ID {self.0.insert(api::FilesOpenParams::decode(params).unwrap().object);}
            else {self.0.remove(&api::FilesCloseParams::decode(params).unwrap().object);}
            out.result(0,call,Outcome::Ok(Vec::new()));
        }
    }
    let mut parts:Vec<Box<dyn Part>>=vec![Box::new(Objects(BTreeSet::new()))];
    let mut out=Out{limits:Limits{pending:8,objects:2,route:8},admitted:Some(Default::default()),..Default::default()};
    let open=|number,object|call::<commands::FilesOpen>(0,number,api::FilesOpenParams{object,..Default::default()}.encoded());
    for (number,object) in [(1,1),(2,2),(3,3),(4,1)] {take(&mut parts,open(number,object),0,&mut out);out.take().unwrap();}
    assert_eq!(parts[0].objects(),2);
    take(&mut parts,open(5,3),0,&mut out);
    assert!(matches!(&out.take().unwrap()[..],[Envelope::Result(r)] if matches!(&r.outcome,Outcome::Error(why) if why.starts_with("busy:"))));
    take(&mut parts,call::<commands::FilesClose>(0,6,api::FilesCloseParams{object:1}.encoded()),0,&mut out);out.take().unwrap();
    assert_eq!(parts[0].objects(),1);
    take(&mut parts,open(7,3),0,&mut out);assert_eq!(out.take().unwrap(),vec![answer(7,Outcome::Ok(Vec::new()))]);
    assert_eq!(parts[0].objects(),2);
}

/// A link's heartbeat is its peer's own word (ssh.received on route 0): the same notification on another route is
/// what the peer passes on for someone else (a pane's launcher relays its host on a route of its own), an envelope like
/// any other, and paces nothing here. Before, a host's forged heartbeat through its launcher counted as the launcher's:
/// one that acknowledged more than was sent broke the launcher's link.
#[test]
fn a_heartbeat_on_another_route_is_not_the_peers() {
    use std::io::Write as _;
    let (near, mut far) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut link = pipe(near).unwrap();
    let beat = Notify::Ssh(messages::api::notify::Ssh::Received(messages::api::SshReceived { bytes: 1 << 40 }));
    let (part, id) = beat.id();
    let passed = Envelope::Notify(messages::api::EnvelopeNotify { route: 1, part, notify: id, data: beat.encoded() });
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| passed.write(out));
    far.write_all(&bytes).unwrap();
    assert_eq!(link.receive(0, &[(true, false)]).map_err(|error| error.to_string()), Ok(Some(vec![passed])));
}

/// A host's answer whose objects do not read (an object the app never opened there) used to fail `take`, the
/// reactor's step and so this helper with every local terminal. It ends that host's route only (`fault`), and the
/// other envelopes of the pass go.
#[test]
fn a_hosts_answer_that_does_not_read_faults_its_route_not_this_helper() {
    let mut out = Out::default();
    let read = call::<commands::FilesRead>(7, 11, api::FilesReadParams { object: 1, ..Default::default() }.encoded());
    let Some(Envelope::Call(sent)) = out.numbers.entry(7).or_default().send(0, None, read).unwrap() else { panic!("forwarded") };
    let mut created = Vec::new();
    commands::FilesRead::write_result(&api::FilesReadResult { root: Some(api::StateRoot { object: 99, version: 1, count: 1, root: vec![0; 8] }), ..Default::default() }, &mut created);
    out.envelopes.push(Envelope::Result(EnvelopeResult { route: 7, call: sent.call, outcome: Outcome::Ok(created) }));
    out.envelopes.push(answer(3, Outcome::Ok(Vec::new())));
    assert_eq!(out.take().map_err(|e| e.to_string()), Ok(vec![answer(3, Outcome::Ok(Vec::new()))]));
    assert!(out.faulted.contains_key(&7), "the host's route is faulted: {:?}", out.faulted);
}

/// An envelope larger than the link's other end reads ends that link there (the app ends its link to this
/// helper, and every local terminal with it). None goes: an answer that large becomes an error of its call, a
/// notification that large is dropped (logged); what fits goes as it is.
#[test]
fn nothing_larger_than_the_link_carries_goes() {
    let mut out = Out::default();
    let large = vec![7; LIMIT as usize];
    let notice = |data: Vec<u8>| Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data });
    out.envelopes.extend([answer(1, Outcome::Ok(large.clone())), notice(large), notice(vec![1; 10]), answer(2, Outcome::Ok(vec![1]))]);
    let sent = out.take().unwrap();
    assert!(matches!(&sent[0], Envelope::Result(r) if r.call == 1 && matches!(&r.outcome, Outcome::Error(why) if why.starts_with("too_large"))), "{:?}", sent[0]);
    assert_eq!(&sent[1..], &[notice(vec![1; 10]), answer(2, Outcome::Ok(vec![1]))]);
}

/// A value that large is its object's error where it has one (git state, a chat listing), else its object told as
/// gone or its listing empty and cut, so the app's waiter is answered, never left waiting; it fits the link.
#[test]
fn a_value_larger_than_the_link_carries_is_its_objects_error() {
    use messages::api::{notify, Notify as N};
    let big = "x".repeat(LIMIT as usize);
    let told = |value: N| { let (part, notify) = value.id(); Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() }) };
    let git = N::Git(notify::Git::State(messages::api::GitUpdate { object: 3, version: 9, state: Some(messages::api::GitState::Source(messages::api::GitStateSource { text: big.clone() })), error: None }));
    let text = N::Chat(notify::Chat::Text(messages::api::ChatTextState { object: 5, version: 2, text: Some(big.clone()) }));
    let entry = |n: usize| messages::api::FilesEntry { name: format!("{n:0>200}").into_bytes(), ..Default::default() };
    let listing = N::Files(notify::Files::Listing(messages::api::FilesListingUpdate { object: 4, listing: messages::api::FilesListing { entries: (0..70_000).map(entry).collect(), identity: None }, ..Default::default() }));
    let mut out = Out::default();
    out.envelopes.extend([told(git), told(text), told(listing)]);
    let sent = out.take().unwrap();
    assert_eq!(sent.len(), 3, "each object's waiter is told");
    let read = |e: &Envelope| match e { Envelope::Notify(n) => { assert!(fits(e, LIMIT)); N::read(n.part, n.notify, &n.data).unwrap() } other => panic!("{other:?}") };
    assert!(matches!(read(&sent[0]), N::Git(notify::Git::State(u)) if u.object == 3 && u.version == 9 && u.state.is_none() && u.error.as_deref().is_some_and(|why| why.starts_with("too_large:"))));
    assert!(matches!(read(&sent[1]), N::Chat(notify::Chat::Text(t)) if t.object == 5 && t.text.as_deref().is_some_and(|why| why.starts_with("too_large:"))));
    assert!(matches!(read(&sent[2]), N::Files(notify::Files::Listing(l)) if l.object == 4 && l.truncated && l.listing.entries.is_empty()));
}

/// Each host route has its own pending budget. One host's calls (the app's on its route and this helper's own)
/// filling it refuses further calls on that route only: the app's calls on route 0 (its keystrokes into local panes)
/// and on another host's route still run.
#[test]
fn a_hosts_pending_calls_fill_only_its_own_routes_budget() {
    use std::{cell::RefCell,rc::Rc};
    struct Ran(Rc<RefCell<Vec<u64>>>);
    impl Part for Ran {
        fn id(&self)->u16 { commands::FilesRead::PART }
        fn call(&mut self,call:u64,_:u16,_:&[u8],_:u64,_:&mut Out) { self.0.borrow_mut().push(call); }
    }
    let ran=Rc::new(RefCell::new(Vec::new()));let mut parts:Vec<Box<dyn Part>>=vec![Box::new(Ran(ran.clone()))];
    let mut out=Out{limits:Limits{pending:4,objects:4,route:2},admitted:Some(Default::default()),..Default::default()};
    for number in 1..=2 { out.numbers.entry(7).or_default().call(0, None, call::<commands::PtyHave>(7, crate::relay::RESERVED + number, Vec::new())).unwrap(); }
    out.numbers.entry(8).or_default();
    take(&mut parts,call::<commands::FilesRead>(7,1,Vec::new()),0,&mut out);
    take(&mut parts,call::<commands::FilesRead>(0,2,Vec::new()),0,&mut out);
    let refused=out.take().unwrap();
    assert!(matches!(&refused[..],[Envelope::Result(r)] if r.route==7 && matches!(&r.outcome,Outcome::Error(why) if why.starts_with("busy:"))),"{refused:?}");
    assert_eq!(*ran.borrow(),vec![2],"the app's call on route 0 ran");
}

/// The envelopes waiting at `end` now (none when nothing came).
fn waiting(end: &mut UnixStream) -> Vec<Envelope> {
    use std::io::Read as _;
    end.set_nonblocking(true).unwrap();
    let (mut bytes, mut chunk) = (Vec::new(), [0u8; 1 << 16]);
    loop {
        match end.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e}"),
        }
    }
    envelopes(&mut bytes).unwrap()
}

fn heartbeat(bytes: u64) -> Envelope {
    let (part, notify) = RECEIVED;
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: SshReceived { bytes }.encoded() })
}

fn write_to(end: &mut UnixStream, envelopes: &[Envelope]) -> u64 {
    use std::io::Write as _;
    let mut bytes = Vec::new();
    for envelope in envelopes { messages::wire::sized(&mut bytes, |out| envelope.write(out)); }
    end.write_all(&bytes).unwrap();
    bytes.len() as u64
}

/// A paced link left idle sends nothing after its last exchange (60 s of its clock): it says what it took when
/// something came, never again for nothing; its peer's own heartbeats are no news either.
#[test]
fn an_idle_paced_link_says_nothing() {
    let (mine, mut far) = UnixStream::pair().unwrap();
    let mut link = pipe(mine).unwrap();
    let call = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 99, command: 0, params: vec![7; 30] });
    let mut taken = write_to(&mut far, &[heartbeat(0), call.clone()]);
    assert_eq!(link.receive(0, &[(true, false)]).unwrap(), Some(vec![call]));
    assert_eq!(waiting(&mut far), vec![heartbeat(taken)], "the call is acknowledged at once");
    for now in (100..60_000).step_by(100) {
        assert_eq!(link.deadline(now), None, "an idle link has no timer");
        if now == 30_000 { taken += write_to(&mut far, &[heartbeat(0)]); link.receive(now, &[(true, false)]).unwrap(); }
        link.receive(now, &[(false, false)]).unwrap();
    }
    assert_eq!(waiting(&mut far), vec![], "nothing more: the peer's heartbeat is no news");
    // Files after the idle period: news, acknowledged (at once: the last word was long ago), and then quiet again.
    let file = Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![1; 100] });
    taken += write_to(&mut far, &[file.clone()]);
    assert_eq!(link.receive(60_000, &[(true, false)]).unwrap(), Some(vec![file]));
    assert_eq!((waiting(&mut far), link.deadline(60_000)), (vec![heartbeat(taken)], None));
}

/// What goes after an idle period is still paced: past the window it waits, and the peer's next heartbeat opens it.
#[test]
fn data_after_an_idle_period_is_still_paced() {
    let (mine, mut far) = UnixStream::pair().unwrap();
    let mut link = pipe(mine).unwrap();
    write_to(&mut far, &[heartbeat(0)]);
    link.receive(0, &[(true, false)]).unwrap();
    for now in (100..60_000).step_by(1000) { link.receive(now, &[(false, false)]).unwrap(); }
    let file = |n: u8| Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![n; 1000] });
    link.send(60_000, (0..20).map(file).collect()).unwrap();
    let files = |got: Vec<Envelope>| got.into_iter().filter(|e| Class::of(e) == Class::Files).collect::<Vec<_>>();
    let first = files(waiting(&mut far));
    assert!(!first.is_empty() && first.len() < 20, "within the window: {} of 20", first.len());
    assert_eq!(link.budget(60_000, Class::Files), 0, "the rest waits for the peer");
    write_to(&mut far, &[heartbeat(link.sent)]);
    link.receive(60_050, &[(true, false)]).unwrap();
    for now in (60_050..61_000).step_by(5) { link.receive(now, &[(false, false)]).unwrap(); }
    assert!(!files(waiting(&mut far)).is_empty(), "its heartbeat opened the window");
}

/// Two helpers on one channel, each paced by the other: one exchange, then nothing more for a minute; neither answers
/// the other's heartbeat.
#[test]
fn two_helpers_do_not_answer_each_others_heartbeats() {
    let (a, b) = UnixStream::pair().unwrap();
    let (mut near, mut far) = (pipe(a).unwrap(), pipe(b).unwrap());
    let call = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 99, command: 0, params: vec![7; 30] });
    near.send(0, vec![call.clone()]).unwrap();
    let mut got = Vec::new();
    let sent = |link: &Pipe| link.sent;
    let mut before = (0, 0);
    let ready = |link: &Pipe| {
        let fds: Vec<_> = link.descriptors().into_iter().map(|(fd, read, write)| (fd.host().unwrap(), read, write)).collect();
        crate::io::wait_on(&fds, Some(0))
    };
    for now in (1..60_000).step_by(20) {
        let r = ready(&far);
        got.extend(far.receive(now, &r).unwrap().unwrap());
        let r = ready(&near);
        near.receive(now, &r).unwrap();
        if now > 10_000 && before == (0, 0) { before = (sent(&near), sent(&far)); }
    }
    assert_eq!(got, vec![call]);
    assert_eq!((sent(&near), sent(&far)), before, "nothing was said after the first ten seconds");
    assert_eq!((near.deadline(60_000), far.deadline(60_000)), (None, None));
}

/// An end that only acknowledges what comes (a long download: a heartbeat for each run of files) keeps its window
/// open: the other end says nothing back for heartbeats, and those are not in flight for this end's pace.
#[test]
fn unsaid_heartbeats_do_not_close_the_window() {
    let (mine, mut far) = UnixStream::pair().unwrap();
    let mut link = pipe(mine).unwrap();
    write_to(&mut far, &[heartbeat(0)]);
    link.receive(0, &[(true, false)]).unwrap();
    let file = Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![1; 1000] });
    for n in 0..500u64 {
        write_to(&mut far, &[file.clone()]);
        link.receive(n * 10 + 1, &[(true, false)]).unwrap();
        link.receive(n * 10 + 6, &[(false, false)]).unwrap();
        waiting(&mut far);
    }
    assert!(link.sent > FLOOR as u64, "its heartbeats alone are more than the floor window: {}", link.sent);
    let call = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 99, command: 0, params: vec![7; 30] });
    link.send(5_000, vec![call.clone()]).unwrap();
    assert_eq!(waiting(&mut far), vec![call], "the call goes at once");
}

/// A newer state waits behind its stream's state in flight; until the peer's heartbeat nothing can go, so the link asks for no pass (it polled with no timeout for the whole round trip).
#[test]
fn a_state_waiting_behind_one_in_flight_asks_for_no_pass() {
    let (mine, mut far) = UnixStream::pair().unwrap();
    let mut link = pipe(mine).unwrap();
    write_to(&mut far, &[heartbeat(0)]);
    link.receive(0, &[(true, false)]).unwrap();
    let state = |version| { let notify = api::Notify::Pty(api::notify::Pty::State(api::PtyUpdate { object: 1, version, ..Default::default() }));
        let (part, id) = notify.id(); Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() }) };
    for now in (0..3000).step_by(10) { link.receive(now, &[(false, false)]).unwrap(); }
    link.send(3000, vec![state(1)]).unwrap();
    link.send(3001, vec![state(2)]).unwrap();
    assert_eq!(link.queue.len(), 1, "the newer state waits for the peer");
    let due = (3001..3101).filter(|now| { link.receive(*now, &[(false, false)]).unwrap(); link.deadline(*now).is_some_and(|at| at <= *now) }).count();
    assert_eq!(due, 0, "a zero timeout {due} of 100 ms with nothing to send");
}
