use super::*;
use crate::ssh::{Channel, Connection, Future, Lease, Transport};
use messages::api::{PermissionDecision, SshTransport, SshTransportOpenssh};

/// A host that connects at once (ordinary consent: nothing starts there) and opens no terminals.
struct Ordinary;
impl Transport for Ordinary {
    fn exec(&self, _: String) -> Future<Channel> { Box::pin(async { Err(io::Error::other("no commands")) }) }
    fn connect(&self) -> Future<Connection> {
        Box::pin(async {
            let (lease, events) = Lease::new(|| {}, || Ok(()))?;
            // Its backend never ends while the test runs.
            std::mem::forget(events);
            Ok(Connection { lease, open: Box::new(|_, _, _, _| Box::pin(async { Err(io::Error::other("no terminals")) })) })
        })
    }
}

fn ordinary(_: &SshOpenParams, _: Ask) -> io::Result<Box<dyn Transport>> { Ok(Box::new(Ordinary)) }

#[test]
fn route_exhaustion_keeps_the_last_allocation_and_rejects_reuse() {
    let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
    ssh.next = u64::MAX - 1;
    ssh.start(1, SshOpenParams::default(), Try::Plain(String::new())).unwrap();
    let error = ssh.start(2, SshOpenParams::default(), Try::Plain(String::new())).unwrap_err();
    assert_eq!((ssh.next, ssh.opening.keys().copied().collect::<Vec<_>>(), ssh.hosts.keys().copied().collect::<Vec<_>>(), error.kind(), error.to_string()),
        (u64::MAX, vec![u64::MAX - 1], Vec::new(), io::ErrorKind::Other, "SSH routes exhausted".to_string()));
}

/// A route's own failure (as kept for its end: a cleanup that failed) was that route's end: the part's release still
/// completes, the helper's exit is not failed by it.
#[test]
fn a_routes_failure_does_not_fail_the_release() {
    let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
    ssh.errors.insert(3, "Broken pipe (os error 32)".into());
    assert_eq!(ssh.release(crate::parts::Close::End, 0, &mut Out::default()).map_err(|e| e.to_string()), Ok(true));
}

#[cfg(feature = "capture")]
fn opened(route: u64, given: bool) -> Ssh {
    let (stream, _peer) = UnixStream::pair().unwrap();
    let mut ssh = Ssh::replay(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, route, Box::new(surface::pipe(stream).unwrap())).unwrap();
    ssh.hosts.get_mut(&route).unwrap().given = given;
    ssh
}

/// One pass of the part as the reactor runs it: its step (a close of an owned route is answered once the route's
/// release is done: 2958b527), then what the pass sends (a route's end after what came on it: ab8dc5bc).
#[cfg(feature = "capture")]
fn pass(ssh: &mut Ssh, out: &mut Out) -> Vec<Envelope> {
    let ready = vec![(false, false); ssh.descriptors().len()];
    ssh.step(0, &ready, out).unwrap();
    out.test_take().unwrap()
}

#[cfg(feature = "capture")]
fn closed(call: u64, route: u64) -> Envelope {
    Envelope::Result(EnvelopeResult { route: 0, call, outcome: if route == 0 { Outcome::Ok(Vec::new()) } else { Outcome::Error(format!("route {route} is not open")) } })
}

/// A route's published end does not refuse the closes the app sent before it heard that end: each is answered as done.
#[cfg(feature = "capture")]
#[test]
fn published_end_accepts_close_before_its_notification_is_delivered() {
    let (mut ssh, mut out) = (opened(7, true), Out::default());
    ssh.gone(7, Some("ended".into()), 0, &mut out);
    let mut said = Out::default();
    said.end(7, Some(&Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 7, why: "ended".into(), ..Default::default() }))));
    assert_eq!(pass(&mut ssh, &mut out), said.test_take().unwrap());
    for call in [1, 2] { ssh.call(call, commands::SshClose::ID, &SshRoute { route: 7, ..Default::default() }.encoded(), 0, &mut out); }
    assert_eq!((pass(&mut ssh, &mut out), ssh.hosts.is_empty()), (vec![closed(1, 0), closed(2, 0)], true));
}

/// Upstream (MobileTransport HostConnection: a host key changed at a rekey is not retried): a route whose
/// channel ended for good (`Exit::Refused`, helper/ssh's in-process transport at a rekey) says so in its ssh.ended, with what
/// ssh said; an ordinary loss does not.
#[cfg(feature = "capture")]
#[test]
fn a_route_whose_channel_ended_for_good_says_it_was_refused() {
    for (exit, said, refused) in [(crate::ssh::Exit::Refused, "The host key changed during the connection. Connect again to check it against the trusted key.", true),
                                  (crate::ssh::Exit::Lost, "the connection was lost", false)] {
        let (mut ssh, mut out) = (opened(7, true), Out::default());
        let (lease, events) = Lease::new(|| {}, || Ok(())).unwrap();
        events.stderr(said.as_bytes());
        events.finish(exit);
        let (channel, _peer) = UnixStream::pair().unwrap();
        let input = std::fs::File::from(std::os::fd::OwnedFd::from(channel.try_clone().unwrap()));
        let output = std::fs::File::from(std::os::fd::OwnedFd::from(channel));
        ssh.hosts.get_mut(&7).unwrap().remote = Remote::Channel(surface::Pipe::new(input, output, Some(lease), true).unwrap());
        ssh.gone(7, Some("the host's link ended".into()), 0, &mut out);
        let mut ended = Out::default();
        ended.end(7, Some(&Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 7, why: format!("the host's link ended: {said}"), refused }))));
        assert_eq!(pass(&mut ssh, &mut out), ended.test_take().unwrap(), "{said}");
    }
}

/// Two closes of one owned route share its one end: both are answered once its release is done.
#[cfg(feature = "capture")]
#[test]
fn concurrent_close_requests_share_the_owned_route_end() {
    let (mut ssh, mut out) = (opened(7, true), Out::default());
    for call in [1, 2] { ssh.call(call, commands::SshClose::ID, &SshRoute { route: 7, ..Default::default() }.encoded(), 0, &mut out); }
    assert_eq!((pass(&mut ssh, &mut out), ssh.hosts.is_empty()), (vec![closed(1, 0), closed(2, 0)], true));
}

#[cfg(feature = "capture")]
#[test]
fn unconfirmed_unknown_and_malformed_routes_remain_errors() {
    let (mut ssh, mut out) = (opened(7, false), Out::default());
    let mut expected = Vec::new();
    for (call, route) in [(1, 7), (2, 0), (3, 6), (4, 8), (5, u64::MAX)] {
        ssh.call(call, commands::SshClose::ID, &SshRoute { route, ..Default::default() }.encoded(), 0, &mut out);
        expected.push(Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Error(format!("route {route} is not open")) }));
    }
    ssh.gone(7, None, 0, &mut out);
    ssh.call(6, commands::SshClose::ID, &SshRoute { route: 7, ..Default::default() }.encoded(), 0, &mut out);
    expected.push(Envelope::Result(EnvelopeResult { route: 0, call: 6, outcome: Outcome::Error("route 7 is not open".into()) }));
    ssh.call(7, commands::SshClose::ID, &[0xff], 0, &mut out);
    expected.push(Envelope::Result(EnvelopeResult { route: 0, call: 7, outcome: Outcome::Error("ssh.close params do not read".into()) }));
    assert_eq!(out.envelopes, expected);
}

/// A route this helper published and ended is its own to close; another helper instance never owned it.
#[cfg(feature = "capture")]
#[test]
fn ended_route_ownership_does_not_cross_helper_instances() {
    let (mut first, mut out) = (opened(7, true), Out::default());
    first.gone(7, None, 0, &mut out);
    first.call(1, commands::SshClose::ID, &SshRoute { route: 7, ..Default::default() }.encoded(), 0, &mut out);
    let mut heard = pass(&mut first, &mut out);
    let mut second = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
    second.call(2, commands::SshClose::ID, &SshRoute { route: 7, ..Default::default() }.encoded(), 0, &mut out);
    heard.extend(pass(&mut second, &mut out));
    assert_eq!(heard, [closed(1, 0), closed(2, 7)]);
}

/// Owned ends are kept as ranges: ending 5, 6 and 8 grants closes of exactly those, never of 7 between them.
#[cfg(feature = "capture")]
#[test]
fn adjacent_owned_ends_never_grant_the_unpublished_gaps() {
    let (mut ssh, mut out) = (opened(5, true), Out::default());
    for route in [6, 8] { ssh.hosts.extend(std::mem::take(&mut opened(route, true).hosts)); }
    for route in [5, 6, 8] { ssh.gone(route, None, 0, &mut out); }
    for route in 4..10 { ssh.call(route, commands::SshClose::ID, &SshRoute { route, ..Default::default() }.encoded(), 0, &mut out); }
    let mut heard = pass(&mut ssh, &mut out);
    heard.sort_by_key(|envelope| if let Envelope::Result(result) = envelope { result.call } else { 0 });
    assert_eq!(heard, (4..10).map(|route| closed(route, if [5, 6, 8].contains(&route) { 0 } else { route })).collect::<Vec<_>>());
}

/// An opening that ended is answered without waiting for anything else to wake the reactor: the part is stepped again
/// when one of its descriptors is ready or its deadline came (surface.rs `pass`), and here nothing else runs (the
/// iPhone's linked helper has no timers of other parts: an ordinary host's ssh.open waited out its opening's minute).
/// Time passes only when the reactor would sleep.
#[test]
fn an_ordinary_opening_is_answered_once_it_ended() {
    let params = SshOpenParams { destination: "host".into(), transport: SshTransport::Openssh(SshTransportOpenssh { command: Vec::new() }),
        permission: Some(PermissionDecision { capabilities: Some(Vec::new()) }), pipe: Some(true), ..Default::default() };
    let (mut ssh, mut out, mut now) = (Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap(), Out::default(), 0);
    ssh.call(1, commands::SshOpen::ID, &params.encoded(), now, &mut out);
    let answered = |out: &Out| out.envelopes.iter().filter_map(|e| match e { Envelope::Result(r) if r.call == 1 => Some(r.outcome.clone()), _ => None }).next();
    for _ in 0..100 {
        if answered(&out).is_some() { break }
        let fds = ssh.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>();
        let deadline = ssh.deadline(now);
        // A wait of the reactor; one it would sleep longer than 10 s ends there, as if its deadline came.
        let ready = crate::io::wait_on(&fds, Some(deadline.map_or(10_000, |at| at.saturating_sub(now).min(10_000))));
        if !ready.iter().any(|r| r.0 || r.1) { now = deadline.unwrap_or(now).max(now); }
        ssh.step(now, &ready, &mut out).unwrap();
    }
    let route = SshRoute { route: 1, host: None, transport: HostTransport::SSH, reason: None };
    assert_eq!((now, answered(&out)), (0, Some(Outcome::Ok(route.encoded()))));
}

/// Discovery uses the recorded foreground sample, including a launcher's child-parent relation. A socket found by
/// scanning does not keep a previous attachment alive: only a current foreground candidate or connected host does.
#[cfg(all(feature = "capture", feature = "local"))]
#[test]
fn discovery_keeps_only_sampled_foreground_attempts() {
    if isolation::isolated() { return; }
    let panes = crate::ssh::Panes::default();
    panes.borrow_mut().foreground.insert(7, vec![crate::process::Snapshot {process:api::SshProcess{pid:3_000_001,..Default::default()},parent:3_000_002,tty:7,group:1,foreground:1,uid:1}]);
    let tape = crate::tape::Tape::record();
    tape.value("ssh/find", "sockets", Vec::new(), || Ok(Sockets(vec![(7, 3_000_001, false, None), (7, 3_000_002, false, None), (7, 3_000_003, false, None)]))).unwrap();
    let replay = crate::tape::Tape::replay(tape.take().into_iter().map(|row| (0, row)).collect());
    let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, panes).unwrap().taped(replay.clone(), crate::io::Inputs::new(replay));
    ssh.tried.extend([3_000_001, 3_000_002, 3_000_003, 3_000_004]);
    ssh.find(0, true);
    assert_eq!(ssh.tried, BTreeSet::from([3_000_001, 3_000_002]));
}

#[cfg(feature = "capture")]
#[test]
fn launcher_observation_keeps_identity_and_reads_older_rows() {
    use crate::tape::Row;
    let process = api::SshProcess { pid: 17, executable: "/bin/helper".into(), seconds: 12, microseconds: 34 };
    let value = Sockets(vec![(8, 17, true, Some(process.clone()))]);
    assert_eq!(Sockets::read(&value.row()).unwrap().0, value.0);
    use crate::value as v;
    let old = v::list(vec![v::list(vec![v::unsigned(8), v::unsigned(17), v::boolean(true)])]).encoded();
    assert_eq!(Sockets::read(&old).unwrap().0, vec![(8, 17, true, None)]);
}

/// A part's calls on a pane login's UDP route while this side takes the route over (the login said its terminal ended):
/// what it calls meanwhile waits here, not on the login's stream, and the takeover waits for what it called through the
/// login before; a route that ends before it settles answers each waiting call lost.
#[test]
fn calls_held_while_a_route_is_taken_over_from_its_login_are_lost_when_it_ends_first() {
    struct Caller { calls: std::rc::Rc<std::cell::RefCell<Vec<u32>>>, heard: std::rc::Rc<std::cell::RefCell<Vec<Envelope>>> }
    impl Part for Caller {
        fn id(&self) -> u16 { commands::MuxOpen::PART }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, out: &mut Out) { out.result(0, call, Outcome::Unsupported) }
        fn step(&mut self, _: u64, _: &[(bool, bool)], out: &mut Out) -> io::Result<()> {
            for object in self.calls.borrow_mut().drain(..) { out.call(7, commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object, key: api::MuxKey::Backends }.encoded()); }
            Ok(())
        }
        fn heard(&mut self, _: u64, envelope: Envelope, _: u64, _: &mut Out) -> Vec<Envelope> { self.heard.borrow_mut().push(envelope); Vec::new() }
    }
    // The login's side of the link: what came (calls renumbered for the link), and what it says.
    let frame = |envelope: Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| envelope.write(out)); bytes };
    let came = |login: &mut UnixStream| {
        let (mut bytes, mut buffer) = (Vec::new(), [0; 1 << 16]);
        for _ in 0.. { match login.read(&mut buffer) { Ok(n) if n > 0 => bytes.extend_from_slice(&buffer[..n]), _ => break } }
        surface::exchange(&mut bytes).unwrap().into_iter().map(|e| match e { Envelope::Call(c) => (c.call, c.command), other => panic!("{other:?}") }).collect::<Vec<_>>()
    };
    let start = || {
        let (calls, heard) = (std::rc::Rc::new(std::cell::RefCell::new(Vec::new())), std::rc::Rc::new(std::cell::RefCell::new(Vec::new())));
        let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
        let (stream, login) = UnixStream::pair().unwrap();
        login.set_nonblocking(true).unwrap();
        let pane = Pane { pid: std::process::id(), launcher: None, shell: None, tty: 0, scope: SshDestination::default(), consent: None, destination: String::new(), said: true,
            questions: BTreeMap::new(), terminal: Some(1), master: None, hidden: None, handover: None };
        ssh.hosts.insert(7, Opened { retained: None, client: None, remote: Remote::Attached(surface::pipe(stream).unwrap()), capabilities: Vec::new(), preflight: None, trying: None,
            host: None, transport: Some(HostTransport::UDP), reason: None, asked: 0, by: None, open: None, pane: Some(pane), given: true, failed: None, rtt: None, again: None, ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
        let reactor = surface::Reactor::new(vec![Box::new(Caller { calls: calls.clone(), heard: heard.clone() }), Box::new(ssh)], surface::Peer::App);
        (reactor, login, calls, heard)
    };
    let step = |reactor: &mut surface::Reactor| { let ready = crate::io::wait_on(&reactor.descriptors().iter().map(|(fd, r, w)| Ok((fd.host()?, *r, *w))).collect::<io::Result<Vec<_>>>().unwrap(), Some(0)); reactor.step(0, Vec::new(), &ready, |_| usize::MAX).unwrap() };
    let ended = Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 0, terminal: None, transport: HostTransport::UDP, ..Default::default() }));
    let (part, id) = ended.id();
    let ended = frame(Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: ended.encoded() }));
    for answered in [false, true] {
        let (mut reactor, mut login, calls, heard) = start();
        // Called through the login, then its terminal ends; called while it is taken over.
        calls.borrow_mut().push(1);
        step(&mut reactor);
        assert_eq!(came(&mut login), vec![(1, commands::MuxOpen::ID)]);
        login.write_all(&ended).unwrap();
        step(&mut reactor);
        calls.borrow_mut().extend([2, 3]);
        step(&mut reactor);
        assert_eq!(came(&mut login), Vec::new(), "nothing goes through the login before its call is answered");
        // The login's call answered: the takeover starts, here unable to reach the host (no address of its scope's),
        // so the route ends; or the login ends first. Either way the held calls never went through the login.
        let lost = |n| Envelope::Result(EnvelopeResult { route: 7, call: crate::relay::RESERVED + n, outcome: Outcome::Error("lost".into()) });
        let expected = if answered {
            login.write_all(&frame(Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(Vec::new()) }))).unwrap();
            step(&mut reactor);
            assert_eq!(came(&mut login), Vec::new());
            vec![Envelope::Result(EnvelopeResult { route: 7, call: crate::relay::RESERVED, outcome: Outcome::Ok(Vec::new()) }), lost(1), lost(2)]
        } else {
            // Shut, not only dropped: a child another test forks meanwhile holds the login's end until it execs.
            login.shutdown(std::net::Shutdown::Both).unwrap();
            drop(login);
            step(&mut reactor);
            vec![lost(0), lost(1), lost(2)]
        };
        assert_eq!(heard.borrow().clone(), expected, "each call is answered: its own result, else lost");
    }
}

/// A call through a pane login's UDP route still unanswered when the login's terminal ends holds the takeover only for
/// what the route's round trip bounds (its first-sample RTO, RFC 6298 2.2: 3 RTT, and the link's ack delay; here RTT
/// 100 ms: 325 ms): then the route is taken over anyway (udp.open goes out), and the long call still answers. A call
/// that takes long (a held tmux, a slow file) never stalls the route, nor is it lost.
#[test]
fn a_takeover_waits_for_earlier_calls_only_a_few_round_trips_and_they_still_answer() {
    struct Caller { calls: std::rc::Rc<std::cell::RefCell<Vec<u32>>>, heard: std::rc::Rc<std::cell::RefCell<Vec<Envelope>>> }
    impl Part for Caller {
        fn id(&self) -> u16 { commands::MuxOpen::PART }
        fn call(&mut self, call: u64, _: u16, _: &[u8], _: u64, out: &mut Out) { out.result(0, call, Outcome::Unsupported) }
        fn step(&mut self, _: u64, _: &[(bool, bool)], out: &mut Out) -> io::Result<()> {
            for object in self.calls.borrow_mut().drain(..) { out.call(7, commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object, key: api::MuxKey::Backends }.encoded()); }
            Ok(())
        }
        fn heard(&mut self, _: u64, envelope: Envelope, _: u64, _: &mut Out) -> Vec<Envelope> { self.heard.borrow_mut().push(envelope); Vec::new() }
    }
    // The login's side of the link: the calls that came (numbered for the link), and what it says.
    let frame = |envelope: Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| envelope.write(out)); bytes };
    let came = |login: &mut UnixStream| {
        let (mut bytes, mut buffer) = (Vec::new(), [0; 1 << 16]);
        for _ in 0.. { match login.read(&mut buffer) { Ok(n) if n > 0 => bytes.extend_from_slice(&buffer[..n]), _ => break } }
        surface::exchange(&mut bytes).unwrap().into_iter().map(|e| match e { Envelope::Call(c) => (c.call, c.command), other => panic!("{other:?}") }).collect::<Vec<_>>()
    };
    let (calls, heard) = (std::rc::Rc::new(std::cell::RefCell::new(Vec::new())), std::rc::Rc::new(std::cell::RefCell::new(Vec::new())));
    let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
    let (stream, mut login) = UnixStream::pair().unwrap();
    login.set_nonblocking(true).unwrap();
    // Its scope names a host this side's ssh reaches directly, so the takeover can start.
    let scope = SshDestination { executable: "/usr/bin/ssh".into(), destination: "127.0.0.1".into(), options: vec!["-F".into(), "/dev/null".into()], ..Default::default() };
    let pane = Pane { pid: std::process::id(), launcher: None, shell: None, tty: 0, scope, consent: None, destination: String::new(), said: true,
        questions: BTreeMap::new(), terminal: Some(1), master: None, hidden: None, handover: None };
    ssh.hosts.insert(7, Opened { retained: None, client: None, remote: Remote::Attached(surface::pipe(stream).unwrap()), capabilities: Vec::new(), preflight: None, trying: None,
        host: None, transport: Some(HostTransport::UDP), reason: None, asked: 0, by: None, open: None, pane: Some(pane), given: true, failed: None, rtt: Some(100), again: None, ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
    let mut reactor = surface::Reactor::new(vec![Box::new(Caller { calls: calls.clone(), heard: heard.clone() }), Box::new(ssh)], surface::Peer::App);
    let mut step = |now: u64| { let ready = crate::io::wait_on(&reactor.descriptors().iter().map(|(fd, r, w)| Ok((fd.host()?, *r, *w))).collect::<io::Result<Vec<_>>>().unwrap(), Some(0)); reactor.step(now, Vec::new(), &ready, |_| usize::MAX).unwrap() };
    let ended = Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 0, terminal: None, transport: HostTransport::UDP, ..Default::default() }));
    let (part, id) = ended.id();
    calls.borrow_mut().push(1);
    step(0);
    let before = came(&mut login);
    login.write_all(&frame(Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: ended.encoded() }))).unwrap();
    step(0);
    step(324);
    let waiting = came(&mut login);
    step(325);
    let taking = came(&mut login);
    login.write_all(&frame(Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(Vec::new()) }))).unwrap();
    step(326);
    assert_eq!((before, waiting, taking, heard.borrow().clone()), (vec![(1, commands::MuxOpen::ID)], Vec::new(), vec![(OWN, commands::UdpOpen::ID)],
        vec![Envelope::Result(EnvelopeResult { route: 7, call: crate::relay::RESERVED, outcome: Outcome::Ok(Vec::new()) })]));
}

/// A pane login's UDP route 7 (`with`: its carrier retained), its terminal shown, in a reactor with the ssh part alone; the test plays the login on a
/// socket pair. `settle` is the reactor's own loop without new I/O: it steps again while it is due (8 passes at most, so
/// one that is due forever fails), and gives all the app heard.
struct Login { reactor: surface::Reactor, login: UnixStream }
impl Login {
    fn new() -> Self { Self::with(None) }
    fn with(retained: Option<Retained>) -> Self {
        let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
        let (stream, login) = UnixStream::pair().unwrap();
        login.set_nonblocking(true).unwrap();
        let pane = Pane { pid: std::process::id(), launcher: None, shell: None, tty: 0, scope: SshDestination::default(), consent: None, destination: String::new(), said: true,
            questions: BTreeMap::new(), terminal: Some(1), master: None, hidden: None, handover: None };
        ssh.hosts.insert(7, Opened { retained, client: None, remote: Remote::Attached(surface::pipe(stream).unwrap()), capabilities: Vec::new(), preflight: None, trying: None,
            host: None, transport: Some(HostTransport::UDP), reason: None, asked: 0, by: None, open: None, pane: Some(pane), given: true, failed: None, rtt: None, again: None, ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
        Login { reactor: surface::Reactor::new(vec![Box::new(ssh)], surface::Peer::App), login }
    }
    fn settle(&mut self, now: u64, envelopes: Vec<Envelope>) -> Vec<Envelope> {
        let mut heard = Vec::new();
        let mut envelopes = Some(envelopes);
        for _ in 0..8 {
            let Some(envelopes) = envelopes.take().or_else(|| self.reactor.deadline(now).filter(|at| *at <= now).map(|_| Vec::new())) else { return heard };
            let ready = crate::io::wait_on(&self.reactor.descriptors().iter().map(|(fd, r, w)| Ok((fd.host()?, *r, *w))).collect::<io::Result<Vec<_>>>().unwrap(), Some(0));
            heard.extend(self.reactor.step(now, envelopes, &ready, |_| usize::MAX).unwrap());
        }
        panic!("still due after 8 passes: {heard:?}")
    }
    fn say(&mut self, envelope: Envelope) {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| envelope.write(out));
        self.login.write_all(&bytes).unwrap();
    }
    /// The calls that came to the login (numbered for its link).
    fn came(&mut self) -> Vec<(u64, u16)> {
        let (mut bytes, mut buffer) = (Vec::new(), [0; 1 << 16]);
        for _ in 0.. { match self.login.read(&mut buffer) { Ok(n) if n > 0 => bytes.extend_from_slice(&buffer[..n]), _ => break } }
        surface::exchange(&mut bytes).unwrap().into_iter().map(|e| match e { Envelope::Call(c) => (c.call, c.command), other => panic!("{other:?}") }).collect()
    }
    /// The app calls `calls` through the login, then its terminal ends (the app hears so); then the app calls `held` while
    /// it is taken over.
    fn handing(calls: &[u64], held: u64) -> Self {
        let mut login = Login::new();
        assert_eq!(login.settle(0, calls.iter().map(|n| app(*n)).collect()), Vec::new());
        assert_eq!(login.came(), (1..=calls.len() as u64).map(|n| (n, commands::MuxOpen::ID)).collect::<Vec<_>>());
        let ended = Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 0, terminal: None, transport: HostTransport::UDP, ..Default::default() }));
        let (part, id) = ended.id();
        login.say(Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: ended.encoded() }));
        let opened = Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 7, pid: std::process::id(), transport: HostTransport::UDP, ..Default::default() }));
        let (part, id) = opened.id();
        assert_eq!(login.settle(0, Vec::new()), vec![Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: opened.encoded() })]);
        assert_eq!(login.settle(0, vec![app(held)]), Vec::new());
        assert_eq!(login.came(), Vec::new(), "nothing goes through the login before what it owes is answered");
        login
    }
}
fn app(call: u64) -> Envelope {
    Envelope::Call(api::EnvelopeCall { route: 7, call, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID, params: api::MuxOpenParams { features: None, object: call as u32, key: api::MuxKey::Backends }.encoded() })
}
fn answer(route: u64, call: u64, outcome: Outcome) -> Envelope { Envelope::Result(EnvelopeResult { route, call, outcome }) }
fn ended(why: &str) -> Envelope {
    let end = Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 7, why: why.into(), ..Default::default() }));
    let (part, id) = end.id();
    Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: end.encoded() })
}
/// The bound of a takeover's wait before a round trip is measured (Opened::handed).
const BOUND: u64 = 3 * crate::udp::conn::CONFIG.srtt + crate::udp::conn::CONFIG.ack_delay;

/// Once the login answered what it owed (the app's call), the app hears that answer, and the takeover runs without
/// anything new coming (here it cannot reach a host, its scope names no address: the route ends, the held call lost).
/// Until then nothing is due before the wait's bound.
#[test]
fn a_takeover_is_due_once_its_login_answered_what_it_owed() {
    let mut login = Login::handing(&[11], 12);
    assert_eq!(login.reactor.deadline(0), Some(BOUND));
    login.say(answer(0, 1, Outcome::Ok(Vec::new())));
    assert_eq!(login.settle(0, Vec::new()), vec![answer(7, 11, Outcome::Ok(Vec::new())), ended("ssh -G does not say where it connects"), answer(7, 12, Outcome::Error("lost".into()))]);
}

/// The login's answer comes in the pass its wait reaches the bound: it is still the app's answer, not lost with the
/// route the takeover ends.
#[test]
fn an_answer_in_the_pass_a_takeover_reaches_its_bound_is_heard() {
    let mut login = Login::handing(&[11], 12);
    login.say(answer(0, 1, Outcome::Ok(Vec::new())));
    assert_eq!(login.settle(BOUND, Vec::new()), vec![answer(7, 11, Outcome::Ok(Vec::new())), ended("ssh -G does not say where it connects"), answer(7, 12, Outcome::Error("lost".into()))]);
}

/// A route that ends in the pass that read an answer to an app's call (here the login answers, then says its route
/// ended): the app hears that answer; only what was never answered is lost.
#[test]
fn a_route_that_ends_after_an_answer_in_the_same_pass_still_gives_it() {
    let mut login = Login::new();
    assert_eq!(login.settle(0, vec![app(11), app(12)]), Vec::new());
    assert_eq!(login.came(), vec![(1, commands::MuxOpen::ID), (2, commands::MuxOpen::ID)]);
    login.say(answer(0, 1, Outcome::Ok(Vec::new())));
    let bye = Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why: "bye".into(), ..Default::default() }));
    let (part, id) = bye.id();
    login.say(Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: bye.encoded() }));
    assert_eq!(login.settle(0, Vec::new()), vec![answer(7, 11, Outcome::Ok(Vec::new())), ended("bye"), answer(7, 12, Outcome::Error("lost".into()))]);
}

/// Two calls owed, one answered: its answer is heard, nothing is taken over and nothing is due before the bound;
/// once the second is answered, the takeover runs.
#[test]
fn a_takeover_owed_two_answers_waits_for_both() {
    let mut login = Login::handing(&[11, 13], 12);
    login.say(answer(0, 1, Outcome::Ok(Vec::new())));
    assert_eq!(login.settle(0, Vec::new()), vec![answer(7, 11, Outcome::Ok(Vec::new()))]);
    assert_eq!((login.came(), login.reactor.deadline(0)), (Vec::new(), Some(BOUND)));
    login.say(answer(0, 2, Outcome::Ok(Vec::new())));
    assert_eq!(login.settle(0, Vec::new()), vec![answer(7, 13, Outcome::Ok(Vec::new())), ended("ssh -G does not say where it connects"), answer(7, 12, Outcome::Error("lost".into()))]);
}

/// What came on a route in the pass it ends is heard before its end, notifications as answers (here one of a part this
/// helper does not have, as it came: a shell's last output on `exit` is such); on a live route it is heard all the same.
#[test]
fn a_notification_before_the_end_in_the_same_pass_is_heard() {
    let seen = |route| Envelope::Notify(api::EnvelopeNotify { route, part: 78, notify: 0, data: vec![9] });
    let mut live = Login::new();
    live.say(seen(crate::view::HOSTED));
    assert_eq!(live.settle(0, Vec::new()), vec![seen(7)]);
    let mut login = Login::new();
    assert_eq!(login.settle(0, vec![app(11)]), Vec::new());
    assert_eq!(login.came(), vec![(1, commands::MuxOpen::ID)]);
    login.say(seen(crate::view::HOSTED));
    let bye = Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why: "bye".into(), ..Default::default() }));
    let (part, id) = bye.id();
    login.say(Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: bye.encoded() }));
    assert_eq!(login.settle(0, Vec::new()), vec![seen(7), ended("bye"), answer(7, 11, Outcome::Error("lost".into()))]);
}

/// A retained carrier its launcher detached (RETAIN answered) ends the route the app had: an answer that came before
/// in that read is heard, then the end, and each call still unanswered is lost.
#[test]
fn a_detached_carrier_answers_what_came_then_loses_the_rest() {
    let mut login = Login::with(Some(Retained { owed: 0, detached: false, selected: None, joining: true, carrier: None, #[cfg(feature = "local")] auth: None, #[cfg(feature = "local")] replacing: None, #[cfg(feature = "local")] master: None }));
    assert_eq!(login.settle(0, vec![app(11), app(12)]), Vec::new());
    assert_eq!(login.came(), vec![(1, commands::MuxOpen::ID), (2, commands::MuxOpen::ID)]);
    login.say(answer(0, 1, Outcome::Ok(Vec::new())));
    login.say(answer(0, RETAIN, Outcome::Ok(Vec::new())));
    assert_eq!(login.settle(0, Vec::new()), vec![answer(7, 11, Outcome::Ok(Vec::new())), ended("the SSH carrier detached"), answer(7, 12, Outcome::Error("lost".into()))]);
}

/// Where a login's ssh connects (`ssh -G`) is kept on the tape: a replay answers what the recording's ssh said and never
/// runs ssh again (its configuration and the host's names are gone by then: SSHConfigurationIntegrationTests replayed
/// "ssh -G does not say where it connects" and ended a route the recording kept). An answer that names no address
/// replays as the same reason.
#[cfg(all(feature = "local", feature = "capture"))]
#[test]
fn a_logins_ssh_destination_replays_as_recorded() {
    use crate::{tape::Tape, value};
    // An executable that says nothing: run live, it would answer "ssh -G does not say where it connects".
    let prefix = ["/bin/false".to_string()];
    let args = value::list(["/bin/false", "host"].map(value::text).to_vec()).encoded();
    let row = |output: Vec<u8>| captures::trace::Record { section: "ssh/udp.7".into(), clock: 0, op: "peer".into(), args: args.clone(), sequence: 0, output, error: None };
    let recorded = Tape::replay(vec![(0, row(value::map(vec![("address", value::text("192.0.2.7"))]).encoded()))]);
    assert_eq!(scoped(&recorded, "ssh/udp.7", &prefix, "host"), Ok("192.0.2.7".parse().unwrap()));
    let live = Tape::record();
    let why = scoped(&live, "ssh/udp.7", &prefix, "host");
    assert_eq!(why, Err("ssh -G does not say where it connects".to_string()));
    let replayed = Tape::replay(live.take().into_iter().map(|row| (0, row)).collect());
    assert_eq!(scoped(&replayed, "ssh/udp.7", &prefix, "host"), why);
}

/// Review r3 F3, upstream 0.1.10 SSHHostSessionDriver.establish (the helper's start and its greeting alike: a final
/// `lossError` is thrown, not retried nor opened plain): a direct opening whose helper started (its start line came) but
/// whose connection ended for good before it greeted (`Exit::Refused`: a host key changed at a key re-exchange,
/// helper/ssh transport.rs `Events`) is refused, as one before its start line is (bootstrap.rs `lost`): ssh.open says
/// so, and nothing starts again. An ordinary loss there is still started once more (`Try::Last`).
#[test]
fn a_connection_ended_for_good_before_the_greeting_refuses_the_open() {
    let changed = "The host key changed during the connection (the server presented a different host key at a key re-exchange). Connect again to check it against the trusted key.";
    for (exit, said, refused) in [(crate::ssh::Exit::Refused, changed, true), (crate::ssh::Exit::Lost, "the connection was lost", false)] {
        let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
        let (lease, events) = Lease::new(|| {}, || Ok(())).unwrap();
        events.stderr(said.as_bytes());
        events.finish(exit);
        // The helper's channel, past its start line: its output ends before any greeting.
        let (channel, peer) = UnixStream::pair().unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let input = std::fs::File::from(std::os::fd::OwnedFd::from(channel.try_clone().unwrap()));
        let output = std::fs::File::from(std::os::fd::OwnedFd::from(channel));
        let params = SshOpenParams { destination: "host".into(), ..Default::default() };
        ssh.hosts.insert(7, Opened { retained: None, client: None, remote: Remote::Channel(surface::Pipe::new(input, output, Some(lease), true).unwrap()),
            capabilities: Vec::new(), preflight: None, trying: None, host: None, transport: None, reason: None, asked: 0, by: Some(60_000), open: Some(3),
            pane: None, given: false, failed: None, rtt: None, again: Some((params, true)), ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
        ssh.next = 8;
        let mut out = Out::default();
        let fds = ssh.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
        let ready = crate::io::wait_on(&fds, Some(5_000));
        ssh.step(0, &ready, &mut out).unwrap();
        let answered = out.envelopes.iter().any(|e| matches!(e, Envelope::Result(r) if r.call == 3));
        if refused {
            assert_eq!((out.envelopes.clone(), ssh.opening.keys().copied().collect::<Vec<_>>(), ssh.hosts.is_empty()),
                (vec![Envelope::Result(EnvelopeResult { route: 0, call: 3, outcome: Outcome::Error(format!("refused: {said}")) })], Vec::new(), true), "{said}");
        } else {
            assert_eq!((answered, ssh.opening.keys().copied().collect::<Vec<_>>(), ssh.hosts.is_empty()), (false, vec![8], true), "{said}");
        }
    }
}

/// F3: a final transport loss before greeting must not become plain SSH when buffered
/// bytes make the greeting reader report a framing error before it observes EOF.
#[test]
fn review_f3_final_loss_with_buffered_invalid_greeting_refuses_the_open() {
    use std::io::Write;
    let said = "The host key changed during the connection.";
    let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
    let (lease, events) = Lease::new(|| {}, || Ok(())).unwrap();
    events.stderr(said.as_bytes());
    let (channel, mut peer) = UnixStream::pair().unwrap();
    // This is a real stream with buffered bytes followed by EOF, not a synthetic readiness error.
    peer.write_all(&[0xff; 16]).unwrap();
    peer.shutdown(std::net::Shutdown::Write).unwrap();
    events.finish(crate::ssh::Exit::Refused);
    let input = std::fs::File::from(std::os::fd::OwnedFd::from(channel.try_clone().unwrap()));
    let output = std::fs::File::from(std::os::fd::OwnedFd::from(channel));
    let params = SshOpenParams { destination: "host".into(), ..Default::default() };
    ssh.hosts.insert(7, Opened { retained: None, client: None, remote: Remote::Channel(surface::Pipe::new(input, output, Some(lease), true).unwrap()),
        capabilities: Vec::new(), preflight: None, trying: None, host: None, transport: None, reason: None, asked: 0, by: Some(60_000), open: Some(3),
        pane: None, given: false, failed: None, rtt: None, again: Some((params, true)), ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
    ssh.next = 8;
    let mut out = Out::default();
    let fds = ssh.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
    let ready = crate::io::wait_on(&fds, Some(5_000));
    ssh.step(0, &ready, &mut out).unwrap();
    let opening = ssh.opening.iter().map(|(route, opening)| (*route, opening.reason.clone())).collect::<Vec<_>>();
    assert_eq!((out.envelopes.clone(), opening, ssh.hosts.is_empty()),
        (vec![Envelope::Result(EnvelopeResult { route: 0, call: 3, outcome: Outcome::Error(format!("refused: {said}")) })], Vec::new(), true));
}

/// Upstream 5c2a590 (0.1.10 SSHHostSessionDriver.establish: "whatever the step reported, this is a loss"), each way a
/// direct opening's setup ends after the helper's start line and before its greeting, here with a greeting that does not
/// read (bytes, then the channel's end) or a bare end: once ssh's connection is gone (its completion says so), that is
/// the connection's end, not what the greeting's reader said. A loss is started once more (`Try::Last`), as at a bare
/// end; a cancelled one starts nothing more and ssh.open says so, as before the start line (bootstrap.rs `lost`). An
/// ssh that ended with a status (its connection served the helper to its end) still opens as plain SSH saying why.
#[test]
fn a_greeting_cut_by_the_connections_end_is_that_end() {
    use std::io::Write;
    use crate::ssh::Exit;
    let unread = || Some("the link's envelopes do not read".to_string());
    let refused = |words: &str| vec![Envelope::Result(EnvelopeResult { route: 0, call: 3, outcome: Outcome::Error(format!("refused: {words}")) })];
    for (bytes, exit, envelopes, opening) in [
        (true, Exit::Lost, Vec::new(), vec![(8, None)]),
        (true, Exit::Cancelled, refused("operation interrupted"), Vec::new()),
        (false, Exit::Cancelled, refused("operation interrupted"), Vec::new()),
        (true, Exit::Status(1), Vec::new(), vec![(8, unread())]),
    ] {
        let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
        let (lease, events) = Lease::new(|| {}, || Ok(())).unwrap();
        events.stderr(b"the connection was lost");
        let (channel, mut peer) = UnixStream::pair().unwrap();
        if bytes { peer.write_all(&[0xff; 16]).unwrap(); }
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        events.finish(exit.clone());
        let input = std::fs::File::from(std::os::fd::OwnedFd::from(channel.try_clone().unwrap()));
        let output = std::fs::File::from(std::os::fd::OwnedFd::from(channel));
        let params = SshOpenParams { destination: "host".into(), ..Default::default() };
        ssh.hosts.insert(7, Opened { retained: None, client: None, remote: Remote::Channel(surface::Pipe::new(input, output, Some(lease), true).unwrap()),
            capabilities: Vec::new(), preflight: None, trying: None, host: None, transport: None, reason: None, asked: 0, by: Some(60_000), open: Some(3),
            pane: None, given: false, failed: None, rtt: None, again: Some((params, true)), ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
        ssh.next = 8;
        let mut out = Out::default();
        let fds = ssh.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
        let ready = crate::io::wait_on(&fds, Some(5_000));
        ssh.step(0, &ready, &mut out).unwrap();
        let started = ssh.opening.iter().map(|(route, opening)| (*route, opening.reason.clone())).collect::<Vec<_>>();
        assert_eq!((out.envelopes.clone(), started, ssh.hosts.is_empty()), (envelopes, opening, true), "{bytes} {exit:?}");
    }
}
/// Upstream greet waits up to exitWait (2 seconds) for completion before deciding
/// a greeting read failure is helper-only. Drive the next reactor turn explicitly:
/// the final completion arrives immediately after the first nonblocking pass.
/// No product line is changed and no clock delay/sleep is used.
#[test]
fn review_f3_final_completion_on_next_turn_must_not_have_opened_plain_ssh() {
    use std::io::Write;
    let said = "The host key changed during the connection.";
    let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
    let (lease, events) = Lease::new(|| {}, || Ok(())).unwrap();
    events.stderr(said.as_bytes());
    let (channel, mut peer) = UnixStream::pair().unwrap();
    peer.write_all(&[0xff; 16]).unwrap();
    peer.shutdown(std::net::Shutdown::Write).unwrap();
    let input = std::fs::File::from(std::os::fd::OwnedFd::from(channel.try_clone().unwrap()));
    let output = std::fs::File::from(std::os::fd::OwnedFd::from(channel));
    let params = SshOpenParams { destination: "host".into(), ..Default::default() };
    ssh.hosts.insert(7, Opened { retained: None, client: None, remote: Remote::Channel(surface::Pipe::new(input, output, Some(lease), true).unwrap()),
        capabilities: Vec::new(), preflight: None, trying: None, host: None, transport: None, reason: None, asked: 0, by: Some(60_000), open: Some(3),
        pane: None, given: false, failed: None, rtt: None, again: Some((params, true)), ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
    ssh.next = 8;
    let mut out = Out::default();
    let fds = ssh.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
    let ready = crate::io::wait_on(&fds, Some(5_000));
    let begun = std::time::Instant::now();
    ssh.step(0, &ready, &mut out).unwrap();
    let elapsed = begun.elapsed();
    // A genuinely still-running helper may become plain only after exitWait.
    // Such a blocking implementation exercises the running-helper control,
    // not the within-exitWait completion ordering exercised below.
    if elapsed >= std::time::Duration::from_secs(2) {
        eprintln!("classification took {elapsed:?}; exercising running-helper fallback control");
        let opening = ssh.opening.iter().map(|(route, opening)| (*route, opening.reason.clone())).collect::<Vec<_>>();
        assert_eq!((out.envelopes.clone(), opening, ssh.hosts.is_empty()),
            (Vec::new(), vec![(8, Some("the link's envelopes do not read".to_string()))], true));
        return;
    }
    let premature = ssh.opening.iter().map(|(route, opening)| (*route, opening.reason.clone())).collect::<Vec<_>>();
    events.finish(crate::ssh::Exit::Refused);
    eprintln!("final completion delivered after {elapsed:?}; opening already selected: {premature:?}");
    assert!(premature.is_empty(), "F3: plain SSH admitted before final completion inside exitWait: {premature:?}");
    let fds = ssh.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
    let ready = crate::io::wait_on(&fds, Some(5_000));
    ssh.step(elapsed.as_millis().max(1) as u64, &ready, &mut out).unwrap();
    assert_eq!((out.envelopes.clone(), ssh.opening.keys().copied().collect::<Vec<_>>(), ssh.hosts.is_empty()),
        (vec![Envelope::Result(EnvelopeResult { route: 0, call: 3, outcome: Outcome::Error(format!("refused: {said}")) })], Vec::new(), true));
}

/// Upstream 0.1.10 SSHHostSessionDriver.greet (`end(of:within: exitWait)`): a greeting that does not read while ssh still
/// runs waits up to 2 s (`exitWait`) for ssh's end, which says whose failure it is: still running then, the helper is
/// running but not answering (plain SSH saying why); ended meanwhile, as an end before the greeting (a loss starts once
/// more, a cancel is refused, a status is the helper's: plain SSH).
#[test]
fn a_greeting_that_does_not_read_waits_for_ssh_to_end() {
    use std::io::Write;
    use crate::ssh::Exit;
    let unread = || Some("the link's envelopes do not read".to_string());
    for (exit, at, waiting, envelopes, opening) in [
        (None, 2_000 - 1, true, Vec::new(), Vec::new()),
        (None, 2_000, false, Vec::new(), vec![(8, unread())]),
        (Some(Exit::Lost), 1, false, Vec::new(), vec![(8, None)]),
        (Some(Exit::Cancelled), 1, false, vec![Envelope::Result(EnvelopeResult { route: 0, call: 3, outcome: Outcome::Error("refused: operation interrupted".into()) })], Vec::new()),
        (Some(Exit::Status(1)), 1, false, Vec::new(), vec![(8, unread())]),
    ] {
        let mut ssh = Ssh::new(crate::ssh::Provider { open: std::sync::Arc::new(ordinary), ..Default::default() }, Default::default()).unwrap();
        let (lease, events) = Lease::new(|| {}, || Ok(())).unwrap();
        events.stderr(b"the connection was lost");
        let (channel, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(&[0xff; 16]).unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let input = std::fs::File::from(std::os::fd::OwnedFd::from(channel.try_clone().unwrap()));
        let output = std::fs::File::from(std::os::fd::OwnedFd::from(channel));
        let params = SshOpenParams { destination: "host".into(), ..Default::default() };
        ssh.hosts.insert(7, Opened { retained: None, client: None, remote: Remote::Channel(surface::Pipe::new(input, output, Some(lease), true).unwrap()),
            capabilities: Vec::new(), preflight: None, trying: None, host: None, transport: None, reason: None, asked: 0, by: Some(60_000), open: Some(3),
            pane: None, given: false, failed: None, rtt: None, again: Some((params, true)), ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
        ssh.next = 8;
        let mut out = Out::default();
        let mut pass = |ssh: &mut Ssh, now: u64, timeout: u64| {
            let fds = ssh.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
            let ready = crate::io::wait_on(&fds, Some(timeout));
            ssh.step(now, &ready, &mut out).unwrap();
        };
        pass(&mut ssh, 0, 5_000);
        assert_eq!((ssh.opening.len(), ssh.hosts.len(), ssh.deadline(0)), (0, 1, Some(2_000)), "{exit:?} {at}: nothing chosen while ssh runs");
        if let Some(exit) = exit.clone() { events.finish(exit); }
        pass(&mut ssh, at, if exit.is_some() { 5_000 } else { 0 });
        let started = ssh.opening.iter().map(|(route, opening)| (*route, opening.reason.clone())).collect::<Vec<_>>();
        assert_eq!((out.envelopes.clone(), started, ssh.hosts.is_empty()), (envelopes, opening, !waiting), "{exit:?} {at}");
    }
}
