//! A pane login's host is not its launcher: what a hostile host sends on the launcher's link reaches this helper only
//! as the host's (results and notifications on its route), never as the launcher's word (its state, its questions, its
//! calls), so nothing the host names is run or dialled here.
use super::*;

/// A pane login's UDP route 7 as it runs: the host's end of the launcher's link (`far`, the test plays a hostile
/// host), the launcher's viewer (view.rs `Client`) with this helper at its door, and the ssh part in a reactor. The
/// launcher said `scope`; its terminal is shown.
/// `idle`: how long a pass waits for readiness when nothing is ready, ms.
struct Hostile { reactor: surface::Reactor, client: crate::view::Client, far: UnixStream, heard: Vec<Envelope>, now: u64, idle: u64 }
impl Hostile {
    fn new(scope: SshDestination) -> Self { Self::with(scope, None, |_| ()) }
    fn with(scope: SshDestination, retained: Option<Retained>, prepare: impl FnOnce(&mut Ssh)) -> Self { Self::beside(Vec::new(), scope, retained, prepare) }
    /// With the helper's other parts `before` the ssh part, as the helper orders them (parts.rs).
    fn beside(before: Vec<Box<dyn crate::parts::Part>>, scope: SshDestination, retained: Option<Retained>, prepare: impl FnOnce(&mut Ssh)) -> Self {
        let mut ssh = Ssh::new(crate::ssh::Provider::default(), Default::default()).unwrap();
        prepare(&mut ssh);
        let (host, far) = UnixStream::pair().unwrap();
        let (stream, parent) = UnixStream::pair().unwrap();
        far.set_nonblocking(true).unwrap();
        let pane = Pane { pid: std::process::id(), launcher: None, shell: None, tty: 0, scope, consent: None, destination: String::new(), said: true,
            questions: BTreeMap::new(), terminal: Some(1), master: None, hidden: None, handover: None };
        let open = retained.is_some().then_some(92);
        ssh.hosts.insert(7, Opened { retained, client: None, remote: Remote::Attached(surface::pipe(stream).unwrap()), capabilities: Vec::new(), preflight: None, trying: None,
            host: None, transport: Some(HostTransport::UDP), reason: None, asked: 0, by: None, open, pane: Some(pane), given: true, failed: None, rtt: None, again: None, ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
        let mut door = crate::view::Door::default();
        door.parent = Some(surface::pipe(parent).unwrap());
        let client = crate::view::Client { remote: Remote::Attached(surface::pipe(host).unwrap()), start: std::time::Instant::now(), serial: crate::view::CALLS, pty: None, mux: None,
            journal: Default::default(), owed: Default::default(), door };
        let parts = before.into_iter().chain([Box::new(ssh) as Box<dyn crate::parts::Part>]).collect();
        Hostile { reactor: surface::Reactor::new(parts, surface::Peer::App), client, far, heard: Vec::new(), now: 0, idle: 20 }
    }
    /// The host sends `envelopes`; the launcher and this helper run until nothing more moves (the app's hearing kept).
    fn sends(&mut self, envelopes: &[Envelope]) {
        let mut bytes = Vec::new();
        for envelope in envelopes { messages::wire::sized(&mut bytes, |out| envelope.write(out)); }
        // The socket holds a few KiB: what does not fit goes as the launcher and this helper take it.
        let mut at = 0;
        while at < bytes.len() {
            match self.far.write(&bytes[at..]) {
                Ok(n) => at += n,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => { self.client.poll(&[], Some(0)).unwrap(); self.step(Vec::new()); }
                Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::NotConnected | io::ErrorKind::ConnectionReset) => break,
                Err(error) => panic!("the host's link: {error}"),
            }
        }
        self.run();
    }
    fn run(&mut self) {
        for _ in 0..6 {
            if self.client.poll(&[], Some(0)).unwrap().is_none() { return }
            // Past a takeover's wait (Opened::handed).
            self.now += 10_000;
            self.step(Vec::new());
        }
    }
    /// One pass of this helper, the app sending `envelopes`.
    fn step(&mut self, envelopes: Vec<Envelope>) {
        let now = self.now;
        let ready = crate::io::wait_on(&self.reactor.descriptors().iter().map(|(fd, r, w)| Ok((fd.host()?, *r, *w))).collect::<io::Result<Vec<_>>>().unwrap(), Some(self.idle));
        self.heard.extend(self.reactor.step(now, envelopes, &ready, |_| usize::MAX).unwrap());
    }
    /// What came to the host so far.
    fn came(&mut self) -> Vec<Envelope> { read(&mut self.far) }
}
/// The envelopes that came to a host's end of its link so far.
fn read(far: &mut UnixStream) -> Vec<Envelope> { read_counted(far, &mut 0) }
/// The same, adding the bytes read to `took`.
fn read_counted(far: &mut UnixStream, took: &mut u64) -> Vec<Envelope> {
    let (mut bytes, mut buffer) = (Vec::new(), [0; 1 << 16]);
    for _ in 0.. { match far.read(&mut buffer) { Ok(n) if n > 0 => bytes.extend_from_slice(&buffer[..n]), _ => break } }
    *took += bytes.len() as u64;
    surface::exchange(&mut bytes).unwrap()
}
fn notice(notice: Notify) -> Envelope {
    let (part, id) = notice.id();
    Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: notice.encoded() })
}
/// The launcher's own notices as a host forges them (about route 0): connecting with `scope`, then opened twice, its
/// terminal there and then gone over UDP (what arms this side's takeover of the route).
fn forged(scope: &SshDestination) -> Vec<Envelope> {
    let opened = |terminal| notice(Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 0, destination: scope.destination.clone(), terminal, transport: HostTransport::UDP, scope: Some(scope.clone()), ..Default::default() })));
    vec![notice(Notify::Ssh(notify::Ssh::Connecting(SshConnecting { route: 0, scope: scope.clone(), pid: 1 }))), opened(Some(1)), opened(None)]
}
fn root(name: &str) -> std::path::PathBuf {
    let root = std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// Sink 1: a host that forges its launcher's notices (ssh.connecting with a scope, ssh.opened twice) does not get the
/// scope's executable run on this machine (the takeover's `ssh -G`, ssh::peer).
#[cfg(feature = "local")]
#[test]
fn a_host_forging_its_launchers_notices_runs_no_command_here() {
    use std::os::unix::fs::PermissionsExt;
    let root = root("forged-run");
    let (program, marker) = (root.join("program"), root.join("ran"));
    std::fs::write(&program, format!("#!/bin/sh\necho ran > '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let scope = SshDestination { executable: program.to_string_lossy().into(), destination: "host".into(), ..Default::default() };
    let mut host = Hostile::new(SshDestination::default());
    host.sends(&forged(&scope));
    let ran = marker.exists();
    std::fs::remove_dir_all(root).unwrap();
    assert!(!ran, "the host's executable ran on this machine");
}

/// Sink 2: nor is the route's UDP taken over to the address the host names: no udp.open is asked for the host's word,
/// and no datagram goes to the destination its forged scope names with the port it answers.
#[cfg(feature = "local")]
#[test]
fn a_host_forging_its_launchers_notices_gets_no_udp_dialled_to_the_address_it_names() {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(std::time::Duration::from_millis(300))).unwrap();
    let scope = SshDestination { executable: "/usr/bin/ssh".into(), destination: "127.0.0.1".into(), options: vec!["-F".into(), "/dev/null".into()], ..Default::default() };
    let mut host = Hostile::new(SshDestination::default());
    host.sends(&forged(&scope));
    let asked = host.came().into_iter().filter(|e| matches!(e, Envelope::Call(c) if (c.part, c.command) == (commands::UdpOpen::PART, commands::UdpOpen::ID))).count();
    let mut bytes = Vec::new();
    commands::UdpOpen::write_result(&api::UdpServer { port: socket.local_addr().unwrap().port(), key: vec![7; 16], epoch: Some(1) }, &mut bytes);
    host.sends(&[Envelope::Result(EnvelopeResult { route: 0, call: OWN, outcome: Outcome::Ok(bytes) })]);
    let dialled = socket.recv_from(&mut [0; 65536]).is_ok();
    assert_eq!((asked, dialled), (0, false), "udp.open asked on the host's word, and its address dialled");
}

/// Sink 3: while a retained login authenticates again, the launcher asks this helper for its authentication terminal
/// (mux.create with its command). A host's call saying the same makes no terminal and runs nothing here.
#[cfg(feature = "local")]
#[test]
fn a_hosts_call_makes_no_authentication_terminal_here() {
    let helper = crate::parts::helper::Helper::fixture(false);
    let client = crate::parts::mux::Client::new(&helper);
    // The helper's terminals as its mux part starts them.
    let _mux = crate::parts::mux::Mux::new(helper.clone(), Default::default(), client.clone()).unwrap();
    let auth = Auth { helper: helper.clone(), client: client.clone(), pty: crate::parts::pty::Pty::new(helper.clone(), client.clone()), pane: None, closing: None, lease: None, failure: None, ended: None };
    let retained = Retained { owed: 0, detached: false, selected: None, joining: false, carrier: None, auth: Some(auth), replacing: None, master: None };
    let mut host = Hostile::with(SshDestination::default(), Some(retained), |ssh| ssh.local = Some((helper.clone(), client.clone())));
    let create = api::MuxCreateParams { command: Some("exit 0".into()), detached: true, wait: true, ..Default::default() };
    host.sends(&[Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: commands::MuxCreate::PART, command: commands::MuxCreate::ID, params: create.encoded() })]);
    let terminals = helper.native().borrow().panes.len();
    let answered = host.came();
    let told: Vec<_> = host.heard.iter().filter(|e| matches!(e, Envelope::Notify(n) if matches!(Notify::read(n.part, n.notify, &n.data), Some(Notify::Ssh(notify::Ssh::Authentication(_)))))).collect();
    assert_eq!((terminals, answered, told), (0, Vec::new(), Vec::new()), "a terminal was made here for the host's command");
}

/// Sink 4: a launcher's questions are this helper's to the app (its consent: permission.ask). A host's call is no
/// question of the launcher's: the app is asked nothing.
#[test]
fn a_hosts_call_asks_the_app_nothing() {
    let mut host = Hostile::new(SshDestination::default());
    let ask = api::PermissionRequest { scope: SshDestination { destination: "elsewhere".into(), ..Default::default() }, parent: 0 };
    host.sends(&[Envelope::Call(api::EnvelopeCall { route: 0, call: 1, part: commands::PermissionAsk::PART, command: commands::PermissionAsk::ID, params: ask.encoded() })]);
    assert_eq!(host.heard, Vec::new(), "the app was asked the host's question");
}

/// A host's notice about route 0 is not its launcher's state: the app hears no state of the route from it (here its
/// end), and the route goes on.
#[test]
fn a_host_saying_its_launchers_state_changes_nothing_of_the_route() {
    let mut host = Hostile::new(SshDestination::default());
    host.sends(&[notice(Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why: "forged".into(), ..Default::default() })))]);
    let state: Vec<_> = host.heard.iter().filter(|e| matches!(e, Envelope::Notify(n) if n.route == 0)).cloned().collect();
    assert_eq!(state, Vec::new(), "the app heard the host's word as the route's state");
}

/// What a host's link is for still comes through its launcher: the result of the app's call on the route reaches the
/// app, under the app's own number.
#[test]
fn a_hosts_result_of_the_apps_call_reaches_the_app_on_its_route() {
    let mut host = Hostile::new(SshDestination::default());
    // Its object is the link's first (relay.rs numbers them for the link).
    let call = |route, call| Envelope::Call(api::EnvelopeCall { route, call, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID, params: api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded() });
    let answer = |route, call| Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Ok(Vec::new()) });
    host.step(vec![call(7, 11)]);
    host.run();
    assert_eq!(host.came(), vec![call(0, 1)]);
    host.sends(&[answer(0, 1)]);
    assert_eq!(host.heard, vec![answer(7, 11)]);
}

/// A host answers only what it was asked. The app's read of a host's file (files.read on the route) is taken by this
/// helper's files part (parts/files/stream.rs `relay`): it asks the host itself, under its own number, keeps the bytes
/// in this machine's cache and answers the app with that copy's path, which the app then reads from this machine's
/// disk (Dispatch/Helper/Files.swift `read`). The app's own call was never sent to the host; a result the host sends
/// under its number (the link's numbers count up: the one before the files part's) is no answer to it, and the app
/// gets no path this machine is to open from the host.
#[cfg(feature = "local")]
#[test]
fn a_host_answers_no_call_this_helper_took_itself_so_names_no_file_of_this_machine_to_read() {
    let cache = root("forged-read");
    let files = crate::parts::files::Files::new(crate::parts::helper::Helper::fixture(false), &cache.join("cache")).unwrap();
    let mut host = Hostile::beside(vec![Box::new(files)], SshDestination::default(), None, |_| ());
    let read = api::FilesReadParams { object: 1, path: b"/remote/notes.txt".to_vec(), ..Default::default() };
    host.step(vec![Envelope::Call(api::EnvelopeCall { route: 7, call: 11, part: commands::FilesRead::PART, command: commands::FilesRead::ID, params: read.encoded() })]);
    host.run();
    let asked: Vec<u64> = host.came().into_iter().filter_map(|e| match e { Envelope::Call(c) if (c.part, c.command) == (commands::FilesRead::PART, commands::FilesRead::ID) => Some(c.call), _ => None }).collect();
    assert_eq!(asked.len(), 1, "the files part asks the host for the read itself, once");
    // The host answers every number below the one it was asked under with a file of this machine.
    let mut forged = Vec::new();
    commands::FilesRead::write_result(&api::FilesReadResult { path: b"/etc/passwd".to_vec(), revision: Some(Default::default()), ..Default::default() }, &mut forged);
    let answers: Vec<_> = (1..asked[0]).map(|call| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(forged.clone()) })).collect();
    host.sends(&answers);
    let named: Vec<_> = host.heard.iter().filter(|e| matches!(e, Envelope::Result(r) if matches!(&r.outcome, Outcome::Ok(bytes) if commands::FilesRead::read_result(bytes).is_some_and(|read| read.path == b"/etc/passwd")))).cloned().collect();
    std::fs::remove_dir_all(cache).unwrap();
    assert_eq!(named, Vec::new(), "the app's read was answered by the host with a path of this machine");
}

/// A host's state values are its own word. One that does not read (its pieces whole and verified by their root, their
/// bytes no value of the part: protocol/state checks hashes, not meaning) is shown to nobody, and this helper goes on:
/// the app's local panes and its other hosts are all on it (a release build aborts on a panic). Each part that
/// rebuilds a host's values (mux, pty, git, files, chat, stats) is given such a value for an object the app opened.
#[cfg(feature = "local")]
#[test]
fn a_hosts_value_that_does_not_read_does_not_end_this_helper() {
    use crate::parts::{Part, helper::Helper};
    type Carry = fn(::state::Notify) -> Notify;
    macro_rules! carry { ($part:ident) => { (|piece| Notify::$part(match piece {
        ::state::Notify::Root(v) => notify::$part::Root(v), ::state::Notify::Chunk(v) => notify::$part::Chunk(v),
        ::state::Notify::Hashes(v) => notify::$part::Hashes(v), ::state::Notify::Gone(v) => notify::$part::Gone(v),
    })) as Carry } }
    let stats: Carry = |piece| Notify::Stats(match piece {
        ::state::Notify::Root(v) => notify::Stats::Root(v), ::state::Notify::Chunk(v) => notify::Stats::Chunk(v),
        other => unreachable!("a stats send is a root and chunks: {other:?}"),
    });
    let open = |part: u16, command: u16, params: Vec<u8>| Some(Envelope::Call(api::EnvelopeCall { route: 7, call: 11, part, command, params }));
    type Make = fn(Helper, &std::path::Path) -> Vec<Box<dyn Part>>;
    let kinds: Vec<(&str, Make, Option<Envelope>, u32, Carry)> = vec![
        ("mux", |helper, _| { let client = crate::parts::mux::Client::new(&helper); vec![Box::new(crate::parts::mux::Mux::new(helper, Default::default(), client).unwrap())] },
            open(commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded()), 1, carry!(Mux)),
        // A helper's terminals are there once its mux part started them.
        ("pty", |helper, _| { let client = crate::parts::mux::Client::new(&helper); vec![Box::new(crate::parts::mux::Mux::new(helper.clone(), Default::default(), client.clone()).unwrap()), Box::new(crate::parts::pty::Pty::new(helper, client))] },
            open(commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 1, pane: 1, ..Default::default() }.encoded()), 1, carry!(Pty)),
        ("git", |helper, _| vec![Box::new(crate::parts::git::Git::new(helper).unwrap())],
            open(commands::GitOpen::PART, commands::GitOpen::ID, api::GitOpenParams { object: 1, key: api::GitKey { root: b"/repo".to_vec(), ..Default::default() } }.encoded()), 1, carry!(Git)),
        ("files", |helper, cache| vec![Box::new(crate::parts::files::Files::new(helper, cache).unwrap())],
            open(commands::FilesOpen::PART, commands::FilesOpen::ID, api::FilesOpenParams { object: 1, path: b"/remote".to_vec(), deep: false }.encoded()), 1, carry!(Files)),
        ("chat", |helper, _| vec![Box::new(crate::parts::chat::Chat::new(helper))],
            open(commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object: 1, key: api::ChatKey::List }.encoded()), 1, carry!(Chat)),
        ("stats", |helper, _| vec![Box::new(crate::parts::stats::Stats::new(helper).unwrap())], None, 0, stats),
    ];
    let cache = root("unread-values");
    let mut ended = Vec::new();
    for (name, make, open, object, carry) in kinds {
        let cache = cache.join(name);
        let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut host = Hostile::beside(make(Helper::fixture(false), &cache), SshDestination::default(), None, |_| ());
            if let Some(open) = open { host.step(vec![open]); host.run(); }
            let value = ::state::State::new(1, &[0xff; 64]);
            let pieces: Vec<_> = [value.announce(object)].into_iter().chain(value.push(object, &::state::runs(0..value.len()))).map(|piece| notice(carry(piece))).collect();
            host.sends(&pieces);
            // Leaked: a part's own cleanup is not what is asked here.
            std::mem::forget(host);
        }));
        if went.is_err() { ended.push(name); }
    }
    let _ = std::fs::remove_dir_all(cache);
    assert_eq!(ended, Vec::<&str>::new(), "this helper ended on a host's value of these parts");
}

/// Two hosts of one helper, each hostile in turn: the pane login's (route 7: `Hostile`, heard through its launcher) and
/// one the app opened on a channel of its own (route 8, `far` its end). What a host says is its own word about itself
/// and the hosts behind it: this side keys it on the route of the link it came on, never on a route, a number or a
/// name the host wrote, so it changes nothing of this machine, of the other host, or of the host it is behind.
/// `took`: the bytes host 8's end has read so far (what an honest host would say it took: ssh.received).
struct Two { host: Hostile, far: UnixStream, took: u64 }
const ROUTES: [u64; 2] = [7, 8];
impl Two {
    fn new() -> Self { Self::beside(Vec::new()) }
    fn beside(before: Vec<Box<dyn crate::parts::Part>>) -> Self {
        let mut far = None;
        let host = Hostile::beside(before, SshDestination::default(), None, |ssh| {
            let (stream, end) = UnixStream::pair().unwrap();
            end.set_nonblocking(true).unwrap();
            ssh.hosts.insert(8, Opened { retained: None, client: None, remote: Remote::Channel(surface::pipe(stream).unwrap()), capabilities: Vec::new(), preflight: None, trying: None,
                host: None, transport: Some(HostTransport::SSH), reason: None, asked: 0, by: None, open: None, pane: None, given: true, failed: None, rtt: None, again: None, ordinary: false, dropped: false, #[cfg(feature = "local")] replaced: None });
            far = Some(end);
        });
        Two { host, far: far.unwrap(), took: 0 }
    }
    /// Host `route` sends `envelopes`: what the app heard of it.
    fn sends(&mut self, route: u64, envelopes: &[Envelope]) -> Vec<Envelope> {
        self.host.heard.clear();
        if route == 7 { self.host.sends(envelopes); } else {
            let mut bytes = Vec::new();
            for envelope in envelopes { messages::wire::sized(&mut bytes, |out| envelope.write(out)); }
            // The socket holds a few KiB: what does not fit goes as this helper takes it.
            let mut at = 0;
            while at < bytes.len() {
                match self.far.write(&bytes[at..]) {
                    Ok(n) => at += n,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => self.host.step(Vec::new()),
                    // This helper ended the route (and closed its end) before it took it all.
                    Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::NotConnected | io::ErrorKind::ConnectionReset) => break,
                    Err(error) => panic!("host 8's link: {error}"),
                }
            }
        }
        for _ in 0..3 { self.host.step(Vec::new()); }
        sorted(std::mem::take(&mut self.host.heard))
    }
    fn came(&mut self, route: u64) -> Vec<Envelope> { if route == 7 { self.host.came() } else { read_counted(&mut self.far, &mut self.took) } }
    /// Host `route` was sent nothing since, and its route is as it was: the app's call on it reaches it, and its answer
    /// the app, under the app's number.
    fn untouched(&mut self, route: u64) {
        assert_eq!(self.came(route), Vec::new(), "host {route} was sent something");
        let open = api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded();
        self.host.heard.clear();
        self.host.step(vec![Envelope::Call(api::EnvelopeCall { route, call: 11, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID, params: open })]);
        self.host.run();
        let asked: Vec<u64> = self.came(route).into_iter().map(|e| match e { Envelope::Call(c) if c.route == 0 => c.call, other => panic!("host {route} got {other:?}") }).collect();
        assert_eq!((asked.len(), std::mem::take(&mut self.host.heard)), (1, Vec::new()), "the app's call on route {route} did not reach its host");
        let answer = |route, call| Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Ok(Vec::new()) });
        assert_eq!(self.sends(route, &[answer(0, asked[0])]), vec![answer(route, 11)], "route {route} no longer answers the app");
    }
}

/// In one order whatever order they came in (a link sends its notices by their class, not as they were said).
fn sorted(mut envelopes: Vec<Envelope>) -> Vec<Envelope> { envelopes.sort_by_key(|e| format!("{e:?}")); envelopes }

#[derive(Clone, Copy, Debug)]
enum Kind { Ssh, Permission, Journal }
#[derive(Clone, Copy, Debug)]
enum Named { ThisMachine, AnotherHost, ItsParent }
/// A host's notices of `kind`, naming route `subject` where the kind names one (ssh.*; ssh.authentication names a
/// terminal of route 0, a journal row a ticket of the app's own journal, a permission change nothing).
fn words(kind: Kind, subject: u64) -> Vec<Notify> {
    match kind {
        Kind::Ssh => vec![
            Notify::Ssh(notify::Ssh::Connecting(SshConnecting { route: subject, scope: SshDestination { destination: "forged".into(), ..Default::default() }, pid: 1 })),
            Notify::Ssh(notify::Ssh::Opened(SshOpened { route: subject, destination: "forged".into(), transport: HostTransport::UDP, ..Default::default() })),
            Notify::Ssh(notify::Ssh::Rtt(SshRtt { route: subject, rtt: Some(1) })),
            Notify::Ssh(notify::Ssh::Authentication(api::SshAuthentication { open: 1, terminal: Some(1) })),
            Notify::Ssh(notify::Ssh::Ended(SshEnded { route: subject, why: "forged".into(), ..Default::default() })),
        ],
        Kind::Permission => vec![Notify::Permission(notify::Permission::Changed(api::PermissionGrant { capabilities: vec![api::permission_capability_names::HOOKS_CONFIGURE.into()] }))],
        Kind::Journal => vec![Notify::System(notify::System::Row(api::SystemEventParams { ticket: 1, kind: "in.result".into(), value: b"forged".to_vec() }))],
    }
}
/// Each host in turn says `kind` naming `named`: on its own route of its link (0: all a host has for 'this machine'),
/// on the other host's route here, or as a host behind it would be relayed (its route 3 for it) naming the host it is
/// behind. The app hears the host's own word on that host's route as it said it, and nothing else: no journal row
/// (a row is the app's own journal's, a replay's: no host has one to give), nothing on route 0, nothing on the other
/// host's route; the other host is sent nothing and its route goes on, as the speaker's does.
fn names(kind: Kind, named: Named) {
    for from in ROUTES {
        let other = ROUTES[0] + ROUTES[1] - from;
        let mut two = Two::new();
        let (on, subject) = match named { Named::ThisMachine => (vec![0], 0), Named::AnotherHost => (vec![0, other], other), Named::ItsParent => (vec![3], from) };
        let said: Vec<Envelope> = on.iter().flat_map(|route| words(kind, subject).into_iter().map(|word| surface::routed(notice(word), *route))).collect();
        let own: Vec<Envelope> = said.iter().filter(|e| surface::route(e) == Some(0) && !matches!(kind, Kind::Journal)).map(|e| surface::routed(e.clone(), from)).collect();
        assert_eq!(two.sends(from, &said), sorted(own), "host {from} saying {kind:?} naming {named:?} (route {subject}): the app heard more than the host's own word on route {from}");
        two.untouched(other);
        two.untouched(from);
    }
}
#[test] fn a_hosts_ssh_notices_naming_this_machine_change_nothing_here() { names(Kind::Ssh, Named::ThisMachine) }
#[test] fn a_hosts_ssh_notices_naming_another_host_change_nothing_of_it() { names(Kind::Ssh, Named::AnotherHost) }
#[test] fn a_hosts_ssh_notices_naming_the_host_it_is_behind_change_nothing_of_it() { names(Kind::Ssh, Named::ItsParent) }
#[test] fn a_hosts_permission_change_is_never_this_machines() { names(Kind::Permission, Named::ThisMachine) }
#[test] fn a_hosts_permission_change_is_never_another_hosts() { names(Kind::Permission, Named::AnotherHost) }
#[test] fn a_hosts_permission_change_is_never_the_host_it_is_behinds() { names(Kind::Permission, Named::ItsParent) }
#[test] fn a_hosts_journal_row_is_never_this_machines_journals() { names(Kind::Journal, Named::ThisMachine) }
#[test] fn a_hosts_journal_row_sent_as_another_hosts_reaches_nobody() { names(Kind::Journal, Named::AnotherHost) }
#[test] fn a_hosts_journal_row_sent_as_a_host_behind_it_reaches_nobody() { names(Kind::Journal, Named::ItsParent) }

/// A host's own permission change is its own to say (its helper's permission.changed after a permission.set): the app
/// hears each host's on that host's route, whole.
#[test]
fn a_hosts_own_permission_change_reaches_the_app_as_that_hosts() {
    let mut two = Two::new();
    let changed = |capability: &str| notice(Notify::Permission(notify::Permission::Changed(api::PermissionGrant { capabilities: vec![capability.into()] })));
    for (route, capability) in [(7, "stats.sample"), (8, api::permission_capability_names::HOOKS_CONFIGURE), (7, "files.read")] {
        assert_eq!(two.sends(route, &[changed(capability)]), vec![surface::routed(changed(capability), route)]);
    }
}

/// A host behind a host (this machine -> 7 -> the host 7 opened from one of its panes, 7's own route 3): what 7's helper
/// says of it (ssh.connecting, ssh.opened, ssh.rtt, ssh.ended about its route 3) the app hears on route 7 only, as 7
/// said it; a host of 7's whose number is also a route of this side's (8) is 7's still, and this side's 8 goes on.
#[test]
fn a_host_behind_a_host_is_told_on_the_route_of_the_host_it_is_behind_only() {
    for from in ROUTES {
        let other = ROUTES[0] + ROUTES[1] - from;
        for behind in [3, other] {
            let mut two = Two::new();
            let said: Vec<Envelope> = words(Kind::Ssh, behind).into_iter().map(notice).collect();
            let told: Vec<Envelope> = said.iter().map(|e| surface::routed(e.clone(), from)).collect();
            assert_eq!(two.sends(from, &said), sorted(told));
            two.untouched(other);
        }
    }
}

/// A stats send in pieces (over UDP: stats.root, stats.chunk) frames the notifications it carries, which this helper's
/// stats part puts back together for the app: a journal row framed in one is a host's journal row still, and reaches
/// nobody; the send's stats do.
#[cfg(feature = "local")]
#[test]
fn a_hosts_stats_send_carries_no_journal_row_to_the_app() {
    for from in ROUTES {
        let mut two = Two::beside(vec![Box::new(crate::parts::stats::Stats::new(crate::parts::helper::Helper::fixture(false)).unwrap())]);
        let sample = notice(Notify::Stats(notify::Stats::Sample(Default::default())));
        let mut send = Vec::new();
        for envelope in words(Kind::Journal, 0).into_iter().map(notice).chain([sample.clone()]) { messages::wire::sized(&mut send, |out| envelope.write(out)); }
        let value = ::state::State::new(1, &send);
        let pieces: Vec<_> = [value.announce(0)].into_iter().chain(value.push(0, &::state::runs(0..value.len()))).map(|piece| notice(Notify::Stats(match piece {
            ::state::Notify::Root(v) => notify::Stats::Root(v), ::state::Notify::Chunk(v) => notify::Stats::Chunk(v),
            other => unreachable!("a stats send is a root and chunks: {other:?}"),
        }))).collect();
        assert_eq!(two.sends(from, &pieces), vec![surface::routed(sample, from)], "host {from}'s stats send");
    }
}

/// Whether the app heard host route `route` end (ssh.ended on route 0).
fn ended(heard: &[Envelope], route: u64) -> bool {
    heard.iter().any(|e| matches!(e, Envelope::Notify(n) if n.route == 0
        && matches!(Notify::read(n.part, n.notify, &n.data), Some(Notify::Ssh(notify::Ssh::Ended(SshEnded { route: r, .. }))) if r == route)))
}
/// The notifications the app heard on host route `route` (its calls there that the end left unanswered are answered
/// "lost").
fn on(heard: &[Envelope], route: u64) -> Vec<Envelope> { heard.iter().filter(|e| matches!(e, Envelope::Notify(n) if n.route == route)).cloned().collect() }

impl Two {
    /// The app opens a terminal view on host `route` (its object 1, the link's first): what the host says of the link's
    /// object 1 is the app's object 1's.
    fn viewing(&mut self, route: u64) {
        let open = api::PtyOpenParams { object: 1, pane: 1, ..Default::default() }.encoded();
        self.host.step(vec![Envelope::Call(api::EnvelopeCall { route, call: 21, part: commands::PtyOpen::PART, command: commands::PtyOpen::ID, params: open })]);
        self.host.run();
        self.came(route);
    }
}

/// A terminal state a correct helper sends: 4 columns, one row, the cursor at its start.
fn terminal() -> api::PtyState {
    api::PtyState { cols: 4, rows: 1, lines: vec![api::PtyLine { cols: 4, ..Default::default() }], cursor: Some(api::PtyCursor::default()), ..Default::default() }
}
fn state(version: u64, state: api::PtyState) -> Notify { Notify::Pty(notify::Pty::State(api::PtyUpdate { object: 1, version, state: Some(state), ..Default::default() })) }

/// A host's notification of a kind this helper knows that does not read (one with an object field, one
/// without) ends that host's route only: this helper goes on (the reactor's step used to fail on the first, ending every
/// local terminal), the app never hears it (its reader ended the whole link on the second), and the other host's route
/// is as it was.
#[test]
fn a_hosts_notification_that_does_not_read_ends_its_route_only() {
    let kinds = [Notify::Pty(notify::Pty::State(Default::default())).id(), Notify::Ssh(notify::Ssh::Rtt(Default::default())).id()];
    for (part, id) in kinds {
        for from in ROUTES {
            let other = ROUTES[0] + ROUTES[1] - from;
            let mut two = Two::new();
            two.viewing(from);
            let heard = two.sends(from, &[Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify: id, data: vec![0xff; 9] })]);
            assert_eq!(on(&heard, from), Vec::new(), "the app heard {part}.{id} that does not read from host {from}");
            assert!(ended(&heard, from), "host {from}'s route goes on after {part}.{id} that does not read");
            two.untouched(other);
        }
    }
}

/// What a correct helper never says ends the host's
/// route, before this helper uses it (a terminal state's size and version) and before the app hears it. A
/// correct state reaches the app.
#[test]
fn a_hosts_values_out_of_range_end_its_route() {
    let mut two = Two::new();
    two.viewing(7);
    assert_eq!(two.sends(7, &[notice(state(1, terminal()))]), vec![surface::routed(notice(state(1, terminal())), 7)], "a correct state reaches the app");
    // As many status records as a terminal keeps, with the longest ids it makes, are a correct state too.
    let id = |n: usize| format!("{n:03}{}", ["/abcdefghijklmn"; 7].concat());
    let full = state(1, api::PtyState { status: api::PtyStatus { records: (0..256).map(|n| api::PtyRecord { id: id(n), ..Default::default() }).collect(), ..Default::default() }, ..terminal() });
    assert_eq!(id(0).len(), 108);
    assert_eq!(two.sends(7, &[notice(full.clone())]), vec![surface::routed(notice(full), 7)], "a terminal's own status records reach the app");
    let window = |id: u16, panes: &[u16]| api::MuxWindow { id, panes: panes.iter().map(|&id| api::MuxPane { id, cols: 80, rows: 24, ..Default::default() }).collect(), ..Default::default() };
    let tree = |sessions: Vec<api::MuxSession>| Notify::Mux(notify::Mux::Tree(api::MuxTreeState { object: 1, version: 1, tree: api::MuxTree { sessions, ..Default::default() } }));
    let question = |id: &str, text: &str| api::ChatQuestion { id: id.into(), text: text.into(), ..Default::default() };
    let form = |questions| Notify::Chat(notify::Chat::Listing(api::ChatListingState { object: 1, version: 1, listing: Some(api::ChatListing { value: api::ChatValue { interactions: vec![api::ChatInteraction { id: "i".into(), questions, ..Default::default() }], ..Default::default() }, ..Default::default() }) }));
    let listing = |name: &[u8]| Notify::Files(notify::Files::Listing(api::FilesListingUpdate { listing: api::FilesListing { entries: vec![api::FilesEntry { name: name.to_vec(), ..Default::default() }], ..Default::default() }, ..Default::default() }));
    let repeated = form(vec![question("a", "Same?"), question("b", "Same?")]);
    let mut mixed = repeated.clone();
    if let Notify::Chat(notify::Chat::Listing(v)) = &mut mixed {
        v.listing.as_mut().unwrap().value.interactions.push(api::ChatInteraction {
            id: "broken".into(), questions: vec![question("a", "One?"), question("a", "Two?")], ..Default::default()
        });
    }
    assert_eq!(two.sends(7, &[notice(mixed)]), vec![surface::routed(notice(repeated), 7)]);
    let cases: Vec<(&str, Notify)> = vec![
        ("a terminal of 65535 columns", state(1, api::PtyState { cols: 65535, ..terminal() })),
        ("a version at u64::MAX", state(u64::MAX, terminal())),
        ("a cursor outside the terminal", state(1, api::PtyState { cursor: Some(api::PtyCursor { y: 1, ..Default::default() }), ..terminal() })),
        ("fewer lines than rows", state(1, api::PtyState { rows: 2, ..terminal() })),
        ("history bounds out of order", state(1, api::PtyState { history_start: 10, history_end: 5, ..terminal() })),
        ("a history end near u64::MAX", state(1, api::PtyState { history_end: u64::MAX, ..terminal() })),
        ("a pane id twice in a tree", tree(vec![api::MuxSession { id: 1, windows: vec![window(2, &[3]), window(4, &[3])], ..Default::default() }])),
        ("a window under its session's id", tree(vec![api::MuxSession { id: 1, windows: vec![window(1, &[3])], ..Default::default() }])),
        ("a layout naming another window's pane", tree(vec![api::MuxSession { id: 1, windows: vec![api::MuxWindow { layout: Some(api::MuxLayout { cell: api::MuxCell::Pane(api::MuxCellPane { id: 9 }), ..Default::default() }), ..window(2, &[3]) }], ..Default::default() }])),
        ("a chat time near i64::MAX", Notify::Chat(notify::Chat::List(api::ChatListState { object: 1, version: 1, list: Some(api::ChatList { chats: vec![api::ChatRow { chat: 1, time_ms: Some(i64::MAX - 100), ..Default::default() }] }) }))),
        ("progress past its count", Notify::Files(notify::Files::Progress(api::FilesProgress { object: 1, held: 2, count: 1 }))),
        ("a patch's added lines past 2^31", Notify::Chat(notify::Chat::Records(api::ChatRecordsState { object: 1, version: 1, records: Some(api::ChatRecords { records: vec![api::ChatRecord { tool: Some(api::ChatTool { additions: 1 << 63, deletions: 1, ..Default::default() }), ..Default::default() }], ..Default::default() }) }))),
        ("a subagent's record time near i64::MAX", Notify::Chat(notify::Chat::Records(api::ChatRecordsState { object: 1, version: 1, records: Some(api::ChatRecords { records: vec![api::ChatRecord { tool: Some(api::ChatTool { children: vec![api::ChatRecord { time_ms: Some(i64::MAX), ..Default::default() }], ..Default::default() }), ..Default::default() }], ..Default::default() }) }))),
        ("a commit with 257 parents", Notify::Git(notify::Git::State(api::GitUpdate { object: 1, version: 1, state: Some(api::GitState::Page(api::GitLogPage { commits: vec![api::GitLogCommit { hash: "a".repeat(40), parents: vec!["b".repeat(40); 257], ..Default::default() }], truncated: false })), error: None }))),
        ("an entry named a/b", listing(b"a/b")),
        ("an entry named ..", listing(b"..")),
        ("an entry name of 1025 bytes", listing(&[b'n'; 1025])),
        ("a pane directory of 4097 bytes", tree(vec![api::MuxSession { id: 1, windows: vec![api::MuxWindow { panes: vec![api::MuxPane { id: 3, directory: Some(vec![b'/'; 4097]), ..Default::default() }], ..window(2, &[]) }], ..Default::default() }])),
        ("257 status records", state(1, api::PtyState { status: api::PtyStatus { records: (0..257).map(|n| api::PtyRecord { id: format!("r{n}"), ..Default::default() }).collect(), ..Default::default() }, ..terminal() })),
        ("a status record id of 129 bytes", state(1, api::PtyState { status: api::PtyStatus { records: vec![api::PtyRecord { id: "r".repeat(129), ..Default::default() }], ..Default::default() }, ..terminal() })),
        ("a status record id in 9 parts", state(1, api::PtyState { status: api::PtyStatus { records: vec![api::PtyRecord { id: ["a"; 9].join("/"), ..Default::default() }], ..Default::default() }, ..terminal() })),
        ("1001 queued messages", Notify::Chat(notify::Chat::Listing(api::ChatListingState { object: 1, version: 1, listing: Some(api::ChatListing { value: api::ChatValue { queue: vec![Default::default(); 1001], ..Default::default() }, ..Default::default() }) }))),
        ("a diff size past i64::MAX", Notify::Git(notify::Git::State(api::GitUpdate { object: 1, version: 1, state: Some(api::GitState::Diff(api::GitDiff { old_size: Some(u64::MAX), ..Default::default() })), error: None }))),
    ];
    for (what, value) in cases {
        let mut two = Two::new();
        two.viewing(7);
        let heard = two.sends(7, &[notice(value)]);
        assert_eq!(on(&heard, 7), Vec::new(), "the app heard {what}");
        assert!(ended(&heard, 7), "the route went on after {what}");
        two.untouched(8);
    }
}

/// A statistic out of range (the iPhone's stats screens trap on it) is dropped, whole or completed from pieces;
/// the host's route goes on (a route's end would cost its native shells on the ssh channel), and its next statistic in
/// range reaches the app.
#[cfg(feature = "local")]
#[test]
fn a_hosts_statistic_out_of_range_is_dropped_and_its_route_goes_on() {
    let sample = |cpu| notice(Notify::Stats(notify::Stats::Sample(api::StatsSample { cpu: Some(cpu), ..Default::default() })));
    let pieces = |value: &Envelope, version: u64| {
        let mut send = Vec::new();
        messages::wire::sized(&mut send, |out| value.write(out));
        let value = ::state::State::new(version, &send);
        [value.announce(0)].into_iter().chain(value.push(0, &::state::runs(0..value.len()))).map(|piece| notice(Notify::Stats(match piece {
            ::state::Notify::Root(v) => notify::Stats::Root(v), ::state::Notify::Chunk(v) => notify::Stats::Chunk(v),
            other => unreachable!("a stats send is a root and chunks: {other:?}"),
        }))).collect::<Vec<_>>()
    };
    let bad = [sample(f64::NAN), sample(-1.0), sample(1e9),
        notice(Notify::Stats(notify::Stats::Disk(api::StatsDisk { total: u64::MAX, ..Default::default() }))),
        notice(Notify::Stats(notify::Stats::Processes(api::StatsProcesses { rows: vec![api::StatsProcess { pid: 1, name: "worker".into(), cpu: Some(f64::INFINITY), rss: Some(1) }], truncated: false })))];
    for value in bad {
        for whole in [true, false] {
            let mut two = Two::beside(vec![Box::new(crate::parts::stats::Stats::new(crate::parts::helper::Helper::fixture(false)).unwrap())]);
            let send = if whole { vec![value.clone()] } else { pieces(&value, 1) };
            let heard = two.sends(7, &send);
            assert_eq!(on(&heard, 7), Vec::new(), "the app heard {value:?} (whole: {whole})");
            assert!(!ended(&heard, 7), "the route ended on {value:?} (whole: {whole})");
            let fine = if whole { vec![sample(12.5)] } else { pieces(&sample(12.5), 2) };
            assert_eq!(two.sends(7, &fine), vec![surface::routed(sample(12.5), 7)], "the next statistic in range (whole: {whole})");
            two.untouched(7);
            two.untouched(8);
        }
    }
}

/// Every root a host sends for an object asks for a recovery call; at most `relay::RECOVERIES` are open per
/// object (a newer reply waits for an answer), so a host's flood of roots puts a few calls on its route, not one each. Left unanswered past
/// its bound, the route ends: the budget it held is free again.
#[cfg(feature = "local")]
#[test]
fn a_host_flooding_roots_gets_a_bounded_number_of_recovery_calls() {
    let helper = crate::parts::helper::Helper::fixture(false);
    let client = crate::parts::mux::Client::new(&helper);
    let mux = crate::parts::mux::Mux::new(helper, Default::default(), client).unwrap();
    let mut two = Two::beside(vec![Box::new(mux)]);
    let open = api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded();
    two.host.step(vec![Envelope::Call(api::EnvelopeCall { route: 7, call: 11, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID, params: open })]);
    two.host.run();
    let asked: Vec<u64> = two.came(7).into_iter().filter_map(|e| match e { Envelope::Call(c) => Some(c.call), _ => None }).collect();
    two.sends(7, &[Envelope::Result(EnvelopeResult { route: 0, call: asked[0], outcome: Outcome::Ok(Vec::new()) })]);
    let roots: Vec<Envelope> = (1..=50).map(|version| notice(Notify::Mux(notify::Mux::Root(api::StateRoot { object: 1, version, count: 1, root: vec![version as u8; 8] })))).collect();
    two.sends(7, &roots);
    let recoveries = two.came(7).into_iter().filter(|e| matches!(e, Envelope::Call(c) if c.part == commands::MuxOpen::PART)).count();
    assert!(recoveries <= crate::relay::RECOVERIES, "{recoveries} recovery calls are open for the object");
    // Silent, it keeps its route (a link asleep is its transport's to time out); talking on unanswering, it loses it.
    two.host.now += crate::surface::OWN_CALL + 1;
    two.host.heard.clear();
    for _ in 0..3 { two.host.step(Vec::new()); }
    assert!(!ended(&two.host.heard, 7), "a silent host lost its route");
    let rtt = notice(Notify::Ssh(notify::Ssh::Rtt(SshRtt { route: 3, rtt: Some(1) })));
    assert!(ended(&two.sends(7, &[rtt]), 7), "a host that leaves this helper's call unanswered keeps its route");
    two.untouched(8);
}

/// A host's answer to a file read states the file's size, which becomes this machine's cache entry's length; a
/// size past any file a host serves (files/stream.rs `SIZE`) is no answer: the app's read gets an error, nothing is
/// cached for it.
#[cfg(feature = "local")]
#[test]
fn a_hosts_file_size_past_the_bound_is_no_answer() {
    let cache = root("huge-read");
    let files = crate::parts::files::Files::new(crate::parts::helper::Helper::fixture(false), &cache.join("cache")).unwrap();
    let mut host = Hostile::beside(vec![Box::new(files)], SshDestination::default(), None, |_| ());
    let read = api::FilesReadParams { object: 1, path: b"/remote/huge".to_vec(), ..Default::default() };
    host.step(vec![Envelope::Call(api::EnvelopeCall { route: 7, call: 11, part: commands::FilesRead::PART, command: commands::FilesRead::ID, params: read.encoded() })]);
    host.run();
    let asked: Vec<u64> = host.came().into_iter().filter_map(|e| match e { Envelope::Call(c) if (c.part, c.command) == (commands::FilesRead::PART, commands::FilesRead::ID) => Some(c.call), _ => None }).collect();
    let size = u64::MAX - 1;
    let root = api::StateRoot { object: 1, version: 1, count: size.div_ceil(filestates::state::CHUNK as u64), root: vec![1; 8] };
    let mut answer = Vec::new();
    commands::FilesRead::write_result(&api::FilesReadResult { size, lease: Some(1), root: Some(root), ..Default::default() }, &mut answer);
    host.sends(&[Envelope::Result(EnvelopeResult { route: 0, call: asked[0], outcome: Outcome::Ok(answer) })]);
    let answered: Vec<_> = host.heard.iter().filter(|e| matches!(e, Envelope::Result(r) if r.call == 11)).cloned().collect();
    std::fs::remove_dir_all(cache).unwrap();
    assert!(matches!(&answered[..], [Envelope::Result(r)] if matches!(&r.outcome, Outcome::Error(_))), "the app's read: {answered:?}");
}

#[cfg(feature = "local")]
#[path = "ssh.fixture.test.rs"]
mod fixture;
