//! ssh.open through the app's surface (helper/bin's surface.rs, the link's envelopes), over OpenSSH and over the
//! in-process ssh, to a private loopback sshd: this crate's own helper as the payload, installed in the host's cache
//! and run there as `local`; the route on ssh's channel, on UDP (its udp.open's server, the same surface: every ssh
//! connection ends), or on the channel after UDP did not come up, a udp.open and udp.close relayed to the host and
//! answered by it either way, each route carrying what host its helper says it is (ssh.host), and calls far past what
//! is kept in flight (on the channel paced by heartbeats both ways, which the app never sees); ssh.close closing it; an
//! opening stopped by its cancel.
use dispatch_protocol_ssh::client as engine;
use dispatch_protocol_ssh::{InProcess, openssh_engine};
use helper::{io, ssh, ssh::OpenSsh, surface};
use messages::api::{Call, Envelope, EnvelopeCall, EnvelopeCancel, EnvelopeResult, Outcome, SshHost, SshHostParams, SshOpenParams, SshPayload, SshRoute, SshTransport};
use messages::api::{SshTransportOpenssh, SshTransportSwift, UdpCloseParams, UdpOpenParams, commands};
use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::{fd::{AsRawFd, OwnedFd}, unix::{ffi::OsStrExt, net::UnixStream}};
use std::{path::{Path, PathBuf}, sync::Arc, time::{Duration, Instant}};

#[allow(dead_code)]
#[path = "../../bin/src/ssh.contract.rs"]
mod contract;
#[path = "../../bin/src/parts/permission/fixture.rs"]
mod permission;
use contract::root;

/// A private SSH server started only for these tests.
#[allow(dead_code)]
#[path = "fixture.rs"]
mod fixture;

/// The app's end of the surface: the results it got, by (route, call), and the notifications.
struct App {
    link: UnixStream,
    buffer: Vec<u8>,
    results: std::collections::BTreeMap<(u64, u64), Outcome>,
    notified: Vec<Envelope>,
}

impl App {
    /// The surface on a thread of its own, with both ssh transports.
    fn start() -> (App, std::thread::JoinHandle<std::io::Result<()>>) {
        let (link, end) = UnixStream::pair().unwrap();
        link.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let (input, output) = (File::from(OwnedFd::from(end.try_clone().unwrap())), File::from(OwnedFd::from(end)));
        let server = std::thread::spawn(move || surface::local(input, output, provider(), surface::Peer::App));
        (App { link, buffer: Vec::new(), results: Default::default(), notified: Vec::new() }, server)
    }

    fn send(&mut self, envelope: Envelope) {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| envelope.write(out));
        self.link.write_all(&bytes).unwrap();
    }

    fn call<C: Call>(&mut self, route: u64, call: u64, params: Vec<u8>) {
        self.send(Envelope::Call(EnvelopeCall { route, call, part: C::PART, command: C::ID, params }));
    }

    /// The call's result, once it came.
    fn result(&mut self, route: u64, call: u64) -> Outcome {
        for _ in 0.. {
            if let Some(outcome) = self.results.remove(&(route, call)) {
                return outcome;
            }
            self.read();
        }
        unreachable!()
    }

    fn question<C: Call>(&mut self) -> EnvelopeCall {
        for _ in 0.. {
            if let Some(at) = self.notified.iter().position(|e| matches!(e, Envelope::Call(c) if (c.part, c.command) == (C::PART, C::ID))) {
                let Envelope::Call(call) = self.notified.remove(at) else { unreachable!() };
                return call;
            }
            self.read();
        }
        unreachable!()
    }

    /// Transport tests choose their existing full grant explicitly; permission tests exercise other choices.
    fn consent(&mut self) -> messages::api::PermissionRequest {
        let call = self.question::<commands::PermissionAsk>();
        let request = messages::api::PermissionRequest::decode(&call.params).unwrap();
        self.send(Envelope::Result(EnvelopeResult { route: call.route, call: call.call, outcome: ok::<commands::PermissionAsk>(&permission::grant().unwrap()) }));
        request
    }

    fn read(&mut self) {
            let mut chunk = vec![0; 1 << 16];
            let n = match self.link.read(&mut chunk) {
                // A read with a timeout is not restarted after a signal handler ran (signal(7)), and this process
                // handles SIGCHLD: its children (ssh) end throughout.
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return,
                n => n.expect("the surface answers within the read timeout"),
            };
            assert!(n > 0, "the surface ended");
            self.buffer.extend(&chunk[..n]);
            for envelope in surface::envelopes(&mut self.buffer).unwrap() {
                match envelope {
                    Envelope::Result(EnvelopeResult { route, call, outcome }) => drop(self.results.insert((route, call), outcome)),
                    other => self.notified.push(other),
                }
            }
    }

    fn notice(&mut self, route: u64, part: u16, id: u16, accept: impl Fn(&messages::api::Notify) -> bool) -> messages::api::Notify {
        for _ in 0.. {
            if let Some(at) = self.notified.iter().position(|e| matches!(e, Envelope::Notify(n) if n.route == route && n.part == part && n.notify == id)) {
                let Envelope::Notify(n) = self.notified.remove(at) else { unreachable!() };
                let notice = messages::api::Notify::read(n.part, n.notify, &n.data).unwrap();
                if accept(&notice) { return notice; }
                continue;
            }
            self.read();
        }
        unreachable!()
    }
}

/// What a login wrote on its terminal until it ended and nothing more was there to read (60 s at most).
#[cfg(target_os = "linux")]
fn drained(child: &mut Process, terminal: &mut File) -> Vec<u8> {
    let (mut output, start) = (Vec::new(), Instant::now());
    for _ in 0.. {
        assert!(start.elapsed() < Duration::from_secs(60), "the login did not end: {}", String::from_utf8_lossy(&output));
        let ended = child.0.try_wait().unwrap().is_some();
        if !helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(if ended { 0 } else { 100 }))[0].0 {
            if ended { break; }
            continue;
        }
        let mut bytes = [0u8; 65536];
        match terminal.read(&mut bytes) { Ok(0) | Err(_) => break, Ok(n) => output.extend_from_slice(&bytes[..n]) }
    }
    output
}

/// A child this test owns. Unreaped leaders pin their process groups through cleanup.
struct Process(std::process::Child);

#[test]
#[cfg(target_os = "linux")]
fn detached_udp_servers_end_after_success_and_panic() {
    use helper::udp::{Lanes, conn, key::Key, way::Way};
    use std::{net::UdpSocket, os::unix::process::CommandExt, process::{Command, Stdio}};
    const OWNER: &str = "DISPATCH_SSH_TEST_OWNER";
    let key = Key([7; 16]);
    if let Ok(ending) = std::env::var(OWNER) {
        let mut server = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        server.arg("udp").env("DISPATCH_PROTOCOL_SERVER", key.to_string())
            .stdin(Stdio::inherit()).stdout(Stdio::null()).stderr(Stdio::null());
        // Like udp.open: a new session deliberately outlives its creating process group.
        unsafe { server.pre_exec(|| {
            unsafe extern "C" { fn setsid() -> i32; }
            if setsid() < 0 { return Err(std::io::Error::last_os_error()); }
            Ok(())
        }); }
        drop(server.spawn().unwrap());
        assert_ne!(ending, "panic", "the viewer failed");
        return;
    }
    let root = root("detached");
    let mut got = Vec::new();
    for ending in ["success", "panic"] {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let output = isolation::namespace(|command| {
            command.args(["--exact", "detached_udp_servers_end_after_success_and_panic"])
                .env(OWNER, ending).env("HOME", &root).stdin(Stdio::from(OwnedFd::from(socket)));
        });
        // The server's end lands a moment after the namespace returns (the kernel ends what its init leaves behind).
        let mut released = Err(std::io::ErrorKind::AddrInUse);
        for _ in 0..100 {
            released = UdpSocket::bind(address).map(drop).map_err(|e| e.kind());
            if released.is_ok() { break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        if released.is_err() {
            // Keep the failing pre-fix regression clean too; the known key ends only this socket's helper.
            let mut lanes = Lanes::new(Way::udp(key, ssp::transport::Role::Client, conn::VIEWER, Some(1)).unwrap(), true);
            UdpSocket::bind("127.0.0.1:0").unwrap().send_to(&lanes.bye(0).unwrap(), address).unwrap();
            eventually(true, || UdpSocket::bind(address).is_ok());
        }
        got.push((output.status.code(), released));
    }
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(got, vec![(Some(0), Ok(())), (Some(101), Ok(()))]);
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
        if self.0.try_wait().unwrap().is_none() {
            unsafe { kill(-(self.0.id() as i32), 9); }
            self.0.wait().unwrap();
        }
    }
}

#[test]
fn noninteractive_ssh_is_native() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let command = fixture.command();
    let at = command.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper")).arg("ssh").args(&command[at..])
        .args(["127.0.0.1", "printf native; exit 7"])
        .stdin(std::process::Stdio::null()).output().unwrap();
    assert_eq!((result.status.code(), result.stdout, result.stderr), (Some(7), b"native".to_vec(), Vec::new()));
}

impl Process {
    #[cfg(target_os = "linux")]
    fn terminal(command: &mut std::process::Command) -> (Self, File) {
        use std::{ffi::CStr, os::unix::process::CommandExt, process::Stdio};
        unsafe extern "C" {
            fn grantpt(fd: i32) -> i32;
            fn unlockpt(fd: i32) -> i32;
            fn ptsname(fd: i32) -> *const std::ffi::c_char;
            fn setsid() -> i32;
            fn ioctl(fd: i32, request: usize, ...) -> i32;
        }
        let terminal = std::fs::OpenOptions::new().read(true).write(true).open("/dev/ptmx").unwrap();
        unsafe { assert_eq!(grantpt(terminal.as_raw_fd()), 0); assert_eq!(unlockpt(terminal.as_raw_fd()), 0); }
        let path = unsafe { CStr::from_ptr(ptsname(terminal.as_raw_fd())) }.to_str().unwrap();
        let slave = std::fs::OpenOptions::new().read(true).write(true).open(path).unwrap();
        let size = [24u16, 80, 0, 0];
        unsafe { assert_eq!(ioctl(slave.as_raw_fd(), 0x5414, size.as_ptr()), 0); }
        command.stdin(slave.try_clone().unwrap()).stdout(slave.try_clone().unwrap()).stderr(Stdio::from(slave));
        unsafe { command.pre_exec(|| {
            if setsid() < 0 || ioctl(0, 0x540e, 0) < 0 { return Err(std::io::Error::last_os_error()); }
            Ok(())
        }); }
        (Self(command.spawn().unwrap()), terminal)
    }

    fn local(home: &Path, environment: &[(&str, &str)]) -> (App, Self) {
        use std::{os::unix::process::CommandExt, process::{Command, Stdio}};
        let (link, end) = UnixStream::pair().unwrap();
        link.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_dispatch-helper")).arg("local").env("HOME", home).envs(environment.iter().copied())
            .stdin(Stdio::from(OwnedFd::from(end.try_clone().unwrap()))).stdout(Stdio::from(OwnedFd::from(end)))
            .stderr(std::fs::File::create(home.join("local.log")).unwrap()).process_group(0).spawn().unwrap();
        (App { link, buffer: Vec::new(), results: Default::default(), notified: Vec::new() }, Self(child))
    }
}

/// A local consenting for a launcher in a plain terminal (process `pid`, home `home`): at the launcher's socket once it
/// is there (view.rs `Door`), it answers each permission.ask with the transport fixture's grant; joined on drop.
#[cfg(target_os = "linux")]
struct Consent { stop: UnixStream, worker: Option<std::thread::JoinHandle<()>>, cooked: Arc<std::sync::Mutex<Option<bool>>> }

#[cfg(target_os = "linux")]
impl Consent {
    fn new(home: &Path, pid: u32) -> Self { Self::watching(home, pid, None) }

    /// `new`, and whether `terminal` (the launcher's tty, by its master) was still cooked (ICANON) when the launcher said
    /// its pane's terminal is there (ssh.opened with one): `cooked`.
    fn watching(home: &Path, pid: u32, terminal: Option<File>) -> Self {
        let socket = home.join(format!(".dispatch/run/{pid}/ssh.sock"));
        let (stop, ended) = UnixStream::pair().unwrap();
        let cooked = Arc::new(std::sync::Mutex::new(None));
        let seen = cooked.clone();
        let worker = std::thread::spawn(move || {
            let start = Instant::now();
            let mut link = loop {
                if helper::io::wait(&[(ended.as_raw_fd(), false)], Some(2))[0].0 { return; }
                if let Ok(link) = surface::socket(&socket).and_then(|(_directory, address)| UnixStream::connect(address)) { break link; }
                assert!(start.elapsed() < Duration::from_secs(30), "the launcher's socket never came");
            };
            let mut buffer = Vec::new();
            for _ in 0.. {
                let ready = helper::io::wait(&[(ended.as_raw_fd(), false), (link.as_raw_fd(), false)], None);
                if ready[0].0 { break; }
                let mut chunk = vec![0; 1 << 16];
                let n = match link.read(&mut chunk) { Ok(0) | Err(_) => break, Ok(n) => n };
                buffer.extend(&chunk[..n]);
                for envelope in surface::envelopes(&mut buffer).unwrap() {
                    if let (Envelope::Notify(n), Some(terminal)) = (&envelope, &terminal)
                        && let Some(messages::api::Notify::Ssh(messages::api::notify::Ssh::Opened(o))) = messages::api::Notify::read(n.part, n.notify, &n.data) && o.terminal.is_some() {
                        unsafe extern "C" { fn ioctl(fd: i32, request: usize, ...) -> i32; }
                        // TCGETS on the master: the pair's termios; c_lflag is its fourth word, ICANON its bit 1.
                        let mut termios = [0u32; 15];
                        assert_eq!(unsafe { ioctl(terminal.as_raw_fd(), 0x5401, termios.as_mut_ptr()) }, 0);
                        *seen.lock().unwrap() = Some(termios[3] & 0o2 != 0);
                    }
                    let Envelope::Call(c) = envelope else { continue };
                    if (c.part, c.command) != (commands::PermissionAsk::PART, commands::PermissionAsk::ID) { continue; }
                    let mut bytes = Vec::new();
                    messages::wire::sized(&mut bytes, |out| Envelope::Result(EnvelopeResult { route: 0, call: c.call, outcome: ok::<commands::PermissionAsk>(&permission::grant().unwrap()) }).write(out));
                    if link.write_all(&bytes).is_err() { return; }
                }
            }
        });
        Self { stop, worker: Some(worker), cooked }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Consent {
    fn drop(&mut self) {
        self.stop.shutdown(std::net::Shutdown::Write).unwrap();
        self.worker.take().unwrap().join().unwrap();
    }
}

/// The login scope of `ssh OPTIONS 127.0.0.1` as a launcher resolves it (ssh.rs `Configuration`): its account and the
/// fingerprint of the configuration lines that name the host.
#[cfg(target_os = "linux")]
fn scope(options: &[String]) -> messages::api::SshDestination {
    let stdout = std::process::Command::new("/usr/bin/ssh").args(["-G", "-o", "ClearAllForwardings=no"]).args(options).arg("127.0.0.1").output().unwrap();
    assert!(stdout.status.success());
    let configuration = String::from_utf8(stdout.stdout).unwrap();
    let keys = ["hostname", "user", "port", "proxyjump", "proxycommand", "hostkeyalias"];
    let lines: Vec<_> = configuration.lines().filter(|line| line.split_whitespace().next().is_some_and(|key| keys.contains(&key))).collect();
    let account = lines.iter().find_map(|line| line.strip_prefix("user ")).unwrap().to_string();
    let fingerprint = messages::sha256::hash(lines.join("\n").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let options = options.iter().flat_map(|arg| arg.strip_prefix("-o").map(|value| vec!["-o".to_string(), value.to_string()]).unwrap_or_else(|| vec![arg.clone()])).collect();
    messages::api::SshDestination { executable: "/usr/bin/ssh".into(), destination: "127.0.0.1".into(), options, account: Some(account), configuration_fingerprint: Some(fingerprint) }
}

/// A native pane of the app's local (its backends mux object 1, the native backend's tree object 2), running `command`
/// (none: its shell), with the pty object 1 on it; calls `call` to `call + 3`.
#[cfg(target_os = "linux")]
fn pane(app: &mut App, command: Option<&str>, call: u64) -> u16 {
    use messages::api::{MuxCreateParams, MuxKey, MuxKeyBackend, MuxKind, MuxOpenParams, Notify, PtyOpenParams, notify::Mux};
    app.call::<commands::MuxOpen>(0, call, MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded());
    assert_eq!(app.result(0, call), Outcome::Ok(Vec::new()));
    let native = |n: &Notify| match n { Notify::Mux(Mux::Backends(s)) => s.backends.backends.iter().find(|b| b.kind == MuxKind::NATIVE).map(|b| b.id), _ => None };
    let backend = native(&app.notice(0, commands::MuxOpen::PART, 0, |n| native(n).is_some())).unwrap();
    app.call::<commands::MuxOpen>(0, call + 1, MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(MuxKeyBackend { id: backend }) }.encoded());
    assert_eq!(app.result(0, call + 1), Outcome::Ok(Vec::new()));
    let Notify::Mux(Mux::Tree(tree)) = app.notice(0, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(Mux::Tree(s)) if s.object == 2 && !s.tree.sessions.is_empty())) else { unreachable!() };
    app.call::<commands::MuxCreate>(0, call + 2, MuxCreateParams { parent: tree.tree.sessions[0].id, axis: None, directory: None, command: command.map(String::from), wait: false, login: None, detached: false, environment: None }.encoded());
    let Outcome::Ok(created) = app.result(0, call + 2) else { panic!("mux.create") };
    let pane = commands::MuxCreate::read_result(&created).unwrap().pane;
    app.call::<commands::PtyOpen>(0, call + 3, PtyOpenParams { object: 1, pane, grid: None, above: None }.encoded());
    assert_eq!(app.result(0, call + 3), Outcome::Ok(Vec::new()));
    pane
}

/// The pane `id` of the app's tree `object` on `route`, once a tree shows it as `accept` wants.
#[cfg(target_os = "linux")]
fn tree(app: &mut App, route: u64, object: u32, id: u16, accept: impl Fn(&messages::api::MuxPane) -> bool) -> messages::api::MuxPane {
    use messages::api::{Notify, notify::Mux};
    let found = |n: &Notify| match n {
        Notify::Mux(Mux::Tree(s)) if s.object == object => s.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find(|p| p.id == id && accept(p)).cloned(),
        _ => None,
    };
    found(&app.notice(route, commands::MuxOpen::PART, 1, |n| found(n).is_some())).unwrap()
}

/// A launcher's stand-in in a native pane of the app's local (calls 2 to 5): the pane's foreground process (`sleep`) with
/// a socket where a launcher has its own (cli.rs `login`). Its socket file is there before it accepts (a launcher binds,
/// then listens): local's first tries fail, and it tries again. Local finds it by that process and connects; the
/// stand-in's end of that connection has heard local's first call (ssh.host). The pane, the process, that end, the socket.
#[cfg(target_os = "linux")]
fn launcher(app: &mut App, home: &Path) -> (u16, u32, App, std::os::unix::net::UnixListener) {
    use std::os::unix::{fs::DirBuilderExt, net::{UnixDatagram, UnixListener}};
    let pane = pane(app, Some("exec sleep 600"), 2);
    let pid = tree(app, 0, 2, pane, |p| p.foreground.iter().any(|f| f.name == "sleep")).foreground[0].pid;
    let socket = home.join(format!(".dispatch/run/{pid}/ssh.sock"));
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(socket.parent().unwrap()).unwrap();
    let (_directory, address) = surface::socket(&socket).unwrap();
    // Not accepting: a socket file nothing connects to, over two of local's samples (350 ms: parts/mux.rs SAMPLE).
    let early = UnixDatagram::bind(&address).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    drop(early);
    std::fs::remove_file(&socket).unwrap();
    let listener = UnixListener::bind(address).unwrap();
    listener.set_nonblocking(true).unwrap();
    let start = Instant::now();
    let link = (0..).find_map(|_| {
        assert!(start.elapsed() < Duration::from_secs(30), "local never connected");
        std::thread::sleep(Duration::from_millis(20));
        listener.accept().ok()
    }).unwrap().0;
    link.set_nonblocking(false).unwrap();
    link.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut peer = App { link, buffer: Vec::new(), results: Default::default(), notified: Vec::new() };
    for _ in 0.. { if !peer.notified.is_empty() { break; } peer.read(); }
    assert_eq!(peer.notified, vec![Envelope::Call(EnvelopeCall { route: 0, call: helper::relay::HOST, part: commands::SshHost::PART, command: commands::SshHost::ID, params: SshHostParams {}.encoded() })]);
    peer.notified.clear();
    (pane, pid, peer, listener)
}

/// A pane's `dispatch-helper ssh` is found by its process (spec: "`dispatch-helper local` detect this, connects to that
/// socket"): a socket in the run directory of a pane's foreground process. Local connects, asks what host it is, and
/// gives the app the launcher's states on a route of its own: connecting (the pane shows the route, its scope as the
/// launcher knows it), its consent question (the app's answer goes back with the launcher's own call number), opened, a
/// later decision on the same host, the end. Strict (DISPATCH_TRANSPORT=udp) takes ssh by design (multi-hop) and ends
/// the route on a fallback nobody planned. A launcher let go is not connected again.
#[test]
#[cfg(target_os = "linux")]
fn a_pane_launcher_found_by_its_process_gives_the_app_its_states() {
    if fixture::isolated() { return; }
    use messages::api::{HostTransport, MuxSsh, Notify, PermissionDecision, PermissionRequest, SshConnecting, SshDestination, SshEnded, SshOpened, SshRtt, notify};
    for (name, strict) in [("closed", false), ("ended", false), ("strict", true)] {
    let home = root(name);
    let (mut app, mut local) = Process::local(&home, if strict { &[("DISPATCH_TRANSPORT", "udp")] } else { &[] });
    app.call::<commands::SshHost>(0, 1, SshHostParams {}.encoded());
    let Outcome::Ok(bytes) = app.result(0, 1) else { panic!("host") };
    let host = commands::SshHost::read_result(&bytes).unwrap();
    let (pane, pid, mut peer, listener) = launcher(&mut app, &home);
    let own = |notice: Notify| {
        let (part, notify) = notice.id();
        Envelope::Notify(messages::api::EnvelopeNotify { route: 0, part, notify, data: notice.encoded() })
    };
    let typed = SshDestination { destination: "fixture".into(), ..Default::default() };
    let fingerprint = messages::sha256::hash(b"fixture").iter().map(|b| format!("{b:02x}")).collect();
    let resolved = SshDestination { executable: "/usr/bin/ssh".into(), destination: "fixture".into(), options: vec!["-p".into(), "2222".into()], account: Some("user".into()), configuration_fingerprint: Some(fingerprint) };
    let consent = SshDestination { options: Vec::new(), configuration_fingerprint: Some("consent".into()), ..resolved.clone() };
    for scope in [typed, resolved.clone()] {
        peer.send(own(Notify::Ssh(notify::Ssh::Connecting(SshConnecting { route: 0, scope: scope.clone(), pid }))));
        assert_eq!(app.notice(0, commands::SshOpen::PART, 3, |_| true), Notify::Ssh(notify::Ssh::Connecting(SshConnecting { route: 1, scope: scope.clone(), pid })));
        tree(&mut app, 0, 2, pane, |p| p.ssh == Some(MuxSsh { destination: scope.clone(), route: Some(1), process: None }));
    }
    let request = PermissionRequest { scope: consent.clone(), parent: 0 };
    peer.call::<commands::PermissionAsk>(0, 1, request.encoded());
    let question = app.question::<commands::PermissionAsk>();
    assert_eq!(PermissionRequest::decode(&question.params), Some(request));
    let choice = PermissionDecision { capabilities: Some(vec!["shell.lifecycle".into()]) };
    app.send(Envelope::Result(EnvelopeResult { route: 0, call: question.call, outcome: ok::<commands::PermissionAsk>(&choice) }));
    assert_eq!(peer.result(0, 1), ok::<commands::PermissionAsk>(&choice));
    peer.send(Envelope::Result(EnvelopeResult { route: 0, call: helper::relay::HOST, outcome: ok::<commands::SshHost>(&host) }));
    let later = if strict { "multi-hop" } else { "no reply" };
    // Its login terminal (the host pane it made) comes once made; that change alone is told again.
    for (transport, reason, terminal) in [(HostTransport::UDP, None, None), (HostTransport::UDP, None, Some(9)), (HostTransport::SSH, Some(later.to_string()), Some(9))] {
        // Its master's socket as it says it: the app drives the connection through it (ssh -S .. -O).
        let master = Some("/run/fixture/master".to_string());
        peer.send(own(Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 0, destination: "fixture".into(), pid, host: None, transport, reason: reason.clone(), scope: Some(consent.clone()), terminal, master: master.clone(), hidden: None, launcher: None, shell: None }))));
        // The launcher as local verified it on the pane (its process identity), not as the launcher said it.
        let notice = app.notice(0, commands::SshOpen::PART, 2, |_| true);
        let Notify::Ssh(notify::Ssh::Opened(SshOpened { launcher: Some(found), .. })) = &notice else { panic!("no verified launcher: {notice:?}") };
        assert!(found.pid == pid && found.executable.ends_with("/sleep"), "{found:?}");
        let launcher = Some(found.clone());
        assert_eq!(notice, Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 1, destination: "fixture".into(), pid, host: Some(host.clone()), transport, reason, scope: Some(consent.clone()), terminal, master, hidden: None, launcher, shell: None })));
    }
    // Its link's round trip, as the launcher measures it: the app hears it on the route (ssh.rtt).
    peer.send(own(Notify::Ssh(notify::Ssh::Rtt(SshRtt { route: 0, rtt: Some(7) }))));
    assert_eq!(app.notice(0, commands::SshOpen::PART, 4, |_| true), Notify::Ssh(notify::Ssh::Rtt(SshRtt { route: 1, rtt: Some(7) })));
    let ended = |why: &str| Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 1, why: why.into(), ..Default::default() }));
    match name {
        "closed" => {
            app.call::<commands::SshClose>(0, 6, SshRoute { route: 1, ..Default::default() }.encoded());
            // The launcher hears it on its route 0 and its login ends with it (the stand-in's process ends, as a
            // launcher's does); the route is closed once that process is gone (parts/ssh.rs `exits`), then its
            // connection ends.
            let close = peer.question::<commands::SshClose>();
            assert_eq!((close.route, close.call, close.params), (0, 0, SshRoute::default().encoded()));
            unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
            // SAFETY: the stand-in is this test's own `sleep` (its pid namespace: fixture::isolated).
            assert_eq!(unsafe { kill(pid as i32, 15) }, 0);
            assert_eq!(app.result(0, 6), Outcome::Ok(Vec::new()));
            peer.link.read_to_end(&mut Vec::new()).unwrap();
        }
        "ended" => {
            peer.send(own(Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why: "ssh exited with status 255".into(), ..Default::default() }))));
            assert_eq!(app.notice(0, commands::SshOpen::PART, 0, |_| true), ended("ssh exited with status 255"));
        }
        _ => {
            peer.send(own(Notify::Ssh(notify::Ssh::Opened(SshOpened { route: 0, destination: "fixture".into(), pid, host: None, transport: HostTransport::SSH, reason: Some("udp blocked".into()), scope: Some(consent.clone()), terminal: Some(9), master: None, hidden: None, launcher: None, shell: None }))));
            assert_eq!(app.notice(0, commands::SshOpen::PART, 0, |_| true), ended("UDP required: udp blocked"));
        }
    }
    // Let go: the connection ends (after what this helper's parts said on the route: local.power), the pane shows no
    // route, and the launcher still there is not connected again.
    peer.link.read_to_end(&mut Vec::new()).unwrap();
    if name == "closed" {
        // Its pane ended with its launcher: the tree shows no route on it.
        app.notice(0, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(notify::Mux::Tree(s)) if s.object == 2
            && !s.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).any(|p| p.id == pane && p.ssh.is_some())));
    } else {
        // The launcher keeps its pane, offline (its login retained for the next opening: parts/ssh.rs `gone`): the pane
        // shows the login with no route.
        tree(&mut app, 0, 2, pane, |p| p.ssh.as_ref().is_some_and(|ssh| ssh.route.is_none() && ssh.process.as_ref().is_some_and(|process| process.pid == pid)));
    }
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    drop((app, peer));
    let status = local.0.wait().unwrap();
    assert!(status.success(), "local ended {status}: {}", std::fs::read_to_string(home.join("local.log")).unwrap());
    std::fs::remove_dir_all(home).unwrap();
    }
}

/// A launcher that ends while its consent question is open withdraws it: the app's question is cancelled.
#[test]
#[cfg(target_os = "linux")]
fn closing_a_launcher_withdraws_its_pending_consent() {
    if fixture::isolated() { return; }
    let home = root("consent-close");
    let (mut app, _local) = Process::local(&home, &[]);
    app.call::<commands::SshHost>(0, 1, SshHostParams {}.encoded());
    assert!(matches!(app.result(0, 1), Outcome::Ok(_)));
    let (_pane, _pid, mut peer, _listener) = launcher(&mut app, &home);
    let scope = messages::api::SshDestination { executable: "/usr/bin/ssh".into(), destination: "fixture".into(), account: Some("user".into()), configuration_fingerprint: Some("resolved".into()), options: Vec::new() };
    let request = messages::api::PermissionRequest { scope, parent: 0 };
    peer.call::<commands::PermissionAsk>(0, 1, request.encoded());
    let question = app.question::<commands::PermissionAsk>();
    assert_eq!(messages::api::PermissionRequest::decode(&question.params), Some(request));
    app.notified.clear();
    drop(peer);
    let ssh = |app: &App| app.notified.iter().filter(|e| matches!(e, Envelope::Cancel(_)) || matches!(e, Envelope::Notify(n) if n.part == commands::SshOpen::PART)).cloned().collect::<Vec<_>>();
    for _ in 0.. { if !ssh(&app).is_empty() { break; } app.read(); }
    assert_eq!(ssh(&app), vec![Envelope::Cancel(messages::api::EnvelopeCancel { route: 0, call: question.call })]);
}

#[test]
fn a_direct_open_rechecks_the_grant_after_authentication() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let key = |name: &str| fixture.root.join(name).as_os_str().as_bytes().to_vec();
    let platform = if cfg!(target_os = "macos") { "darwin-universal".into() } else { format!("linux-{}", std::env::consts::ARCH) };
    let params = SshOpenParams { destination: "127.0.0.1".into(), transport: SshTransport::Swift(SshTransportSwift { port: Some(fixture.port), user: fixture.user.clone(), identity: key("user"), known: key("known"), credentials: None }), payload: vec![messages::api::SshPayload { platform, path: key("absent-helper") }], pipe: Some(true), ..Default::default() };
    let (mut app, server) = App::start();
    app.link.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    app.call::<commands::SshOpen>(0, 1, params.encoded());
    let first = app.consent();
    let current = app.question::<commands::PermissionAsk>();
    assert_eq!(messages::api::PermissionRequest::decode(&current.params), Some(first));
    let ordinary = messages::api::PermissionDecision { capabilities: Some(Vec::new()) };
    app.send(Envelope::Result(EnvelopeResult { route: 0, call: current.call, outcome: ok::<commands::PermissionAsk>(&ordinary) }));
    // Ordinary after all: the host with nothing started there (no helper is in its cache, none was installed).
    assert_eq!(app.result(0, 1), ok::<commands::SshOpen>(&SshRoute { route: 1, host: None, transport: messages::api::HostTransport::SSH, reason: None }));
    drop(app);
    server.join().unwrap().unwrap();
}

/// Ordinary consent (the host's Helper switch off) opens the host with nothing started there, over either ssh: the
/// route says no host, and serves what a helper's native backend does, its terminals the host's shells on PTYs of
/// their own (the app's plain shells, upstream SSHConnection.shell; the Mac's plain ssh tab). A shell is made, typed
/// into, read, resized and closed through the commands every pane takes; closing the host ends its ssh.
#[test]
#[cfg(target_os = "linux")]
fn an_ordinary_host_serves_its_shells_without_a_helper() {
    if fixture::isolated() { return; }
    use messages::api::{HostTransport, MuxBackend, MuxBackends, MuxCreateParams, MuxCreated, MuxKey, MuxKeyBackend, MuxKillParams, MuxKind, MuxMultiplexer, MuxOpenParams, MuxPolicy, MuxResizeParams, Notify, PermissionDecision, PtyOpenParams, PtySendParams, notify::{Mux, Pty}};
    let fixture = fixture::Server::new();
    let key = |name: &str| fixture.root.join(name).as_os_str().as_bytes().to_vec();
    let openssh = SshTransport::Openssh(SshTransportOpenssh { command: fixture.command() });
    let russh = SshTransport::Swift(SshTransportSwift { port: Some(fixture.port), user: fixture.user.clone(), identity: key("user"), known: key("known"), credentials: None });
    for transport in [openssh, russh] {
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport, payload: vec![SshPayload { platform: "linux-absent".into(), path: key("absent-helper") }],
            pipe: Some(true), permission: Some(PermissionDecision { capabilities: Some(Vec::new()) }), ..Default::default() };
        let (mut app, server) = App::start();
        app.call::<commands::SshOpen>(0, 1, params.encoded());
        assert_eq!(app.result(0, 1), ok::<commands::SshOpen>(&SshRoute { route: 1, host: None, transport: HostTransport::SSH, reason: None }));
        app.call::<commands::MuxOpen>(1, 2, MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded());
        assert_eq!(app.result(1, 2), Outcome::Ok(Vec::new()));
        let Notify::Mux(Mux::Backends(backends)) = app.notice(1, commands::MuxOpen::PART, 0, |_| true) else { panic!("mux.backends") };
        // The multiplexer a helper lists for its native backend (multiplexers.list): the app takes backends with no
        // multiplexers as not listed yet (Dispatch/Helper Mux.backends).
        let native = MuxBackend { id: 1, kind: MuxKind::NATIVE, name: "native".into(), external: false, target: None, default: true, policy: MuxPolicy::PROMPT };
        let listed = MuxMultiplexer { kind: MuxKind::NATIVE, version: None, external: false, program: None };
        assert_eq!(backends.backends, MuxBackends { multiplexers: vec![listed], backends: vec![native], failure: None });
        app.call::<commands::MuxOpen>(1, 3, MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(MuxKeyBackend { id: 1 }) }.encoded());
        assert_eq!(app.result(1, 3), Outcome::Ok(Vec::new()));
        app.call::<commands::MuxCreate>(1, 4, MuxCreateParams { parent: 2, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
        assert_eq!(app.result(1, 4), ok::<commands::MuxCreate>(&MuxCreated { node: 3, pane: 4 }));
        let pane = tree(&mut app, 1, 2, 4, |_| true);
        assert_eq!((pane.cols, pane.rows, pane.target, pane.ssh), (80, 24, None, None));
        app.call::<commands::PtyOpen>(1, 5, PtyOpenParams { object: 1, pane: 4, grid: None, above: None }.encoded());
        assert_eq!(app.result(1, 5), Outcome::Ok(Vec::new()));
        app.call::<commands::MuxResize>(1, 6, MuxResizeParams { node: 4, cols: 100, rows: 30 }.encoded());
        assert_eq!(app.result(1, 6), Outcome::Ok(Vec::new()));
        let rows = |lines: &[&str]| (0..30).map(|row| format!("{:<100}", lines.get(row).copied().unwrap_or_default())).collect::<Vec<_>>();
        let send = |app: &mut App, call: u64, text: &str| {
            app.call::<commands::PtySend>(1, call, PtySendParams { object: 1, bytes: text.as_bytes().to_vec() }.encoded());
            assert_eq!(app.result(1, call), Outcome::Ok(Vec::new()));
        };
        send(&mut app, 7, "PS1='> '; printf '\\033[H\\033[2J'\r");
        assert_eq!(shown(&mut app, 1, 1, &rows(&["> "])), rows(&["> "]));
        send(&mut app, 8, "stty size; echo typed-$((6*7))\r");
        let expected = rows(&["> stty size; echo typed-$((6*7))", "30 100", "typed-42", "> "]);
        assert_eq!(shown(&mut app, 1, 1, &expected), expected);
        // Closed: its view's last state has no screen, the tree no window, its ssh ends.
        app.call::<commands::MuxKill>(1, 9, MuxKillParams { node: 4 }.encoded());
        assert_eq!(app.result(1, 9), Outcome::Ok(Vec::new()));
        let ended = |n: &Notify| matches!(n, Notify::Pty(Pty::State(s)) if s.object == 1 && s.state.is_none() && s.final_state.is_some());
        app.notice(1, commands::PtyOpen::PART, 0, ended);
        let Notify::Mux(Mux::Tree(state)) = app.notice(1, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(Mux::Tree(s)) if s.tree.sessions[0].windows.is_empty())) else { unreachable!() };
        assert_eq!(state.tree.sessions.iter().map(|s| (s.id, s.name.as_str())).collect::<Vec<_>>(), vec![(2, "127.0.0.1")]);
        app.call::<commands::SshClose>(0, 10, SshRoute { route: 1, ..Default::default() }.encoded());
        assert_eq!(app.result(0, 10), Outcome::Ok(Vec::new()));
        eventually(0, || fixture.connections());
        drop(app);
        server.join().unwrap().unwrap();
    }
}

/// An ordinary host's shells end as the app's plain shells did (upstream MobileTransport ShellTests): one that exits says
/// its status (and takes no size after); one closed ends alone and the host goes on making shells; a lost connection ends the host on russh (one
/// connection carries every shell: ssh.ended) and the shell it carried on OpenSSH (one ssh per shell), with no status. A
/// terminal the host refuses (PermitTTY no) fails the shell on russh and keeps the connection; OpenSSH warns and goes on
/// without one, as ssh does in the Mac's plain tab.
#[test]
#[cfg(target_os = "linux")]
fn an_ordinary_hosts_shells_end_with_their_status_or_their_connection() {
    if fixture::isolated() { return; }
    use messages::api::{MuxCreateParams, MuxKey, MuxKeyBackend, MuxKillParams, MuxOpenParams, MuxResizeParams, Notify, PermissionDecision, PtyOpenParams, PtySendParams, SshEnded, notify::{Pty, Ssh}};
    let mut got = Vec::new();
    for (refused, russh) in [(false, false), (false, true), (true, false), (true, true)] {
        let fixture = fixture::Server::with(if refused { "PermitTTY no\n" } else { "" });
        let key = |name: &str| fixture.root.join(name).as_os_str().as_bytes().to_vec();
        let transport = if russh { SshTransport::Swift(SshTransportSwift { port: Some(fixture.port), user: fixture.user.clone(), identity: key("user"), known: key("known"), credentials: None }) }
            else { SshTransport::Openssh(SshTransportOpenssh { command: fixture.command() }) };
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport, pipe: Some(true), permission: Some(PermissionDecision { capabilities: Some(Vec::new()) }), ..Default::default() };
        let (mut app, server) = App::start();
        app.call::<commands::SshOpen>(0, 1, params.encoded());
        assert!(matches!(app.result(0, 1), Outcome::Ok(_)));
        app.call::<commands::MuxOpen>(1, 2, MuxOpenParams { features: None, object: 1, key: MuxKey::Backend(MuxKeyBackend { id: 1 }) }.encoded());
        assert_eq!(app.result(1, 2), Outcome::Ok(Vec::new()));
        // A shell with pty object `object` on it (calls `call`, `call + 1`): its pane, or why the host made none.
        let shell = |app: &mut App, call: u64, object: u32| -> Result<u16, String> {
            app.call::<commands::MuxCreate>(1, call, MuxCreateParams { parent: 2, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
            let pane = match app.result(1, call) { Outcome::Ok(data) => commands::MuxCreate::read_result(&data).unwrap().pane, Outcome::Error(why) => return Err(why), other => panic!("mux.create: {other:?}") };
            app.call::<commands::PtyOpen>(1, call + 1, PtyOpenParams { object, pane, grid: None, above: None }.encoded());
            assert_eq!(app.result(1, call + 1), Outcome::Ok(Vec::new()));
            Ok(pane)
        };
        // The status the pty object's last state says.
        let end = |app: &mut App, object: u32| match app.notice(1, commands::PtyOpen::PART, 0, |n| matches!(n, Notify::Pty(Pty::State(s)) if s.object == object && s.final_state.is_some())) {
            Notify::Pty(Pty::State(s)) => s.status,
            _ => unreachable!(),
        };
        let (part, id) = Notify::Ssh(Ssh::Ended(SshEnded::default())).id();
        if refused {
            let made = shell(&mut app, 3, 1).map(|_| None);
            // The connection stays (russh), the shell's ssh connects (OpenSSH); the host goes on.
            eventually(1, || fixture.connections());
            got.push((made, 1, app.notified.iter().any(|e| matches!(e, Envelope::Notify(n) if (n.part, n.notify) == (part, id)))));
        } else {
            let first = shell(&mut app, 3, 1).unwrap();
            // Its status says its TERM was the one asked for.
            app.call::<commands::PtySend>(1, 5, PtySendParams { object: 1, bytes: b"[ \"$TERM\" = xterm-256color ] && exit 3; exit 4\r".to_vec() }.encoded());
            assert_eq!(app.result(1, 5), Outcome::Ok(Vec::new()));
            let exited = end(&mut app, 1);
            // Ended, it takes no size.
            app.call::<commands::MuxResize>(1, 12, MuxResizeParams { node: first, cols: 90, rows: 20 }.encoded());
            assert_eq!(app.result(1, 12), Outcome::Error(format!("node {first} is not known")));
            let pane = shell(&mut app, 6, 2).unwrap();
            app.call::<commands::MuxKill>(1, 8, MuxKillParams { node: pane }.encoded());
            assert_eq!(app.result(1, 8), Outcome::Ok(Vec::new()));
            let closed = end(&mut app, 2);
            shell(&mut app, 9, 3).unwrap();
            // Lost once its shell is up (an OpenSSH shell's ssh may still be connecting; the closed one's sshd may still be
            // ending): it has drawn its prompt.
            let drawn = |n: &Notify| matches!(n, Notify::Pty(Pty::State(s)) if s.object == 3 && s.state.as_ref().is_some_and(|state| screen(state).iter().any(|row| !row.trim().is_empty())));
            app.notice(1, commands::PtyOpen::PART, 0, drawn);
            fixture.kill();
            // What the loss ended: the host (its ssh.ended's why) or the shell (its status).
            let lost = if russh {
                let Notify::Ssh(Ssh::Ended(ended)) = app.notice(0, part, id, |_| true) else { unreachable!() };
                Err(ended)
            } else { Ok(end(&mut app, 3)) };
            got.push((Ok(Some((exited, closed, lost))), fixture.connections(), false));
        }
        app.call::<commands::SshClose>(0, 20, SshRoute { route: 1, ..Default::default() }.encoded());
        app.result(0, 20);
        drop(app);
        server.join().unwrap().unwrap();
    }
    assert_eq!(got, vec![
        (Ok(Some((Some(3), None, Ok(None)))), 0, false),
        (Ok(Some((Some(3), None, Err(SshEnded { route: 1, why: "the host ended".into(), ..Default::default() })))), 0, false),
        (Ok(None), 1, false),
        (Err("Refused: the server refused the terminal (pty-req)".into()), 1, false),
    ]);
}

/// A host that cannot be reached says why, as the app said it (upstream MobileTransport ConnectFailureTests): what failed,
/// named with the endpoint, and what usually fixes it; with either consent (both open the connection first).
#[test]
#[cfg(target_os = "linux")]
fn a_connection_that_fails_names_its_endpoint_and_the_likely_fix() {
    if fixture::isolated() { return; }
    use messages::api::PermissionDecision;
    // Bound, never listening, now closed: nothing accepts on the port.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut got = Vec::new();
    for ordinary in [true, false] {
        // RFC 6761: .invalid never resolves.
        for (destination, port) in [("127.0.0.1", port), ("dispatch-test.invalid", 22)] {
            let transport = SshTransport::Swift(SshTransportSwift { port: Some(port), user: "user".into(), identity: Vec::new(), known: Vec::new(), credentials: Some(Vec::new()) });
            let permission = if ordinary { Some(PermissionDecision { capabilities: Some(Vec::new()) }) } else { permission::grant() };
            let params = SshOpenParams { destination: destination.into(), transport, pipe: Some(true), permission, ..Default::default() };
            let (mut app, server) = App::start();
            app.call::<commands::SshOpen>(0, 1, params.encoded());
            got.push(app.result(0, 1));
            drop(app);
            server.join().unwrap().unwrap();
        }
    }
    let refused = Outcome::Error(format!("127.0.0.1 refused the connection on port {port}. Check that SSH (Remote Login on a Mac) is on and the port is right."));
    let unknown = Outcome::Error("Can’t find dispatch-test.invalid. Check the address.".into());
    assert_eq!(got, vec![refused.clone(), unknown.clone(), refused, unknown]);
}

/// A granted host where no helper starts (none in the payload for its platform) opens as plain SSH saying why, over
/// either ssh (upstream's fallback: SSHHostSessionDriver.fallback, the phone's plain mode with its reason): its route says
/// no host, and its shells are served as an ordinary host's.
#[test]
#[cfg(target_os = "linux")]
fn a_host_where_no_helper_starts_opens_as_plain_ssh_saying_why() {
    if fixture::isolated() { return; }
    use messages::api::{HostTransport, MuxCreateParams, MuxCreated, MuxKey, MuxKeyBackend, MuxOpenParams};
    let fixture = fixture::Server::new();
    let key = |name: &str| fixture.root.join(name).as_os_str().as_bytes().to_vec();
    let openssh = SshTransport::Openssh(SshTransportOpenssh { command: fixture.command() });
    let russh = SshTransport::Swift(SshTransportSwift { port: Some(fixture.port), user: fixture.user.clone(), identity: key("user"), known: key("known"), credentials: None });
    let platform = match std::env::consts::ARCH { "x86_64" => "linux-x86_64", _ => "linux-aarch64" };
    for transport in [openssh, russh] {
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport, payload: vec![SshPayload { platform: "linux-absent".into(), path: key("absent-helper") }],
            pipe: Some(true), permission: permission::grant(), ..Default::default() };
        let (mut app, server) = App::start();
        app.call::<commands::SshOpen>(0, 1, params.encoded());
        assert_eq!(app.result(0, 1), ok::<commands::SshOpen>(&SshRoute { route: 1, host: None, transport: HostTransport::SSH, reason: Some(format!("no helper for {platform} in the payload")) }));
        app.call::<commands::MuxOpen>(1, 2, MuxOpenParams { features: None, object: 1, key: MuxKey::Backend(MuxKeyBackend { id: 1 }) }.encoded());
        assert_eq!(app.result(1, 2), Outcome::Ok(Vec::new()));
        app.call::<commands::MuxCreate>(1, 3, MuxCreateParams { parent: 2, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
        assert_eq!(app.result(1, 3), ok::<commands::MuxCreate>(&MuxCreated { node: 3, pane: 4 }));
        app.call::<commands::SshClose>(0, 4, SshRoute { route: 1, ..Default::default() }.encoded());
        assert_eq!(app.result(0, 4), Outcome::Ok(Vec::new()));
        eventually(0, || fixture.connections());
        drop(app);
        server.join().unwrap().unwrap();
    }
}

/// On ssh's channel (DISPATCH_TRANSPORT=ssh: never UDP) a pane's login keeps its ssh master, as the old launcher's did,
/// and ssh.opened names it: `ssh -S <master> -O check` answers there, as the app's SSHMaster asks it.
#[test]
#[cfg(target_os = "linux")]
fn a_pane_login_on_ssh_names_its_master() {
    if fixture::isolated() { return; }
    use messages::api::{Notify, notify};
    let fixture = fixture::Server::new();
    let home = fixture.root.join("on-ssh");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "ssh")]);
    let pane = pane(&mut app, None, 3);
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let input = format!("ssh {} 127.0.0.1\n", args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "));
    app.call::<commands::PtySend>(0, 7, messages::api::PtySendParams { object: 1, bytes: input.into_bytes() }.encoded());
    assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
    let question = app.question::<commands::PermissionAsk>();
    let choice = messages::api::PermissionDecision { capabilities: Some(vec!["shell.lifecycle".into()]) };
    app.send(Envelope::Result(EnvelopeResult { route: 0, call: question.call, outcome: ok::<commands::PermissionAsk>(&choice) }));
    let Notify::Ssh(notify::Ssh::Opened(opened)) = app.notice(0, commands::SshOpen::PART, 2, |n| matches!(n, Notify::Ssh(notify::Ssh::Opened(o)) if o.terminal.is_some())) else { panic!("opened") };
    assert_eq!((opened.transport, opened.reason.clone(), opened.master.as_deref().map(master_answers)), (messages::api::HostTransport::SSH, None, Some(true)), "pane {pane}");
    drop(app);
    let _ = local.0.kill();
    let _ = local.0.wait();
}

/// Spec "Protocols", "helper interfaces": disabling Dispatch UDP keeps command traffic on SSH,
/// but the interactive terminal still belongs to stock mosh, not an SSH helper pty.
#[test]
#[cfg(target_os = "linux")]
fn mosh_udp_off_uses_a_mosh_terminal_and_ssh_commands() {
    if fixture::isolated() { return; }
    if let Some(root) = std::env::var_os("DISPATCH_TEST_ROOT") {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(root).unwrap();
    }
    use messages::api::{Notify, notify};
    let fixture = fixture::Server::new();
    let home = fixture.root.join("mosh-udp-off");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (mut app, _local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "ssh")]);
    let _pane = pane(&mut app, None, 3);
    let prefix = fixture.command().iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    let input = format!("{} mosh --ssh={} -n --bind-server=127.0.0.1 127.0.0.1\n",
        contract::quote(env!("CARGO_BIN_EXE_dispatch-helper")), contract::quote(&prefix));
    app.call::<commands::PtySend>(0, 7, messages::api::PtySendParams { object: 1, bytes: input.into_bytes() }.encoded());
    assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
    let _consent = app.consent();
    let Notify::Ssh(notify::Ssh::Opened(opened)) = app.notice(0, commands::SshOpen::PART, 2,
        |n| matches!(n, Notify::Ssh(notify::Ssh::Opened(o)) if o.terminal.is_some())) else { panic!("opened") };
    assert_eq!(opened.transport, messages::api::HostTransport::SSH, "commands stay on SSH");
    let stock = std::process::Command::new("/usr/bin/pgrep").args(["-x", "mosh-server"]).output().unwrap();
    assert!(stock.status.success(), "UDP-off mosh must use a stock mosh-server PTY, not an SSH helper PTY");
    // Command protocol sees the exact pane displayed by the mosh terminal, not an unused helper shell.
    let remote_pane = opened.terminal.expect("the terminal names its helper pane");
    app.call::<commands::MuxProcess>(opened.route, 8, messages::api::MuxProcessParams { pane: remote_pane }.encoded());
    let Outcome::Ok(bytes) = app.result(opened.route, 8) else { panic!("SSH command protocol must see the mosh pane") };
    assert!(commands::MuxProcess::read_result(&bytes).and_then(|p| p.process).is_some());
    app.call::<commands::PtyOpen>(opened.route, 9, messages::api::PtyOpenParams { object: 9, pane: remote_pane, grid: None, above: None }.encoded());
    assert_eq!(app.result(opened.route, 9), Outcome::Ok(Vec::new()));
    app.call::<commands::PtySend>(0, 10, messages::api::PtySendParams { object: 1,
        bytes: b"stty -echo; PS1=''; clear; printf 'MOSH_SAME_%s' 913\n".to_vec() }.encoded());
    assert_eq!(app.result(0, 10), Outcome::Ok(Vec::new()));
    let mut expected = vec![" ".repeat(80); 24];
    expected[0].replace_range(..13, "MOSH_SAME_913");
    // The actual outer terminal drew the mosh output; the same SSH pane independently reports it.
    let outer=shown_using(&mut app, 0, 1, &expected, |state| {
        let shot=helper::view::snapshot(state).unwrap();shot.buffers[usize::from(shot.frame.display.alt)].iter().map(|r|r.line.cells.iter().map(|c|if c.text==0{" ".into()}else{r.line.text(*c)}).collect()).collect()
    });
    let remote=shown(&mut app, opened.route, 9, &expected);
    if outer!=expected||remote!=expected{eprintln!("remote={remote:?}; local log={}\nserver log={}",std::fs::read_to_string(home.join("local.log")).unwrap_or_default(),std::fs::read_to_string(fixture.root.join("server.log")).unwrap_or_default());}
    assert_eq!(outer, expected);
    assert_eq!(remote, expected);
}

/// The actual CLI PTY must draw the stock-mosh terminal, not just expose a helper pane to commands.
#[test]
#[cfg(target_os = "linux")]
fn stock_mosh_udp_off_draws_the_terminal() {
    if fixture::isolated() { return; }
    let fixture=fixture::Server::new();let home=fixture.root.join("stock-terminal");std::fs::create_dir(&home).unwrap();
    let prefix=fixture.command().iter().map(|s|contract::quote(s)).collect::<Vec<_>>().join(" ");
    let mut command=std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    command.args(["mosh",&format!("--ssh={prefix}"),"--bind-server=127.0.0.1","127.0.0.1"]).env("HOME",&home).env("DISPATCH_TRANSPORT","ssh").env("TERM","xterm-256color");
    let (mut child,mut terminal)=Process::terminal(&mut command);let _consent=Consent::new(&home,child.0.id());
    let (mut bytes,mut sent,start)=(Vec::new(),false,Instant::now());
    loop {
        if helper::io::wait(&[(terminal.as_raw_fd(),false)],Some(100))[0].0 {let mut b=[0;65536];match terminal.read(&mut b){Ok(n)=>bytes.extend_from_slice(&b[..n]),Err(_)=>{}}}
        if !sent&&bytes.windows(8).any(|w|w==b"\x1b[?1049h"){terminal.write_all(b"stty -echo; PS1=''; clear; printf 'DIRECT_MOSH_%s' 614\n").unwrap();sent=true;}
        let shot=helper::view::__TESTS(&bytes).0;let buffer=usize::from(shot.frame.display.alt);
        let drawn=shot.buffers[buffer].iter().map(|r|r.line.cells.iter().map(|c|if c.text==0{" ".into()}else{r.line.text(*c)}).collect::<String>()).collect::<Vec<_>>();
        if drawn.iter().any(|l|l.contains("DIRECT_MOSH_614")){break}
        assert!(start.elapsed()<Duration::from_secs(10),"no actual mosh output: {}",String::from_utf8_lossy(&bytes));
        assert!(child.0.try_wait().unwrap().is_none(),"mosh ended: {}",String::from_utf8_lossy(&bytes));
    }
    terminal.write_all(b"exit\n").unwrap();
    let ended=Instant::now();while child.0.try_wait().unwrap().is_none()&&ended.elapsed()<Duration::from_secs(10){if helper::io::wait(&[(terminal.as_raw_fd(),false)],Some(100))[0].0 {let mut b=[0;65536];if let Ok(n)=terminal.read(&mut b){bytes.extend_from_slice(&b[..n]);}}}
    assert!(child.0.try_wait().unwrap().is_some(),"shutdown wchan={} syscall={} processes={} output={}",std::fs::read_to_string(format!("/proc/{}/wchan",child.0.id())).unwrap_or_default(),std::fs::read_to_string(format!("/proc/{}/syscall",child.0.id())).unwrap_or_default(),String::from_utf8_lossy(&std::process::Command::new("/bin/ps").args(["-eo","pid,ppid,stat,args"]).output().unwrap().stdout),String::from_utf8_lossy(&bytes));
}

/// The login's shell is its session (mux_create_params.login, upstream core Login): an app that withdraws every
/// feature (permission.set [] on the host's route) keeps it, as upstream's plain ssh stayed: what is typed in the pane
/// reaches that shell, also beside another terminal of the host's; a login create the app relays is refused by the
/// viewer whatever the grant, and a view of that other terminal is refused as its open's error (the core's side:
/// parts/helper.test.rs the_login_terminal_alone_stays_usable_under_a_grant_without_features).
#[test]
#[cfg(target_os = "linux")]
fn a_logins_shell_outlives_a_grant_without_features() {
    if fixture::isolated() { return; }
    use messages::api::{MuxCreateParams, MuxKey, MuxKeyBackend, MuxOpenParams, Notify, PermissionGrant, PtyOpenParams, PtySendParams, notify};
    let fixture = fixture::Server::new();
    let home = fixture.root.join("emptied");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
    pane(&mut app, None, 3);
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let input = format!("ssh {} 127.0.0.1\n", args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "));
    app.call::<commands::PtySend>(0, 7, PtySendParams { object: 1, bytes: input.into_bytes() }.encoded());
    assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
    let question = app.question::<commands::PermissionAsk>();
    let choice = messages::api::PermissionDecision { capabilities: Some(vec!["shell.lifecycle".into(), "udp".into()]) };
    app.send(Envelope::Result(EnvelopeResult { route: 0, call: question.call, outcome: ok::<commands::PermissionAsk>(&choice) }));
    app.notice(0, commands::SshOpen::PART, 2, |n| matches!(n, Notify::Ssh(notify::Ssh::Opened(o)) if o.terminal.is_some()));
    app.call::<commands::MuxOpen>(1, 8, MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded());
    assert_eq!(app.result(1, 8), Outcome::Ok(Vec::new()));
    let Notify::Mux(notify::Mux::Backends(backends)) = app.notice(1, commands::MuxOpen::PART, 0, |n| matches!(n, Notify::Mux(notify::Mux::Backends(s)) if s.backends.backends.iter().any(|b| b.kind == messages::api::MuxKind::NATIVE))) else { panic!("remote backends") };
    let backend = backends.backends.backends.iter().find(|b| b.kind == messages::api::MuxKind::NATIVE).unwrap().id;
    app.call::<commands::MuxOpen>(1, 9, MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(MuxKeyBackend { id: backend }) }.encoded());
    assert_eq!(app.result(1, 9), Outcome::Ok(Vec::new()));
    let Notify::Mux(notify::Mux::Tree(tree)) = app.notice(1, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(notify::Mux::Tree(s)) if s.tree.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty()))) else { panic!("remote tree") };
    let session = tree.tree.sessions[0].id;
    // The app cannot say a create is a login: the viewer refuses it before it reaches the host.
    app.call::<commands::MuxCreate>(1, 11, MuxCreateParams { parent: session, axis: None, directory: None, command: None, wait: false, login: Some(true), detached: false, environment: None }.encoded());
    assert_eq!(app.result(1, 11), Outcome::Error("invalid_request: a login terminal is the viewer's own".into()));
    for (call, login) in [(101, None), (102, Some(true))] {
        app.call::<commands::MuxCreate>(1, call, MuxCreateParams { parent: 0, login,
            environment: Some(vec!["SSH_AUTH_SOCK=/fixture/injected".into()]), ..Default::default() }.encoded());
        assert_eq!(app.result(1, call), Outcome::Error("invalid_request: a relayed create cannot name a session environment".into()));
    }
    app.call::<commands::MuxCreate>(1, 10, MuxCreateParams { parent: session, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
    let Outcome::Ok(created) = app.result(1, 10) else { panic!("an ordinary host pane") };
    let other = commands::MuxCreate::read_result(&created).unwrap().pane;
    app.call::<commands::PermissionSet>(1, 12, PermissionGrant { capabilities: Vec::new() }.encoded());
    assert_eq!(app.result(1, 12), ok::<commands::PermissionSet>(&PermissionGrant { capabilities: Vec::new() }));
    let mut expected = vec![" ".repeat(80); 24];
    app.call::<commands::PtySend>(0, 14, PtySendParams { object: 1, bytes: b"stty -echo; PS1=''; clear; printf 'STILL-%s' 317\n".to_vec() }.encoded());
    assert_eq!(app.result(0, 14), Outcome::Ok(Vec::new()));
    expected[0].replace_range(..9, "STILL-317");
    assert_eq!(shown(&mut app, 0, 1, &expected), expected);
    app.call::<commands::PtyOpen>(1, 15, PtyOpenParams { object: 3, pane: other, grid: None, above: None }.encoded());
    assert_eq!(app.result(1, 15), Outcome::Error("permission_denied: This SSH feature is disabled".into()));
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
    let status = local.0.wait().unwrap();
    assert!(status.success(), "local ended {status}: {}", std::fs::read_to_string(home.join("local.log")).unwrap());
    eventually(0, || fixture.connections());
}

#[test]
#[cfg(target_os = "linux")]
fn pane_ssh_and_mosh_end_with_their_single_viewer() {
    if fixture::isolated() { return; }
    use messages::api::{Notify, SshOpened, notify};
    let fixture = fixture::Server::new();
    for (kind, remote, connections) in [("ssh", false, 0), ("ssh", true, 0), ("mosh", false, 0), ("mosh", true, 0)] {
    let text = "a b ' $c";
    let home = fixture.root.join(format!("{kind}-{remote}"));
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
    app.call::<commands::SshHost>(0, 1, SshHostParams {}.encoded());
    let Outcome::Ok(facts) = app.result(0, 1) else { panic!("host") };
    let host = commands::SshHost::read_result(&facts).unwrap();
    // The pane's host gets this helper (its own platform's): the one the launcher finds where it is (startup::payloads).
    // Enter through the shell startup function in a real native pane, with stock SSH argv.
    let pane = pane(&mut app, None, 3);
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let input = if kind == "ssh" {
        let script = format!("printf started > {}; stty -echo; printf '%s\\n' \"$1\"; read reply", contract::quote(fixture.root.join("home/started").to_str().unwrap()));
        let command = if remote { format!(" -tt 127.0.0.1 {}", contract::quote(&["/bin/sh", "-c", &script, "remote", text].map(contract::quote).join(" "))) } else { " 127.0.0.1".into() };
        format!("ssh {}{command}\n", args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "))
    } else {
        let prefix = args.iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
        let script = format!("printf started > {}; stty -echo; printf '%s\\n' \"$1\"; read reply", contract::quote(fixture.root.join("home/started").to_str().unwrap()));
        let command = if remote { format!(" /bin/sh -c {} remote {}", contract::quote(&script), contract::quote(text)) } else { String::new() };
        format!("mosh --ssh={} -n -p 1024:49151 --bind-server=127.0.0.1 127.0.0.1{command}\n", contract::quote(&prefix))
    };
    let input = format!("MOSH_PREDICTION_DISPLAY=never {input}");
    app.call::<commands::PtySend>(0, 7, messages::api::PtySendParams { object: 1, bytes: input.into_bytes() }.encoded());
    assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
    let question = app.question::<commands::PermissionAsk>();
    let chosen = messages::api::PermissionRequest::decode(&question.params).unwrap();
    let capabilities = if remote { vec!["shell.lifecycle".into(), "udp".into()] } else { vec!["shell.lifecycle".into(), "stats.sample".into(), "udp".into()] };
    let choice = messages::api::PermissionDecision { capabilities: Some(capabilities) };
    app.send(Envelope::Result(EnvelopeResult { route: 0, call: question.call, outcome: ok::<commands::PermissionAsk>(&choice) }));
    let Notify::Ssh(notify::Ssh::Opened(opened)) = app.notice(0, commands::SshOpen::PART, 2, |n| matches!(n, Notify::Ssh(notify::Ssh::Opened(o)) if o.terminal.is_some())) else { panic!("opened") };
    let pid = opened.pid;
    let expected = SshOpened { route: 1, destination: "127.0.0.1".into(), pid, host: Some(logged_in(host, &fixture.root.join("home"))), transport: messages::api::HostTransport::UDP, reason: None, scope: Some(chosen.scope.clone()), terminal: opened.terminal, master: opened.master.clone(), hidden: None, launcher: opened.launcher.clone(), shell: opened.shell.clone() };
    assert_eq!(opened, expected);
    assert_eq!(opened.master, None, "over UDP the login's ssh master has ended (UDP took over); mosh has none");
    app.call::<commands::StatsGet>(1, 90, messages::api::StatsGetParams {}.encoded());
    assert_eq!(app.result(1, 90), if remote { Outcome::Error("permission_denied: This SSH feature is disabled".into()) } else { Outcome::Ok(Vec::new()) });
    let stdout = std::process::Command::new("/usr/bin/ssh").args(["-G", "-o", "ClearAllForwardings=no"]).args(&args[at..]).arg("127.0.0.1").output().unwrap();
    assert!(stdout.status.success());
    let fingerprint = messages::sha256::hash(&stdout.stdout).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(chosen.scope, messages::api::SshDestination { executable: "/usr/bin/ssh".into(), destination: "127.0.0.1".into(), account: Some(fixture.user.clone()), configuration_fingerprint: Some(fingerprint), options: Vec::new() });
    // The pane shows its route with the launcher's resolved presentation scope (it says the typed one until ssh's
    // configuration is read), and only that pane changed.
    let ssh = messages::api::MuxSsh { route: Some(1), destination: scope(&args[at..]), process: None };
    let Notify::Mux(notify::Mux::Tree(joined)) = app.notice(0, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(notify::Mux::Tree(s)) if s.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).any(|p| p.id == pane && p.ssh.as_ref() == Some(&ssh)))) else { panic!("pane route") };
    let mut expected = joined.tree.clone();
    for p in expected.sessions.iter_mut().flat_map(|s| &mut s.windows).flat_map(|w| &mut w.panes) { p.ssh = (p.id == pane).then(|| ssh.clone()); }
    assert_eq!(joined.tree, expected);
    app.call::<commands::SshHost>(1, 3, SshHostParams {}.encoded());
    assert_eq!(app.result(1, 3), ok::<commands::SshHost>(&logged_in(commands::SshHost::read_result(&facts).unwrap(), &fixture.root.join("home"))));
    eventually(connections, || fixture.connections());
    eventually(1, || hosts(&fixture.root.join("home")).len());
    assert!(home.join(format!(".dispatch/run/{pid}/ssh.sock")).exists());
    if kind == "mosh" {
        app.call::<commands::UdpOpen>(1, 4, UdpOpenParams { client: None, ..Default::default() }.encoded());
        let Outcome::Ok(bytes) = app.result(1, 4) else { panic!("udp.open") };
        let server = commands::UdpOpen::read_result(&bytes).unwrap();
        assert_eq!(((1024..=49151).contains(&server.port), server.key.len()), (true, 16));
        app.call::<commands::UdpClose>(1, 5, UdpCloseParams { port: server.port, ..Default::default() }.encoded());
        assert_eq!(app.result(1, 5), Outcome::Ok(Vec::new()));
    }
    // The pane is the host's shell (spec: "the pane IS the remote shell"; the old app ran ssh in it): the pane's screen
    // is the host's, and what is typed in the pane reaches the host. A remote command shows its own screen.
    let mut expected = vec![" ".repeat(80); 24];
    if remote {
        expected[0].replace_range(..text.len(), text);
    } else {
        app.call::<commands::PtySend>(0, 11, messages::api::PtySendParams { object: 1, bytes: b"stty -echo; PS1=''; clear; printf 'PANE-%s' 317\n".to_vec() }.encoded());
        assert_eq!(app.result(0, 11), Outcome::Ok(Vec::new()));
        expected[0].replace_range(..8, "PANE-317");
    }
    assert_eq!(shown(&mut app, 0, 1, &expected), expected, "{kind} remote={remote}");
    // The host's tree has the one pane the launcher made: its login terminal (ssh.opened), showing what the pane shows.
    {
        app.call::<commands::MuxOpen>(1, 8, messages::api::MuxOpenParams { features: None, object: 1, key: messages::api::MuxKey::Backends }.encoded());
        assert_eq!(app.result(1, 8), Outcome::Ok(Vec::new()));
        let Notify::Mux(notify::Mux::Backends(backends)) = app.notice(1, commands::MuxOpen::PART, 0, |n| matches!(n, Notify::Mux(notify::Mux::Backends(s)) if s.backends.backends.iter().any(|b| b.kind == messages::api::MuxKind::NATIVE))) else { panic!("remote backends") };
        let backend = backends.backends.backends.iter().find(|b| b.kind == messages::api::MuxKind::NATIVE).unwrap();
        app.call::<commands::MuxOpen>(1, 9, messages::api::MuxOpenParams { features: None, object: 2, key: messages::api::MuxKey::Backend(messages::api::MuxKeyBackend { id: backend.id }) }.encoded());
        assert_eq!(app.result(1, 9), Outcome::Ok(Vec::new()));
        let Notify::Mux(notify::Mux::Tree(tree)) = app.notice(1, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(notify::Mux::Tree(s)) if s.tree.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty()))) else { panic!("remote tree") };
        let panes = tree.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).collect::<Vec<_>>();
        assert_eq!((panes.len(), Some(panes[0].id)), (1, opened.terminal));
        app.call::<commands::PtyOpen>(1, 10, messages::api::PtyOpenParams { object: 1, pane: panes[0].id, grid: None, above: None }.encoded());
        assert_eq!(app.result(1, 10), Outcome::Ok(Vec::new()));
        let Notify::Pty(messages::api::notify::Pty::State(update)) = app.notice(1, commands::PtyOpen::PART, 0, |n| matches!(n, Notify::Pty(messages::api::notify::Pty::State(s)) if s.state.as_ref().is_some_and(|s| helper::view::snapshot(s).unwrap().buffers[0][0].line.cells.iter().any(|c| c.text != 0)))) else { panic!("remote state") };
        let state = update.state.unwrap();
        assert_eq!((screen(&state), state.prediction), (expected, None));
    }
    if remote { assert_eq!(std::fs::read(fixture.root.join("home/started")).unwrap(), b"started"); }
    // A pane of local's own ptys: local's end ends its shell, the launcher and its host with it (a multiplexer's pane
    // keeps them: a_pane_launcher_outlives_its_local_and_the_next_local_finds_it).
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
    let status = local.0.wait().unwrap();
    assert!(status.success(), "local ended {status}: {}", std::fs::read_to_string(home.join("local.log")).unwrap());
    eventually(Vec::new(), || hosts(&home));
    eventually(Vec::new(), || hosts(&fixture.root.join("home")));
    eventually(0, || fixture.connections());
    }
}

 
/// A pane's `dispatch-helper ssh` outlives its local (spec: "`dispatch-helper ssh` inside tmux (possible local) may
/// outlive our app/helper local, and we want to reconnect to it"): in a tmux pane under local A it opens the host over
/// UDP (strict); A ends; local B, attached to the same tmux, finds it by the pane's process: the same launcher, never
/// restarted, on the same UDP session gives B's app the route, and the pane shows and drives the host (whole screen) for
/// B as it did for A.
#[test]
#[cfg(target_os = "linux")]
fn a_pane_launcher_outlives_its_local_and_the_next_local_finds_it() {
    if fixture::isolated() { return; }
    use messages::api::{HostTransport, MuxKey, MuxKeyBackend, MuxOpenParams, Notify, PtyOpenParams, PtySendParams, SshOpened, notify};
    let fixture = fixture::Server::new();
    let home = fixture.root.join("tmux");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let directory = File::open(&home).unwrap();
    let socket = format!("/proc/{}/fd/{}/tmux.sock", std::process::id(), directory.as_raw_fd());
    let tmux = |args: &[&str]| std::process::Command::new("/usr/bin/tmux").arg("-S").arg(&socket).args(args)
        .env_clear().env("HOME", &home).env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh").env("TERM", "xterm-256color").env("DISPATCH_TRANSPORT", "udp").output().unwrap();
    let started = tmux(&["-f", "/dev/null", "new-session", "-d", "-s", "shared", "-x", "80", "-y", "24", "/bin/sh"]);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // A local attached to the session (tmux -CC in its own pane): its app's pty object 2 on the session's one pane.
        let attached = |app: &mut App| -> (u16, (u16, u16)) {
            let pane = pane(app, None, 2);
            app.call::<commands::PtySend>(0, 6, PtySendParams { object: 1, bytes: format!("exec /usr/bin/tmux -S {} -CC attach -t shared\n", contract::quote(&socket)).into_bytes() }.encoded());
            assert_eq!(app.result(0, 6), Outcome::Ok(Vec::new()));
            let client = tree(app, 0, 2, pane, |p| p.client.is_some()).client.unwrap().backend;
            app.call::<commands::MuxOpen>(0, 7, MuxOpenParams { features: None, object: 3, key: MuxKey::Backend(MuxKeyBackend { id: client }) }.encoded());
            assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
            let Notify::Mux(notify::Mux::Tree(shared)) = app.notice(0, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(notify::Mux::Tree(s)) if s.object == 3 && s.tree.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty()))) else { unreachable!() };
            let panes: Vec<_> = shared.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).collect();
            assert_eq!(panes.len(), 1);
            app.call::<commands::PtyOpen>(0, 8, PtyOpenParams { object: 2, pane: panes[0].id, grid: None, above: None }.encoded());
            assert_eq!(app.result(0, 8), Outcome::Ok(Vec::new()));
            (panes[0].id, (panes[0].cols, panes[0].rows))
        };
        // What the pane shows once the host ran `printf PANE-<n>` on a cleared screen of its size.
        let typed = |app: &mut App, call: u64, mark: u32, (cols, rows): (u16, u16)| {
            app.call::<commands::PtySend>(0, call, PtySendParams { object: 2, bytes: format!("stty -echo; PS1=''; clear; printf 'PANE-%s' {mark}\n").into_bytes() }.encoded());
            assert_eq!(app.result(0, call), Outcome::Ok(Vec::new()));
            let mut expected = vec![" ".repeat(usize::from(cols)); usize::from(rows)];
            expected[0].replace_range(..8, &format!("PANE-{mark}"));
            assert_eq!(shown(app, 0, 2, &expected), expected);
        };
        let args = fixture.command();
        let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
        let (mut app, mut first) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
        app.call::<commands::SshHost>(0, 1, SshHostParams {}.encoded());
        let Outcome::Ok(facts) = app.result(0, 1) else { panic!("host") };
        let host = commands::SshHost::read_result(&facts).unwrap();
        let (_, size) = attached(&mut app);
        let login = format!("{} ssh {} 127.0.0.1\n", contract::quote(env!("CARGO_BIN_EXE_dispatch-helper")), args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "));
        app.call::<commands::PtySend>(0, 9, PtySendParams { object: 2, bytes: login.into_bytes() }.encoded());
        assert_eq!(app.result(0, 9), Outcome::Ok(Vec::new()));
        let consent = app.consent().scope;
        let Notify::Ssh(notify::Ssh::Opened(opened)) = app.notice(0, commands::SshOpen::PART, 2, |n| matches!(n, Notify::Ssh(notify::Ssh::Opened(o)) if o.terminal.is_some())) else { unreachable!() };
        let scope = scope(&args[at..]);
        let expected = SshOpened { route: 1, destination: "127.0.0.1".into(), pid: opened.pid, host: Some(logged_in(host.clone(), &fixture.root.join("home"))), transport: HostTransport::UDP, reason: None, scope: Some(consent.clone()), terminal: opened.terminal, master: opened.master.clone(), hidden: None, launcher: opened.launcher.clone(), shell: opened.shell.clone() };
        assert_eq!(opened, expected);
        assert_eq!(opened.master, None, "over UDP the login's ssh master has ended");
        typed(&mut app, 10, 317, size);
        eventually(0, || fixture.connections());
        // One UDP server (the launcher's ssh channel's helper ends once UDP took over), as the other tests wait.
        eventually(1, || hosts(&fixture.root.join("home")).len());
        let servers = hosts(&fixture.root.join("home"));
        drop(app);
        eventually(true, || first.0.try_wait().unwrap().is_some());
        assert!(first.0.wait().unwrap().success(), "local A: {}", std::fs::read_to_string(home.join("local.log")).unwrap());
        assert_eq!(hosts(&home), vec![opened.pid], "the launcher alone outlives local A");
        let (mut app, mut second) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
        let (pane, size) = attached(&mut app);
        assert_eq!(app.notice(0, commands::SshOpen::PART, 2, |_| true), Notify::Ssh(notify::Ssh::Opened(expected.clone())));
        tree(&mut app, 0, 3, pane, |p| p.ssh == Some(messages::api::MuxSsh { destination: scope.clone(), route: Some(1), process: None }));
        app.call::<commands::SshHost>(1, 11, SshHostParams {}.encoded());
        let Outcome::Ok(remote) = app.result(1, 11) else { panic!("the host over the launcher") };
        typed(&mut app, 12, 318, size);
        assert_eq!((hosts(&fixture.root.join("home")), fixture.connections(), commands::SshHost::read_result(&remote).is_some()), (servers, 0, true));
        drop(app);
        eventually(true, || second.0.try_wait().unwrap().is_some());
        assert!(second.0.wait().unwrap().success(), "local B: {}", std::fs::read_to_string(home.join("local.log")).unwrap());
    }));
    let _ = tmux(&["kill-server"]);
    eventually(Vec::new(), || hosts(&home));
    eventually(Vec::new(), || hosts(&fixture.root.join("home")));
    drop(directory);
    if let Err(error) = result { std::panic::resume_unwind(error); }
}


/// A pane login with no local yet is the ordinary ssh session through the launcher's master (also where a local that
/// ended without cleaning up left its startup folder); a local that finds the launcher later is asked for consent and
/// the same pane is upgraded to the helper over UDP (the user: "we can always upgrade tab from plain ssh to
/// dispatch-helper"). Mosh the same: stock mosh first.
#[test]
#[cfg(target_os = "linux")]
fn a_pane_login_without_a_local_is_upgraded_when_one_finds_it() {
    if fixture::isolated() { return; }
    use messages::api::{HostTransport, MuxKey, MuxKeyBackend, MuxOpenParams, Notify, PtyOpenParams, PtySendParams, notify};
    let fixture = fixture::Server::new();
    for kind in ["ssh", "mosh"] {
    let home = fixture.root.join(kind);
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let directory = File::open(&home).unwrap();
    let socket = format!("/proc/{}/fd/{}/tmux.sock", std::process::id(), directory.as_raw_fd());
    // A local's run folder with its startup folder and its lock, no longer held: that local is gone.
    let left = home.join("left/run/1");
    std::fs::create_dir_all(left.join("startup-1")).unwrap();
    std::fs::write(left.join("lock"), b"").unwrap();
    // Stock mosh (the ordinary session) needs a UTF-8 locale on both ends.
    let tmux = |args: &[&str]| std::process::Command::new("/usr/bin/tmux").arg("-S").arg(&socket).args(args)
        .env_clear().env("HOME", &home).env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh").env("TERM", "xterm-256color").env("LANG", "C.UTF-8").env("DISPATCH_TRANSPORT", "udp")
        .env("DISPATCH_SSH_STARTUP", left.join("startup-1")).output().unwrap();
    let started = tmux(&["-f", "/dev/null", "new-session", "-d", "-s", "shared", "-x", "80", "-y", "24", "/bin/sh"]);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let args = fixture.command();
        let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
        let helper = contract::quote(env!("CARGO_BIN_EXE_dispatch-helper"));
        let login = if kind == "ssh" {
            format!("{helper} ssh {} 127.0.0.1", args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "))
        } else {
            let prefix = args.iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
            format!("MOSH_PREDICTION_DISPLAY=never {helper} mosh --ssh={} -n -p 1024:49151 --bind-server=127.0.0.1 127.0.0.1", contract::quote(&prefix))
        };
        assert!(tmux(&["send-keys", "-t", "shared", &login, "Enter"]).status.success());
        // No local: the ordinary session runs at once and works.
        assert!(tmux(&["send-keys", "-t", "shared", "printf 'PLAIN-%s\\n' 41", "Enter"]).status.success());
        eventually(true, || String::from_utf8_lossy(&tmux(&["capture-pane", "-p", "-t", "shared"]).stdout).contains("PLAIN-41"));
        assert_eq!(hosts(&fixture.root.join("home")), Vec::<u32>::new(), "no helper before consent");
        // A local attached to the session finds the launcher, consents, and the pane is the host over UDP.
        let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
        let pane = pane(&mut app, None, 2);
        app.call::<commands::PtySend>(0, 6, PtySendParams { object: 1, bytes: format!("exec /usr/bin/tmux -S {} -CC attach -t shared\n", contract::quote(&socket)).into_bytes() }.encoded());
        assert_eq!(app.result(0, 6), Outcome::Ok(Vec::new()));
        let client = tree(&mut app, 0, 2, pane, |p| p.client.is_some()).client.unwrap().backend;
        app.call::<commands::MuxOpen>(0, 7, MuxOpenParams { features: None, object: 3, key: MuxKey::Backend(MuxKeyBackend { id: client }) }.encoded());
        assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
        let Notify::Mux(notify::Mux::Tree(shared)) = app.notice(0, commands::MuxOpen::PART, 1, |n| matches!(n, Notify::Mux(notify::Mux::Tree(s)) if s.object == 3 && s.tree.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty()))) else { unreachable!() };
        let host = shared.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).next().unwrap().clone();
        app.call::<commands::PtyOpen>(0, 8, PtyOpenParams { object: 2, pane: host.id, grid: None, above: None }.encoded());
        assert_eq!(app.result(0, 8), Outcome::Ok(Vec::new()));
        let consent = app.consent().scope;
        let Notify::Ssh(notify::Ssh::Opened(opened)) = app.notice(0, commands::SshOpen::PART, 2, |_| true) else { unreachable!() };
        assert_eq!((opened.transport, opened.scope), (HostTransport::UDP, Some(consent)));
        app.call::<commands::PtySend>(0, 10, PtySendParams { object: 2, bytes: b"stty -echo; PS1=''; clear; printf 'PANE-%s' 319\n".to_vec() }.encoded());
        assert_eq!(app.result(0, 10), Outcome::Ok(Vec::new()));
        let mut expected = vec![" ".repeat(usize::from(host.cols)); usize::from(host.rows)];
        expected[0].replace_range(..8, "PANE-319");
        assert_eq!(shown(&mut app, 0, 2, &expected), expected);
        // One UDP server after the upgrade (the helper ssh's channel started ends once UDP took over).
        eventually(1, || hosts(&fixture.root.join("home")).len());
        // The ordinary session ended with the upgrade, its server too (this test's own process namespace).
        eventually(false, || std::process::Command::new("pgrep").args(["-x", "mosh-server"]).status().unwrap().success());
        drop(app);
        eventually(true, || local.0.try_wait().unwrap().is_some());
    }));
    let _ = tmux(&["kill-server"]);
    eventually(Vec::new(), || hosts(&home));
    eventually(Vec::new(), || hosts(&fixture.root.join("home")));
    drop(directory);
    if let Err(error) = result { std::panic::resume_unwind(error); }
    }
}

/// A login pane a multiplexer took over (its client: tmux -CC here; herdr's hand-off then retires the pane) hands the
/// session to that backend: the pane ssh was typed in gives its place in its local's tree as the login pane does in the
/// host's (both hidden). When the pane then ends, the launcher keeps its route for its local, where the app shows the
/// backend, instead of ending the host as an ordinary exit does. Local's end ends it.
#[test]
#[cfg(target_os = "linux")]
fn a_login_pane_a_multiplexer_took_over_keeps_its_route() {
    if fixture::isolated() { return; }
    use messages::api::{MuxClaimParams, MuxKey, MuxKeyBackend, MuxKillParams, MuxKind, MuxOpenParams, Notify, PtySendParams, notify};
    let fixture = fixture::Server::new();
    let home = fixture.root.join("handoff");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
    app.call::<commands::SshHost>(0, 1, SshHostParams {}.encoded());
    let Outcome::Ok(facts) = app.result(0, 1) else { panic!("host") };
    let typed = pane(&mut app, None, 3);
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let login = format!("ssh {} 127.0.0.1\n", args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "));
    app.call::<commands::PtySend>(0, 7, PtySendParams { object: 1, bytes: login.into_bytes() }.encoded());
    assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
    app.consent();
    let Notify::Ssh(notify::Ssh::Opened(opened)) = app.notice(0, commands::SshOpen::PART, 2, |n| matches!(n, Notify::Ssh(notify::Ssh::Opened(o)) if o.terminal.is_some())) else { unreachable!() };
    let terminal = opened.terminal.unwrap();
    assert!(!tree(&mut app, 0, 2, typed, |p| p.ssh.is_some()).hidden, "the typed pane shows its login");
    // The host's own tree, where its login pane is.
    app.call::<commands::MuxOpen>(1, 8, MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded());
    assert_eq!(app.result(1, 8), Outcome::Ok(Vec::new()));
    let native = |n: &Notify| match n { Notify::Mux(notify::Mux::Backends(s)) => s.backends.backends.iter().find(|b| b.kind == MuxKind::NATIVE).map(|b| b.id), _ => None };
    let backend = native(&app.notice(1, commands::MuxOpen::PART, 0, |n| native(n).is_some())).unwrap();
    app.call::<commands::MuxOpen>(1, 9, MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(MuxKeyBackend { id: backend }) }.encoded());
    assert_eq!(app.result(1, 9), Outcome::Ok(Vec::new()));
    // tmux's control client in the login pane, claimed as the app claims it: its backend takes the pane's place.
    app.call::<commands::MuxClaim>(1, 13, MuxClaimParams { kind: MuxKind::TMUX, enabled: true, close_launching: true }.encoded());
    assert_eq!(app.result(1, 13), Outcome::Ok(Vec::new()));
    let tmux = "tmux -L handoff -f /dev/null -CC new-session\n".to_string();
    app.call::<commands::PtySend>(0, 10, PtySendParams { object: 1, bytes: tmux.into_bytes() }.encoded());
    assert_eq!(app.result(0, 10), Outcome::Ok(Vec::new()));
    // The app opens the client's backend (the hand-off): then its tree takes the pane's place.
    let carrier = tree(&mut app, 1, 2, terminal, |p| p.client.is_some());
    let client = carrier.client.unwrap().backend;
    app.call::<commands::MuxOpen>(1, 14, MuxOpenParams { features: None, object: 3, key: MuxKey::Backend(MuxKeyBackend { id: client }) }.encoded());
    assert_eq!(app.result(1, 14), Outcome::Ok(Vec::new()));
    // The tree that reports the client can already show the pane hidden.
    if !carrier.hidden { tree(&mut app, 1, 2, terminal, |p| p.hidden); }
    tree(&mut app, 0, 2, typed, |p| p.hidden);
    // A state, the newest wins: launchers kept (as the app claims it) show both again, then closing them hides both.
    for (call, close) in [(15, false), (16, true)] {
        app.call::<commands::MuxClaim>(1, call, MuxClaimParams { kind: MuxKind::TMUX, enabled: true, close_launching: close }.encoded());
        assert_eq!(app.result(1, call), Outcome::Ok(Vec::new()));
        tree(&mut app, 1, 2, terminal, |p| p.hidden == close);
        tree(&mut app, 0, 2, typed, |p| p.hidden == close);
    }
    // The pane ends (as herdr's hand-off retires it): the route stays, the host still answers on it.
    app.call::<commands::MuxKill>(1, 11, MuxKillParams { node: terminal }.encoded());
    assert_eq!(app.result(1, 11), Outcome::Ok(Vec::new()));
    std::thread::sleep(Duration::from_secs(2));
    app.call::<commands::SshHost>(1, 12, SshHostParams {}.encoded());
    assert_eq!(app.result(1, 12), ok::<commands::SshHost>(&logged_in(commands::SshHost::read_result(&facts).unwrap(), &fixture.root.join("home"))));
    let ended = app.notified.iter().filter_map(|e| match e { Envelope::Notify(n) if n.route == 0 => Notify::read(n.part, n.notify, &n.data), _ => None })
        .filter(|n| matches!(n, Notify::Ssh(notify::Ssh::Ended(_)))).collect::<Vec<_>>();
    assert_eq!(ended, Vec::<Notify>::new(), "the route stays");
    let _ = std::process::Command::new("/usr/bin/tmux").args(["-L", "handoff", "kill-server"]).env("HOME", fixture.root.join("home")).output();
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
    assert!(local.0.wait().unwrap().success(), "local: {}", std::fs::read_to_string(home.join("local.log")).unwrap());
    eventually(Vec::new(), || hosts(&home));
    eventually(Vec::new(), || hosts(&fixture.root.join("home")));
}

#[test]
#[cfg(target_os = "linux")]
fn mosh_without_a_helper_keeps_native_argv_terminal_and_lifetime() {
    if fixture::isolated() { return; }
    use std::{os::unix::{fs::PermissionsExt, process::ExitStatusExt}, process::Command};
    let fixture = fixture::Server::new();
    let prefix = fixture.command().iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    // Its status is stock mosh's: its exit code, or a signal that ended it as 128 + the signal (the login's `code`).
    for (index, signal, expected) in [(0, None, (Some(7), None)), (1, Some(15), (Some(128 + 15), None))] {
        let home = fixture.root.join(format!("native-{index}"));
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let output = home.join("argv");
        let program = bin.join("mosh");
        std::fs::write(&program, r#"#!/bin/sh
printf '%s\0' "$@" > "$CAPTURE"
printf 'NATIVE_READY\n'
read reply
exit 7
"#).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let args = vec![format!("--ssh={prefix}"), "--predict=never".into(), "-p".into(), "62000".into(), "--".into(), "127.0.0.1".into(), "printf".into(), "a b ' $c".into()];
        let mut command = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        command.arg("mosh").args(&args).env("HOME", &home).env("PATH", format!("{}:/usr/bin:/bin", bin.display())).env("CAPTURE", &output);
        let (mut child, mut terminal) = Process::terminal(&mut command);
        let mut ready = Vec::new();
        for _ in 0.. {
            assert!(helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(30_000))[0].0, "native mosh did not start");
            let mut bytes = [0;4096];
            let count = terminal.read(&mut bytes).unwrap_or_else(|error| panic!("native mosh ended: {error}; {}", String::from_utf8_lossy(&ready)));
            assert!(count > 0);
            ready.extend_from_slice(&bytes[..count]);
            if ready.ends_with(b"NATIVE_READY\r\n") { break; }
        }
        // Stock mosh runs with no local yet; the login's master stays for a local that finds it later to upgrade the
        // session (a_pane_login_without_a_local_is_upgraded_when_one_finds_it; the user: "we can always upgrade tab
        // from plain ssh to dispatch-helper"), and ends with it. No helper attachment or installation meanwhile.
        eventually(1, || fixture.connections());
        // Findable by a local (its socket) with the master that local's upgrade uses.
        let run = home.join(format!(".dispatch/run/{}", child.0.id()));
        for name in ["ssh.sock", "master"] { assert!(run.join(name).exists(), "{name}"); }
        assert!(!fixture.root.join("home/.dispatch").exists());
        let bytes = std::fs::read(output).unwrap();
        let mut got = bytes.split(|b| *b == 0).map(|s| String::from_utf8(s.to_vec()).unwrap()).collect::<Vec<_>>();
        assert_eq!(got.pop(), Some(String::new()));
        assert_eq!(got, args);
        match signal {
            Some(signal) => {
                unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
                // SAFETY: this guard owns the still-running child; signal only its PID.
                assert_eq!(unsafe { kill(child.0.id() as i32, signal) }, 0);
            }
            None => terminal.write_all(b"go\n").unwrap(),
        }
        eventually(true, || child.0.try_wait().unwrap().is_some());
        let status = child.0.wait().unwrap();
        assert_eq!((status.code(), status.signal()), expected);
        eventually(0, || fixture.connections());
        eventually(false, || run.join("ssh.sock").exists());
    }
}

#[test]
#[cfg(target_os = "linux")]
fn native_mosh_reaches_the_server_with_stock_address_discovery() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let home = fixture.root.join("native");
    std::fs::create_dir(&home).unwrap();
    let prefix = fixture.command().iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    let marker = fixture.root.join("home/native-server");
    // Exercise stock mosh's real discovery/setup without starting an unowned detached server.
    let server = format!("/bin/sh -c {} --", contract::quote(&format!("printf NATIVE_SERVER > {}; exit 7", contract::quote(marker.to_str().unwrap()))));
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    command.args(["mosh", &format!("--ssh={prefix}"), &format!("--server={server}"), "127.0.0.1"])
        .env("HOME", &home).env("TERM", "xterm-256color").env("PATH", "/usr/bin:/bin");
    let (mut child, mut terminal) = Process::terminal(&mut command);
    let (mut output, start) = (Vec::new(), Instant::now());
    for _ in 0.. {
        assert!(start.elapsed() < Duration::from_secs(30), "native mosh setup did not end");
        if helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 {
            let mut bytes = [0;4096];
            match terminal.read(&mut bytes) { Ok(n) => output.extend_from_slice(&bytes[..n]), Err(_) => {} }
        }
        if child.0.try_wait().unwrap().is_some() { break; }
    }
    assert_eq!(std::fs::read(&marker).ok(), Some(b"NATIVE_SERVER".to_vec()), "{}", String::from_utf8_lossy(&output));
    assert!(!child.0.wait().unwrap().success());
    eventually(0, || fixture.connections());
    assert!(!fixture.root.join("home/.dispatch").exists());
}

/// A host behind NAT or a port forward: its ssh connection arrived at an address of its own (a documentation one,
/// RFC 5737) this side cannot reach; its UDP server listens on every address (`any`: this machine has no 192.0.2.2 to
/// bind). UDP comes up at the host ssh reached: nothing the host knows of its own address is used. The helper as that
/// host runs it, in `root`.
fn natted(root: &Path) -> PathBuf {
    let natted = root.join("natted");
    let script = format!("#!/bin/sh\nSSH_CONNECTION='192.0.2.1 40000 192.0.2.2 22' DISPATCH_PROTOCOL_UDP_BIND=any exec '{}' \"$@\"\n", env!("CARGO_BIN_EXE_dispatch-helper"));
    std::fs::write(&natted, script).unwrap();
    std::fs::set_permissions(&natted, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    natted
}

#[test]
#[cfg(target_os = "linux")]
fn plain_terminal_uses_the_helper_on_ssh_and_udp() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let home = fixture.root.join("viewer");
    std::fs::create_dir(&home).unwrap();
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let prefix = args.iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    // NAT'd: the CLI's exec rides its ControlMaster, whose configuration (not the exec's) says where the host is.
    let server = format!("--server={}", natted(&fixture.root).display());
    for (mode, connections) in [("", 0), ("--pipe", 1), ("--udp", 0), (server.as_str(), 0), ("mosh", 0)] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        if mode == "mosh" {
            command.args(["mosh", &format!("--ssh={prefix}"), "-p", "1024:49151", "--bind-server=127.0.0.1"]);
        } else {
            command.arg("ssh").args((!mode.is_empty()).then_some(mode)).args(&args[at..]);
        }
        command.arg("127.0.0.1").env("HOME", &home);
        if mode != "--pipe" { command.env("DISPATCH_TRANSPORT", "udp"); }
        let (mut child, mut terminal) = Process::terminal(&mut command);
        let _consent = Consent::new(&home, child.0.id());
        let (mut capture, mut sent, mut screen) = (Vec::new(), false, Vec::new());
        let mut expected = vec![" ".repeat(80); 24];
        expected[0].replace_range(..7, "CLI-317");
        let start = Instant::now();
        for _ in 0.. {
            assert!(start.elapsed() < Duration::from_secs(60), "CLI did not draw on {mode:?}");
            if !helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 { continue; }
            let mut bytes = [0u8; 65536];
            let n = terminal.read(&mut bytes).unwrap();
            assert!(n > 0);
            capture.extend_from_slice(&bytes[..n]);
            if !sent {
                terminal.write_all(b"stty -echo; PS1=''; clear; printf '\\033[=31;1u\\033[?2004h\\033[?1003h\\033[?1016h\\033[?1036h\\033[?5522h\\033[?1035hCLI-%s' 317\n").unwrap();
                sent = true;
            }
            let snapshot = helper::view::__TESTS(&capture).0;
            let buffer = usize::from(snapshot.frame.display.alt);
            screen = snapshot.buffers[buffer].iter().map(|r| r.line.cells.iter().map(|c| if c.text == 0 { " ".into() } else { r.line.text(*c) }).collect::<String>()).collect();
            if screen == expected && snapshot.frame.display.modes.kitty == 31 {
                let expected = helper::view::__TESTS(b"\x1b[=31;1u\x1b[?2004h\x1b[?1003h\x1b[?1016h\x1b[?1036h\x1b[?5522h\x1b[?1035h").0.frame.display.modes;
                assert_eq!(snapshot.frame.display.modes, expected);
                break;
            }
        }
        assert_eq!(screen, expected);
        eventually(connections, || fixture.connections());
        // Releasing the old SSH helper is asynchronous; the UDP helper is already serving this view.
        eventually(1, || hosts(&fixture.root.join("home")).len());
        // It exits with its remote shell's status, as ssh does.
        terminal.write_all(b"exit 7\n").unwrap();
        eventually(true, || child.0.try_wait().unwrap().is_some());
        assert_eq!(child.0.wait().unwrap().code(), Some(7), "{mode:?}");
        for _ in 0.. {
            if !helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(0))[0].0 { break; }
            let mut bytes = [0u8; 65536];
            match terminal.read(&mut bytes) {
                Ok(0) | Err(_) => break,
                Ok(n) => capture.extend_from_slice(&bytes[..n]),
            }
        }
        // A stray keyboard push would leave the remote flags underneath the cleared frame.
        capture.extend_from_slice(b"\x1b[<u");
        assert_eq!(helper::view::__TESTS(&capture).0.frame.display.modes, helper::view::__TESTS(&[]).0.frame.display.modes);
        eventually(Vec::new(), || hosts(&fixture.root.join("home")));
        eventually(0, || fixture.connections());
    }
}

/// In a local's pane consent comes before anything but `ssh -G` runs (the old launcher asked its app first): no host is
/// reached the user did not agree to. Its scope names the login's ssh as configured (DISPATCH_SSH_EXECUTABLE); an
/// ordinary choice is the plain ssh after it.
#[test]
#[cfg(target_os = "linux")]
fn a_pane_login_asks_consent_before_its_ssh_runs() {
    if fixture::isolated() { return; }
    use messages::api::{PermissionDecision, PermissionRequest};
    let fixture = fixture::Server::new();
    let home = fixture.root.join("consent-first");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (spy, started) = (fixture.root.join("ssh-spy"), fixture.root.join("ssh-started"));
    std::fs::write(&spy, format!("#!/bin/sh\nif [ \"$1\" != -G ]; then printf 'started\\n' >> {}; fi\nexec /usr/bin/ssh \"$@\"\n", contract::quote(started.to_str().unwrap()))).unwrap();
    std::fs::set_permissions(&spy, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
    pane(&mut app, None, 3);
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let login = format!("DISPATCH_SSH_EXECUTABLE={} ssh {} 127.0.0.1\n", contract::quote(spy.to_str().unwrap()), args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "));
    app.call::<commands::PtySend>(0, 7, messages::api::PtySendParams { object: 1, bytes: login.into_bytes() }.encoded());
    assert_eq!(app.result(0, 7), Outcome::Ok(Vec::new()));
    let question = app.question::<commands::PermissionAsk>();
    let request = PermissionRequest::decode(&question.params).unwrap();
    assert_eq!((request.scope.executable.as_str(), started.exists()), (spy.to_str().unwrap(), false));
    let ordinary = PermissionDecision { capabilities: Some(Vec::new()) };
    app.send(Envelope::Result(EnvelopeResult { route: 0, call: question.call, outcome: ok::<commands::PermissionAsk>(&ordinary) }));
    eventually(true, || started.exists());
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
}

#[test]
#[cfg(target_os = "linux")]
fn a_helper_that_cannot_start_leaves_the_ordinary_session_and_its_status() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    // The host takes no upload, or its helper answers something else first (as the app's bootstrap fallback fixture):
    // the login goes on as ordinary ssh over its master, running its command, says why on its terminal as the old
    // login did, and ends with that command's status.
    for (stage, case) in [("upload", "*'cat >'*) exit 1;;"), ("greeting", "*DISPATCH_START*) printf 'DISPATCH_START\\ninvalid-greeting'; exit 0;;")] {
    let home = fixture.root.join(stage);
    std::fs::create_dir(&home).unwrap();
    let ssh = fixture.root.join(format!("ssh-{stage}"));
    std::fs::write(&ssh, format!("#!/bin/sh\nfor last; do :; done\ncase \"$last\" in {case} esac\nexec /usr/bin/ssh \"$@\"\n")).unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    command.arg("ssh").args(&args[at..]).args(["-tt", "127.0.0.1", "printf 'FALLBACK_%s' OK; exit 23"]).env("HOME", &home).env("DISPATCH_SSH_EXECUTABLE", &ssh);
    let (mut child, mut terminal) = Process::terminal(&mut command);
    let _consent = Consent::new(&home, child.0.id());
    let output = drained(&mut child, &mut terminal);
    let text = String::from_utf8_lossy(&output);
    let said = text.lines().filter(|l| l.starts_with("Dispatch SSH integration unavailable (") && l.trim_end_matches('\r').ends_with("); opening the remote shell.")).count();
    assert_eq!((child.0.wait().unwrap().code(), text.contains("FALLBACK_OK"), said), (Some(23), true, 1), "{stage}: {text}");
    }
}

/// A host program's clipboard write and desktop notification reach the terminal the login runs in, as a terminal tells
/// them on (OSC 52 with the text, OSC 777), so the pane it shows hears them as from a program of its own (the old login
/// was a plain remote shell in the pane: its OSC went straight there). Its terminal is raw before its local hears that
/// the pane is there (ssh.opened with its terminal): typing from then on reaches the host as typed.
#[test]
#[cfg(target_os = "linux")]
fn a_host_programs_clipboard_and_notification_reach_the_terminal() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let home = fixture.root.join("viewer");
    std::fs::create_dir(&home).unwrap();
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    command.arg("ssh").args(&args[at..]).args(["-tt", "127.0.0.1", "printf '\\033]52;c;aGk=\\007\\033]777;notify;T;B\\007'; sleep 1"]).env("HOME", &home);
    let (mut child, mut terminal) = Process::terminal(&mut command);
    let consent = Consent::watching(&home, child.0.id(), Some(terminal.try_clone().unwrap()));
    let output = drained(&mut child, &mut terminal);
    let told = |sequence: &[u8]| output.windows(sequence.len()).filter(|w| *w == sequence).count();
    let cooked = *consent.cooked.lock().unwrap();
    assert_eq!((child.0.wait().unwrap().code(), told(b"\x1b]52;c;aGk=\x1b\\"), told(b"\x1b]777;notify;T;B\x1b\\"), cooked), (Some(0), 1, 1, Some(false)), "{}", String::from_utf8_lossy(&output));
}

/// A host that ends while its view is open (its connection lost) ends the login once its local lets it go (while one
/// holds it, the login stays offline for it: cli.rs `offline`). The login is one process (no workers) and nothing it
/// started stays, none waiting on another to finish a shared stream first (surface.rs Pipe::finish).
#[test]
#[cfg(target_os = "linux")]
fn a_login_ends_with_its_host() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let home = fixture.root.join("ended");
    std::fs::create_dir(&home).unwrap();
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    // On ssh's channel (--pipe): the host's loss is the connection's end. Over UDP the session outlives a silent host as
    // mosh's does (spec "Server over server").
    command.args(["ssh", "--pipe"]).args(&args[at..]).args(["-tt", "127.0.0.1", "printf 'HOST_%s\\n' READY; sleep 60"]).env("HOME", &home);
    let (mut child, mut terminal) = Process::terminal(&mut command);
    let consent = Consent::new(&home, child.0.id());
    let (mut output, start) = (Vec::new(), Instant::now());
    for _ in 0.. {
        if output.windows(10).any(|w| w == b"HOST_READY") { break; }
        assert!(start.elapsed() < Duration::from_secs(30), "the view never opened: {}", String::from_utf8_lossy(&output));
        if !helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 { continue; }
        let mut bytes = [0u8; 65536];
        let n = terminal.read(&mut bytes).unwrap();
        output.extend_from_slice(&bytes[..n]);
    }
    let renderer = child.0.id();
    let broker: Vec<u32> = std::fs::read_to_string(format!("/proc/{renderer}/task/{renderer}/children")).unwrap().split_whitespace().map(|p| p.parse().unwrap()).collect();
    let workers: Vec<String> = broker.iter().map(|pid| std::fs::read_to_string(format!("/proc/{pid}/cmdline")).unwrap().split('\0').next().unwrap_or_default().to_owned()).collect();
    // The host's helper (on UDP its own server, outliving ssh) ends with its connection: the processes of the fixture's
    // remote account (HOME is its home) go.
    fixture.kill();
    let remote = format!("HOME={}", fixture.root.join("home").display());
    unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
    for pid in std::fs::read_dir("/proc").unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()?.parse::<i32>().ok()) {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        if environ.split(|b| *b == 0).any(|v| v == remote.as_bytes()) { unsafe { kill(pid, 9); } }
    }
    drop(consent);
    let start = Instant::now();
    let alive = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.rsplit(')').next().unwrap().trim_start().starts_with('Z'));
    for _ in 0.. {
        let ended = child.0.try_wait().unwrap().is_some();
        if ended && !broker.iter().copied().any(alive) || start.elapsed() > Duration::from_secs(20) { break; }
        if helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 { let _ = terminal.read(&mut [0u8; 65536]); }
    }
    // On a hang: who still holds which socket (every process's descriptors naming a socket the two hold, and where each waits).
    let sockets = |pid: u32| std::fs::read_dir(format!("/proc/{pid}/fd")).map(|d| d.filter_map(|e| { let e = e.ok()?; Some((e.file_name().into_string().ok()?, std::fs::read_link(e.path()).ok()?.display().to_string())) }).filter(|(_, l)| l.starts_with("socket:")).collect::<Vec<_>>()).unwrap_or_default();
    let ours: Vec<String> = std::iter::once(renderer).chain(broker.iter().copied()).flat_map(|pid| sockets(pid).into_iter().map(|(_, l)| l)).collect();
    let holders: Vec<String> = std::fs::read_dir("/proc").unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()?.parse::<u32>().ok()).flat_map(|pid| {
        let comm = std::fs::read_to_string(format!("/proc/{pid}/cmdline")).unwrap_or_default().replace('\0', " ");
        let wchan = std::fs::read_to_string(format!("/proc/{pid}/wchan")).unwrap_or_default();
        sockets(pid).into_iter().filter(|(_, l)| ours.contains(l)).map(move |(fd, l)| format!("{pid} fd {fd} {l} wchan {wchan} {comm}")).collect::<Vec<_>>()
    }).collect();
    // Its children are its connection's ssh alone: no worker of its own.
    assert_eq!((workers.iter().all(|program| program.rsplit('/').next() == Some("ssh")), child.0.try_wait().unwrap().is_some(), broker.iter().copied().any(alive)), (true, true, false), "renderer {renderer} broker {broker:?}\n{}", holders.join("\n"));
}

/// A login whose helper cannot start goes on as the ordinary ssh session in its pane; a tmux control-mode client started
/// there is the pane's, as from plain ssh (upstream SSHBootstrapFallback: "ordinary tmux control mode still renders when
/// auxiliary setup fails"): started by the remote shell (SSH_CONNECTION set; the pane's own shell has none), with ssh
/// the pane's foreground.
#[test]
#[cfg(target_os = "linux")]
fn an_ordinary_session_hands_tmux_control_mode_to_its_pane() {
    if fixture::isolated() { return; }
    use messages::api::{Notify, PtySendParams, notify::Pty};
    let fixture = fixture::Server::new();
    let home = fixture.root.join("viewer");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let socket = fixture.root.join("edge.sock");
    let tmux = |args: &[&str]| std::process::Command::new("/usr/bin/tmux").arg("-S").arg(&socket).args(args)
        .env_clear().env("HOME", &home).env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh").env("TERM", "xterm-256color").env("LANG", "C.UTF-8").output().unwrap();
    let started = tmux(&["-f", "/dev/null", "new-session", "-d", "-s", "edge", "-x", "80", "-y", "24", "/bin/sh"]);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    let ssh = fixture.root.join("ssh-without-upload");
    std::fs::write(&ssh, "#!/bin/sh\nfor last; do :; done\ncase \"$last\" in *'cat >'*) exit 1;; esac\nexec /usr/bin/ssh \"$@\"\n").unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Falling back to the ordinary session is auto's (udp refuses it: strict_udp_refuses_a_host_where_no_helper_starts).
        let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "auto")]);
        let pane = pane(&mut app, None, 3);
        let args = fixture.command();
        let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
        let typed = format!("DISPATCH_SSH_EXECUTABLE={} ssh {} 127.0.0.1\n", contract::quote(ssh.to_str().unwrap()), args[at..].iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" "));
        let send = |app: &mut App, call: u64, bytes: String| {
            app.call::<commands::PtySend>(0, call, PtySendParams { object: 1, bytes: bytes.into_bytes() }.encoded());
            assert_eq!(app.result(0, call), Outcome::Ok(Vec::new()));
        };
        send(&mut app, 7, typed);
        app.consent();
        let shows = |app: &mut App, marker: &str| drop(app.notice(0, commands::PtyOpen::PART, 0, |n| matches!(n, Notify::Pty(Pty::State(s)) if s.object == 1 && s.state.as_ref().is_some_and(|state| screen(state).iter().any(|line| line.contains(marker))))));
        shows(&mut app, "opening the remote shell.");
        send(&mut app, 8, "printf '%s_READY\\n' \"${SSH_CONNECTION:+ORDINARY}\"\n".into());
        shows(&mut app, "ORDINARY_READY");
        send(&mut app, 9, format!("exec /usr/bin/tmux -S {} -CC attach -t edge\n", contract::quote(socket.to_str().unwrap())));
        // Its foreground is sampled: the first tree with the client may still show the one sampled before ssh started.
        tree(&mut app, 0, 2, pane, |p| p.client.is_some() && p.foreground.iter().map(|f| f.name.as_str()).eq(["ssh"]));
        drop(app);
        eventually(true, || local.0.try_wait().unwrap().is_some());
    }));
    let _ = tmux(&["kill-server"]);
    if let Err(panic) = result { std::panic::resume_unwind(panic); }
}

#[test]
#[cfg(target_os = "linux")]
fn plain_terminal_keeps_the_whole_history_and_wrapped_lines() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let home = fixture.root.join("viewer");
    std::fs::create_dir(&home).unwrap();
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let prefix = args.iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    let expected = std::iter::once("HISTORY_BEGIN".to_string()).chain((1..=256).map(|n| format!("R{n:04}:{n:090}")))
        .chain(std::iter::once("HISTORY_DONE".to_string())).collect::<Vec<_>>();
    for (mode, ending) in ["--pipe", "--udp", "mosh"].into_iter().flat_map(|mode| ["\n", "exit\n", "printf '\\033[?1049h'; exit\n"].map(|ending| (mode, ending))) {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        if mode == "mosh" {
            command.args(["mosh", &format!("--ssh={prefix}"), "-n", "-p", "1024:49151", "--bind-server=127.0.0.1"]);
        } else {
            command.args(["ssh", mode]).args(&args[at..]);
        }
        command.arg("127.0.0.1").env("HOME", &home);
        if mode != "--pipe" { command.env("DISPATCH_TRANSPORT", "udp"); }
        let (mut child, mut terminal) = Process::terminal(&mut command);
        let _consent = Consent::new(&home, child.0.id());
        let (mut capture, mut sent, mut got) = (Vec::new(), false, Vec::new());
        // On what the terminal shows, not on a total time: a login is as slow as its machine (each one hashes the debug
        // helper it installs, ~470 MB), but one that shows nothing new for a minute is stuck.
        let mut heard = Instant::now();
        for _ in 0.. {
            assert!(heard.elapsed() < Duration::from_secs(60), "{mode} ending={ending:?}: nothing new for a minute; so far {got:?}");
            if !helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 { continue; }
            heard = Instant::now();
            let mut bytes = [0;65536];
            let count = match terminal.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.raw_os_error() == Some(5) => break,
                Err(error) => panic!("{error}"),
            };
            capture.extend_from_slice(&bytes[..count]);
            if !sent {
                terminal.write_all(b"stty -echo; PS1=''; clear; printf 'HISTORY_BEGIN\\n'; for n in $(seq 1 256); do printf 'R%04d:%090d\\n' \"$n\" \"$n\"; done; printf 'HISTORY_DONE\\n'; ").unwrap();
                terminal.write_all(ending.as_bytes()).unwrap();
                sent = true;
            }
            let rows = lines(&capture);
            if let Some(first) = rows.iter().position(|row| row == "HISTORY_BEGIN") {
                let rows = &rows[first..];
                let end = rows.iter().position(|row| row == "HISTORY_DONE").map_or(rows.len(), |at| at + 1);
                got = rows[..end].to_vec();
                if got == expected { break; }
            }
        }
        assert_eq!(got, expected, "{mode} ending={ending:?}");
        if ending == "\n" { terminal.write_all(b"exit\n").unwrap(); }
        eventually(true, || child.0.try_wait().unwrap().is_some());
        assert!(child.0.wait().unwrap().success());
        eventually(Vec::new(), || hosts(&fixture.root.join("home")));
        eventually(0, || fixture.connections());
    }
}

#[test]
#[cfg(target_os = "linux")]
fn typed_commands_preserve_remote_words_and_setup_arguments() {
    if fixture::isolated() { return; }
    use std::os::unix::fs::DirBuilderExt;
    let fixture = fixture::Server::new();
    let installed = fixture.root.join("home/.dispatch/bin/versions/present/dispatch-helper");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(installed.parent().unwrap()).unwrap();
    // The fixture can live on another filesystem than Cargo's build (TMPDIR on tmpfs).
    std::fs::copy(env!("CARGO_BIN_EXE_dispatch-helper"), &installed).unwrap();
    let prefix = fixture.command().iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    for (kind, interactive) in ["ssh", "mosh"].into_iter().flat_map(|kind| [true, false].map(|interactive| (kind, interactive))) {
        let home = fixture.root.join(format!("command-{kind}-{interactive}"));
        std::fs::create_dir(&home).unwrap();
        let wrapper = home.join("ssh");
        std::fs::write(&wrapper, format!("#!/bin/sh\nprintf '%s\\000' \"$@\" > {}.$$.argv\nexec {prefix} \"$@\"\n", contract::quote(home.join("setup").to_str().unwrap()))).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let script = format!("stty -echo; printf 'REMOTE_BEGIN\\n%s\\n' \"$1\"; {}; printf 'REMOTE_DONE\\n'", if interactive { "read reply; printf '%s\\n' \"$reply\"" } else { "printf 'finite\\n'" });
        let words = ["/bin/sh", "-c", &script, "remote", "a b ' $c"];
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        command.args([kind, &format!("--ssh={}", contract::quote(wrapper.to_str().unwrap()))]);
        if kind == "ssh" {
            command.args(["-tt", "127.0.0.1", &words.map(contract::quote).join(" ")]);
        } else {
            command.args(["-p", "1024:49151", "--bind-server=127.0.0.1", "127.0.0.1"]).args(words);
        }
        command.env("HOME", &home);
        let (mut child, mut terminal) = Process::terminal(&mut command);
        let _consent = Consent::new(&home, child.0.id());
        let (mut capture, mut sent, start) = (Vec::new(), false, Instant::now());
        for _ in 0.. {
            assert!(start.elapsed() < Duration::from_secs(30), "remote command did not end: {}", String::from_utf8_lossy(&capture));
            if helper::io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 {
                let mut bytes = [0;65536];
                match terminal.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => capture.extend_from_slice(&bytes[..n]),
                    Err(e) if e.raw_os_error() == Some(5) => break,
                    Err(e) => panic!("{e}"),
                }
                if interactive && !sent && lines(&capture).iter().any(|line| line == "a b ' $c") {
                    terminal.write_all(b"reply ' $value\n").unwrap();
                    sent = true;
                }
            }
            if child.0.try_wait().unwrap().is_some() { break; }
        }
        let rows = lines(&capture);
        let first = rows.iter().position(|row| row == "REMOTE_BEGIN").unwrap_or(rows.len());
        let last = rows.iter().position(|row| row == "REMOTE_DONE").map_or(rows.len(), |at| at + 1);
        assert_eq!(&rows[first..last], ["REMOTE_BEGIN", "a b ' $c", if interactive { "reply ' $value" } else { "finite" }, "REMOTE_DONE"], "{}", String::from_utf8_lossy(&capture));
        eventually(true, || child.0.try_wait().unwrap().is_some());
        assert!(child.0.wait().unwrap().success());
        let setup = std::fs::read_dir(&home).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == "argv"))
            .map(|path| std::fs::read(path).unwrap().split(|b| *b == 0).filter(|v| !v.is_empty()).map(|v| String::from_utf8(v.to_vec()).unwrap()).collect::<Vec<_>>())
            .filter(|argv| argv.iter().any(|v| v.contains("ControlMaster=no")) && argv.iter().any(|v| v == "-T")).collect::<Vec<_>>();
        assert!(!setup.is_empty(), "setup must reuse the authenticated master");
        for argv in setup {
            let (master, script) = (argv[3].as_str(), argv.last().unwrap().as_str());
            let expected = ["-F", "/dev/null", "-S", master, "-o", "ControlMaster=no", "-o", "ProxyCommand=/usr/bin/false",
                "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes", "-o", "ConnectTimeout=3", "-T", "--", "127.0.0.1", script].map(String::from);
            assert_eq!(argv, expected, "{kind}");
        }
        eventually(Vec::new(), || hosts(&fixture.root.join("home")));
        eventually(0, || fixture.connections());
    }
}

#[cfg(target_os = "linux")]
fn lines(capture: &[u8]) -> Vec<String> {
    let (snapshot, mut lines) = helper::view::__TESTS(capture);
    lines.extend(snapshot.buffers[0].iter().map(|row| row.line.clone()));
    let (mut rows, mut text) = (Vec::new(), String::new());
    for line in lines {
        for cell in &line.cells[..line.used()] { text.push_str(&if cell.text == 0 { " ".to_string() } else { line.text(*cell) }); }
        if !line.wrapped { rows.push(std::mem::take(&mut text)); }
    }
    rows
}

/// A pty state's screen, a row of text per line.
#[cfg(target_os = "linux")]
fn screen(state: &messages::api::PtyState) -> Vec<String> {
    let snapshot = helper::view::snapshot(state).unwrap();
    snapshot.buffers[0].iter().map(|r| r.line.cells.iter().map(|c| if c.text == 0 { " ".into() } else { r.line.text(*c) }).collect()).collect()
}

/// The app's pane (pty `object` on `route`) as it showed it last, once it showed `expected` or within a bound only a
/// failure reaches.
#[cfg(target_os = "linux")]
fn shown(app: &mut App, route: u64, object: u32, expected: &[String]) -> Vec<String> { shown_using(app, route, object, expected, screen) }

#[cfg(target_os = "linux")]
fn shown_using(app: &mut App, route:u64, object:u32, expected:&[String], decode:impl Fn(&messages::api::PtyState)->Vec<String>) -> Vec<String> {
    use messages::api::{Notify, notify::Pty};
    let (start, mut last) = (Instant::now(), Vec::new());
    for _ in 0.. {
        for envelope in std::mem::take(&mut app.notified) {
            match &envelope {
                Envelope::Notify(n) if n.route == route => match Notify::read(n.part, n.notify, &n.data) {
                    Some(Notify::Pty(Pty::State(s))) if s.object == object => last = s.state.as_ref().map(&decode).unwrap_or_default(),
                    _ => app.notified.push(envelope),
                },
                _ => app.notified.push(envelope),
            }
        }
        if last == expected || start.elapsed() > Duration::from_secs(30) { return last; }
        if helper::io::wait(&[(app.link.as_raw_fd(), false)], Some(100))[0].0 { app.read(); }
    }
    unreachable!()
}

/// A command's result as the surface writes it.
fn ok<C: Call>(v: &C::Result) -> Outcome {
    let mut bytes = Vec::new();
    C::write_result(v, &mut bytes);
    Outcome::Ok(bytes)
}

/// Waits for `got()` to be `expected` (what processes do after the call that started it), within a bound only a
/// failure reaches.
fn eventually<T: PartialEq + std::fmt::Debug>(expected: T, mut got: impl FnMut() -> T) {
    for _ in 0..200 {
        if got() == expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(got(), expected);
}

/// The helpers running with `home` as their home: the live dispatch-helper processes (the test's own pid namespace:
/// fixture::isolated) whose environment has it, without their plugins' workers: the stats samples a helper with a viewer
/// takes (`dispatch-helper stats-worker <slot> <local>`), and a child before its exec, still a copy of its helper.
#[cfg(target_os = "linux")]
fn hosts(home: &Path) -> Vec<u32> {
    let mut variable = b"HOME=".to_vec();
    variable.extend(home.as_os_str().as_bytes());
    // Each with its parent (the field after the parenthesized name and the state) and its arguments.
    let helpers: std::collections::BTreeMap<u32, (u32, Vec<u8>)> = std::fs::read_dir("/proc").unwrap().filter_map(|entry| {
        let pid = entry.ok()?.file_name().to_str()?.parse::<u32>().ok()?;
        // A zombie has no executable to read: it ended.
        let executable = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        let environment = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        let parent = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?.rsplit_once(") ")?.1.split(' ').nth(1)?.parse().ok()?;
        let arguments = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        (executable.file_name()? == "dispatch-helper" && environment.split(|b| *b == 0).any(|v| v == variable)).then_some((pid, (parent, arguments)))
    }).collect();
    let worker = |(parent, arguments): &(u32, Vec<u8>)| arguments.split(|b| *b == 0).nth(1) == Some(b"stats-worker")
        || helpers.get(parent).is_some_and(|(_, theirs)| theirs == arguments);
    helpers.iter().filter(|(_, helper)| !worker(helper)).map(|(pid, _)| *pid).collect()
}

#[test]
#[cfg(target_os = "linux")]
fn udp_open_waits_for_ready_and_reuses_the_server() {
    if fixture::isolated() { return; }
    let root = root("udp-reuse");
    let capture = root.join("helper-%p.rpl.zst");
    let (mut app, mut local) = Process::local(&root,&[("DISPATCH_PROTOCOL_UDP_BIND","127.0.0.1"),("DISPATCH_CAPTURE",capture.to_str().unwrap())]);
    app.call::<commands::UdpOpen>(0,1,UdpOpenParams { client: None, ..Default::default() }.encoded());
    let Outcome::Ok(bytes) = app.result(0,1) else { panic!("udp.open failed") };
    let first = commands::UdpOpen::read_result(&bytes).unwrap();
    let mut ready = hosts(&root);
    ready.sort();
    assert_eq!(ready.len(),2,"udp.open must wait until its server's parts are ready");
    let connect = |at: &messages::api::UdpServer| {
        use helper::udp::{Lanes,conn,key::Key,way::Way};
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect((std::net::Ipv4Addr::LOCALHOST,at.port)).unwrap();
        socket.set_read_timeout(Some(ssh::QUIET)).unwrap();
        let key = Key(at.key.as_slice().try_into().unwrap());
        let mut link = Lanes::new(Way::udp(key,ssp::transport::Role::Client,conn::VIEWER,Some(at.epoch.unwrap_or(1))).unwrap(),true);
        link.push(Envelope::Call(EnvelopeCall { route:0,call:1,part:commands::SshHost::PART,command:commands::SshHost::ID,params:SshHostParams {}.encoded() }));
        for packet in link.datagrams(0).unwrap() { socket.send(&packet).unwrap(); }
        let mut buffer = vec![0;65536];
        let result = (0..).find_map(|_| {
            let n = socket.recv(&mut buffer).unwrap();
            link.open(1,&buffer[..n]).unwrap().0.into_iter().find_map(|e|match e {
                Envelope::Result(r) if r.call == 1 => Some(r.outcome), _ => None,
            })
        }).unwrap();
        (result,link,socket)
    };
    let (first_result,_,_) = connect(&first);
    app.call::<commands::UdpOpen>(0,2,UdpOpenParams { client: None, ..Default::default() }.encoded());
    let Outcome::Ok(bytes) = app.result(0,2) else { panic!("repeated udp.open failed") };
    let next = commands::UdpOpen::read_result(&bytes).unwrap();
    assert_eq!((first.epoch,next.epoch),(Some(1),Some(2)));
    let (next_result,mut link,socket) = connect(&next);
    assert!(matches!(first_result,Outcome::Ok(_)) && first_result == next_result,"same backend host after takeover");
    #[cfg(feature = "capture")]
    assert_eq!(std::fs::read_dir(&root).unwrap().filter_map(Result::ok).filter(|p|p.file_name().to_str().is_some_and(|n|n.starts_with("engine-") && n.ends_with(".rpl.zst"))).count(),2,"one backend for the control helper and one for the reusable UDP server");
    let mut live = hosts(&root);
    live.sort();
    assert!(next.key == first.key,"reconnect keeps the session key");
    assert_eq!((next.port,live),(first.port,ready));
    app.call::<commands::UdpClose>(0,3,UdpCloseParams { port:first.port,epoch:first.epoch , client: None, key: None }.encoded());
    assert_eq!(app.result(0,3),Outcome::Ok(Vec::new()));
    socket.send(&link.bye(100).unwrap()).unwrap();
    eventually(1,|| hosts(&root).len());
    drop(app);
    eventually(true,|| local.0.try_wait().unwrap().is_some());
    std::fs::remove_dir_all(root).unwrap();
}

/// A file 1 MiB at a time: a debug helper is hundreds of MB, two whole copies of it took the test near 1 GiB.
fn chunks(path: &Path) -> impl Iterator<Item = Vec<u8>> {
    let mut file = File::open(path).unwrap();
    std::iter::from_fn(move || {
        let mut chunk = Vec::new();
        (&mut file).take(1 << 20).read_to_end(&mut chunk).unwrap();
        (!chunk.is_empty()).then_some(chunk)
    })
}

#[test]
fn ssh_open_over_both_transports_on_udp_or_the_channel() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let home = fixture.root.join("home");
    let me = Path::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    let mut state = messages::sha256::State::new();
    chunks(me).for_each(|chunk| state.update(&chunk));
    let digest: String = state.finish().iter().map(|b| format!("{b:02x}")).collect();
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => "darwin-universal",
        (_, "aarch64") => "linux-aarch64",
        _ => "linux-x86_64",
    };
    let payload = vec![SshPayload { platform: platform.into(), path: env!("CARGO_BIN_EXE_dispatch-helper").as_bytes().to_vec() }];
    let openssh = SshTransport::Openssh(SshTransportOpenssh { command: fixture.command() });
    let key = |name: &str| fixture.root.join(name).as_os_str().as_bytes().to_vec();
    let russh = SshTransport::Swift(SshTransportSwift { port: Some(fixture.port), user: fixture.user.clone(), identity: key("user"), known: key("known"), credentials: None });
    // A real ready server bound away from the SSH peer models blocked UDP. A sleeping replacement cannot signal
    // readiness and now tests server startup failure instead of network fallback. Keep the slow host start.
    let blocked = fixture.root.join("blocked");
    let script = format!("#!/bin/sh\nsleep 4\nDISPATCH_PROTOCOL_UDP_BIND=127.0.0.2 exec '{}' \"$@\"\n", env!("CARGO_BIN_EXE_dispatch-helper"));
    std::fs::write(&blocked, script).unwrap();
    let natted = natted(&fixture.root);
    std::fs::set_permissions(&blocked, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let (mut app, server) = App::start();
    // What host this is, as this helper says it (ssh.host on route 0): the hosts opened here are this machine and
    // account too, and each route carries what their helpers said.
    app.call::<commands::SshHost>(0, 100, SshHostParams {}.encoded());
    let Outcome::Ok(data) = app.result(0, 100) else { panic!("ssh.host") };
    let here = commands::SshHost::read_result(&data).unwrap();
    assert!(matches!(here, SshHost { identity: Some(_), account: Some(_) }), "{here:?}");
    // Multi-hop: ssh reaches the host through a jump (this server again), so this side has no address of the host's.
    let jump = fixture.command().iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    let proxied = SshTransport::Openssh(SshTransportOpenssh { command: [fixture.command(), vec![format!("-oProxyCommand={jump} -W %h:%p 127.0.0.1")]].concat() });
    // (transport, `pipe` (absent: UDP, as false), the helper run instead of the payload's, the ssh connections the
    // session keeps (the channel's; through a jump, the jump's too), why the route is on ssh's channel).
    let cases = [
        (openssh.clone(), Some(true), None, 1, None),
        (russh.clone(), None, None, 0, None),
        (openssh.clone(), Some(false), None, 0, None),
        (russh.clone(), Some(false), None, 0, None),
        (openssh.clone(), Some(false), Some(blocked.display().to_string()), 1, Some("udp blocked")),
        (openssh, None, Some(natted.display().to_string()), 0, None),
        (russh, None, Some(natted.display().to_string()), 0, None),
        (proxied, None, None, 2, Some("multi-hop")),
    ];
    for (index, (transport, pipe, helper, kept, reason)) in cases.into_iter().enumerate() {
        let (open, route) = (1 + 10 * index as u64, 1 + index as u64);
        let (falls, payload) = (reason == Some("udp blocked"), if helper.is_some() { Vec::new() } else { payload.clone() });
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport, server: helper, payload, pipe, permission: permission::grant(), scope: None , client: None, plain: false, launcher: None };
        let begun = Instant::now();
        app.call::<commands::SshOpen>(0, open, params.encoded());
        let (transport, reason) = (if kept == 0 { messages::api::HostTransport::UDP } else { messages::api::HostTransport::SSH }, reason.map(String::from));
        assert_eq!(app.result(0, open), ok::<commands::SshOpen>(&SshRoute { route, host: Some(logged_in(here.clone(), &fixture.root.join("home"))), transport, reason }), "ssh.open {index}");
        // Installed once (the first open), run from the cache after.
        assert!(chunks(&home.join(format!(".dispatch/bin/versions/{digest}/dispatch-helper"))).eq(chunks(me)), "the installed copy is the payload");
        // On the channel once UDP had as long as the start (4 s and more; at least 3 s).
        assert!(!falls || begun.elapsed() >= Duration::from_secs(8), "fell back after {:?}", begun.elapsed());
        // Of the ssh connections (the bootstrap's, the session's), the channel's alone stays: on UDP the route works on.
        eventually(kept, || fixture.connections());
        // Relayed to the host and answered there, on ssh's channel or UDP alike (the same surface): a UDP server of its
        // own, closed again.
        app.call::<commands::UdpOpen>(route, open + 1, UdpOpenParams { client: None, ..Default::default() }.encoded());
        let Outcome::Ok(data) = app.result(route, open + 1) else { panic!("udp.open on route {route}") };
        let at = commands::UdpOpen::read_result(&data).unwrap();
        assert_eq!(at.key.len(), 16, "udp.open on route {route}");
        app.call::<commands::UdpClose>(route, open + 2, UdpCloseParams { port: at.port, ..Default::default() }.encoded());
        assert_eq!(app.result(route, open + 2), Outcome::Ok(Vec::new()), "udp.close on route {route}");
        // Far past what the pace keeps in flight (on the channel the rest waits for the host's heartbeats), each answered.
        let large = vec![0; 1 << 19];
        for call in open + 5..open + 8 {
            app.send(Envelope::Call(EnvelopeCall { route, call, part: u16::MAX, command: 0, params: large.clone() }));
        }
        for call in open + 5..open + 8 {
            assert_eq!(app.result(route, call), Outcome::Unsupported, "call {call} on route {route}");
        }
        app.call::<commands::SshClose>(0, open + 3, SshRoute { route, host: None, ..Default::default() }.encoded());
        assert_eq!(app.result(0, open + 3), Outcome::Ok(Vec::new()), "ssh.close {route}");
        app.call::<commands::UdpOpen>(route, open + 4, UdpOpenParams { client: None, ..Default::default() }.encoded());
        assert_eq!(app.result(route, open + 4), Outcome::Error(format!("route {route} is not open")));
    }
    // No ssh notification but each route's round trip (the hosts' other parts may say what they say): the hosts'
    // heartbeats are this side's, and a route the app closed ends without ssh.ended.
    let ssh: Vec<&Envelope> = app.notified.iter().filter(|e| matches!(e, Envelope::Notify(n) if n.part == commands::SshOpen::PART
        && !matches!(messages::api::Notify::read(n.part, n.notify, &n.data), Some(messages::api::Notify::Ssh(messages::api::notify::Ssh::Rtt(_)))))).collect();
    assert_eq!(ssh, Vec::<&Envelope>::new());
    drop(app);
    server.join().unwrap().unwrap();
    // No host outlives its viewer: a channel's `local` ends with its input, a UDP server with the viewer's bye, the one
    // UDP did not come up for with udp.close, and the ones udp.open made on the routes with theirs.
    #[cfg(target_os = "linux")]
    eventually(Vec::new(), || hosts(&home));
    drop(fixture);
}

#[test]
#[cfg(target_os = "linux")]
fn a_udp_owner_retries_a_lost_close_before_exiting() {
    if fixture::isolated() { return; }
    use helper::{surface::Link,udp::{self,conn,key::Key,way::Way}};
    use std::sync::atomic::{AtomicBool,Ordering};
    let home = root("lost-close");
    let (mut app,mut local) = Process::local(&home,&[("DISPATCH_PROTOCOL_UDP_BIND","127.0.0.1")]);
    app.call::<commands::UdpOpen>(0,1,UdpOpenParams { client: None, ..Default::default() }.encoded());
    let Outcome::Ok(bytes) = app.result(0,1) else { panic!("udp.open") };
    let at = commands::UdpOpen::read_result(&bytes).unwrap();
    let key = Key(at.key.as_slice().try_into().unwrap());
    let destination = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST,at.port));
    let proxy = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = proxy.local_addr().unwrap();
    proxy.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
    let (stop,dropped) = (AtomicBool::new(false),AtomicBool::new(false));
    std::thread::scope(|scope| {
        let (stop,dropped) = (&stop,&dropped);
        let forwarding = scope.spawn(move || {
            let mut inspect = Way::udp(key,ssp::transport::Role::Server,conn::CONFIG,None).unwrap();
            let (mut client,mut buffer) = (None,vec![0;65536]);
            for _ in 0.. {
                if stop.load(Ordering::Acquire) { break; }
                let (size,from) = match proxy.recv_from(&mut buffer) {
                    Ok(received) => received,
                    Err(error) if matches!(error.kind(),std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
                    Err(error) => panic!("UDP proxy: {error}"),
                };
                let bytes = &buffer[..size];
                let target = if from == destination { client } else {
                    client = Some(from);
                    let bye = inspect.open(0,bytes).is_ok_and(|arrived|arrived.opened.frames.iter().any(|frame|matches!(frame,udp::frame::Frame::Bye(_))));
                    if bye && !dropped.swap(true,Ordering::AcqRel) { continue; }
                    Some(destination)
                };
                if let Some(target) = target { let _ = proxy.send_to(bytes,target); }
            }
        });
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let way = Way::udp(key,ssp::transport::Role::Client,conn::VIEWER,Some(at.epoch.unwrap_or(1))).unwrap();
            let mut owner = udp::Stream::viewer(socket,address,way).unwrap();
            let start = Instant::now();
            owner.send(0,vec![Envelope::Call(EnvelopeCall { route:0,call:1,part:commands::SshHost::PART,command:commands::SshHost::ID,params:SshHostParams {}.encoded() })]).unwrap();
            for _ in 0.. {
                assert!(start.elapsed() < ssh::QUIET,"the owner did not authenticate");
                let ready = io::wait(&surface::Link::descriptors(&owner).into_iter().map(|(fd,_,w)|(fd.host().unwrap(),w)).collect::<Vec<_>>(),Some(100));
                let got = owner.receive(io::ms(start),&ready).unwrap().expect("server stays until close");
                if let Some(Envelope::Result(result)) = got.into_iter().find(|e|matches!(e,Envelope::Result(r) if r.call==1)) {
                    assert!(matches!(result.outcome,Outcome::Ok(_)));
                    break;
                }
            }
            owner.end(io::ms(start));
            eventually(1,||hosts(&home).len());
            assert!(dropped.load(Ordering::Acquire),"the proxy must observe and drop the first actual close");
        }));
        stop.store(true,Ordering::Release);
        forwarding.join().unwrap();
        if let Err(panic) = outcome { std::panic::resume_unwind(panic); }
    });
    drop(app);
    eventually(true,||local.0.try_wait().unwrap().is_some());
    std::fs::remove_dir_all(home).unwrap();
}

/// A helper that ends before it greets (its start line came, then its channel closed) is started once more, as the app's
/// bootstrap did (upstream df50934: "126, 127 and setup reasons are final, other exits are retried once as before"): the
/// second greets and the host opens; one that ended 126 (its folder cannot run programs) is not: the host opens as plain
/// SSH saying so (upstream's fallback).
#[test]
#[cfg(target_os = "linux")]
fn a_helper_ending_before_it_greets_is_started_once_more() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let cannot = "the helper's folder cannot run programs (noexec mount or policy), so the helper cannot start there";
    for (first, again) in [(0, true), (126, false)] {
    let home = root("again");
    let (starts, ssh) = (fixture.root.join(format!("starts-{first}")), fixture.root.join(format!("ssh-{first}")));
    let once = contract::quote(starts.to_str().unwrap());
    std::fs::write(&ssh, format!("#!/bin/sh\nfor last; do :; done\ncase \"$last\" in *DISPATCH_START*) printf x >> {once}; if test \"$(cat {once})\" = x; then printf 'DISPATCH_START\\n'; exit {first}; fi;; esac\nexec /usr/bin/ssh \"$@\"\n")).unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let command = fixture.command().into_iter().map(|a| if a == "/usr/bin/ssh" { ssh.to_str().unwrap().to_string() } else { a }).collect();
    let params = SshOpenParams { destination: "127.0.0.1".into(), transport: SshTransport::Openssh(SshTransportOpenssh { command }), server: Some(env!("CARGO_BIN_EXE_dispatch-helper").into()),
        payload: Vec::new(), pipe: Some(true), permission: permission::grant(), scope: None , client: None, plain: false, launcher: None };
    let (mut app, mut local) = Process::local(&home, &[]);
    app.call::<commands::SshOpen>(0, 1, params.encoded());
    let opened = match app.result(0, 1) { Outcome::Ok(bytes) => Ok(commands::SshOpen::read_result(&bytes).map(|o| (o.transport, o.host.is_some(), o.reason))), other => Err(other) };
    let expected = Ok(Some((messages::api::HostTransport::SSH, again, (!again).then(|| cannot.to_string()))));
    assert_eq!((opened, std::fs::read_to_string(&starts).unwrap()), (expected, if again { "xx" } else { "x" }.to_string()), "exit {first}");
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
    // The same for a login typed in a terminal (`dispatch-helper ssh`, on ssh's channel: a UDP server would be one start
    // more): its command runs over the second, no fallback; three starts: the one that ended, the second finding no
    // helper in the host's empty cache, the one after its upload. After 126: the ordinary session, saying why.
    std::fs::write(&starts, "").unwrap();
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let mut login = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    login.args(["ssh", "--pipe"]).args(&args[at..]).args(["-tt", "127.0.0.1", "printf 'AGAIN_%s' OK; exit 5"]).env("HOME", &home).env("DISPATCH_SSH_EXECUTABLE", &ssh);
    let (mut child, mut terminal) = Process::terminal(&mut login);
    let _consent = Consent::new(&home, child.0.id());
    let text = String::from_utf8_lossy(&drained(&mut child, &mut terminal)).into_owned();
    let said = text.lines().filter(|l| l.trim_end_matches('\r') == format!("Dispatch SSH integration unavailable ({cannot}); opening the remote shell.")).count();
    assert_eq!((child.0.wait().unwrap().code(), text.contains("AGAIN_OK"), said, std::fs::read_to_string(&starts).unwrap()),
        (Some(5), true, usize::from(!again), if again { "xxx" } else { "x" }.to_string()), "exit {first}: {text}");
    std::fs::remove_dir_all(home).unwrap();
    }
}

#[test]
#[cfg(target_os = "linux")]
fn owner_shutdown_closes_udp_and_a_lost_owner_can_reconnect() {
    if fixture::isolated() { return; }
    unsafe extern "C" { fn kill(pid: i32,signal: i32) -> i32; }
    let fixture = fixture::Server::new();
    let remote = fixture.root.join("home");
    for signal in [None,Some(15),Some(9)] {
        let home = root("owner-end");
        let params = SshOpenParams { destination:"127.0.0.1".into(),transport:SshTransport::Openssh(SshTransportOpenssh { command:fixture.command() }),server:Some(env!("CARGO_BIN_EXE_dispatch-helper").into()),payload:Vec::new(),pipe:None,permission:permission::grant(),scope:None , client: None, plain: false, launcher: None };
        let (mut app,mut local) = Process::local(&home,&[("DISPATCH_TRANSPORT","udp")]);
        app.call::<commands::SshOpen>(0,1,params.encoded());
        let Outcome::Ok(bytes) = app.result(0,1) else { panic!("ssh.open") };
        assert_eq!(commands::SshOpen::read_result(&bytes).unwrap().transport,messages::api::HostTransport::UDP);
        eventually(1,||hosts(&remote).len());
        let retained = hosts(&remote);
        if let Some(signal) = signal {
            // SAFETY: this unreaped child belongs to the test's private PID namespace.
            assert_eq!(unsafe { kill(local.0.id() as i32,signal) },0);
        }
        drop(app);
        eventually(true,||local.0.try_wait().unwrap().is_some());
        let status = local.0.wait().unwrap();
        if signal == Some(9) {
            assert_eq!(hosts(&remote),retained,"lost owner leaves its server for reconnect");
            let (mut app,mut local) = Process::local(&home,&[("DISPATCH_TRANSPORT","udp")]);
            app.call::<commands::SshOpen>(0,1,params.encoded());
            let Outcome::Ok(bytes) = app.result(0,1) else { panic!("reconnect") };
            assert_eq!(commands::SshOpen::read_result(&bytes).unwrap().transport,messages::api::HostTransport::UDP);
            eventually(retained,||hosts(&remote));
            drop(app);
            eventually(true,||local.0.try_wait().unwrap().is_some());
        } else {
            assert!(status.success(),"graceful owner exit: {status}");
        }
        eventually(Vec::new(),||hosts(&remote));
        std::fs::remove_dir_all(home).unwrap();
    }
}

/// A capture's records, clocks cleared.
#[cfg(feature = "capture")]
fn records(path: &Path) -> Vec<captures::Entry> {
    let mut reader = captures::Reader::new(File::open(path).unwrap(), 64 << 20).unwrap();
    let mut got = Vec::new();
    for _ in 0.. {
        let Some(entry) = reader.next().unwrap() else { break };
        got.push(captures::Entry { clock: 0, ..entry });
    }
    got
}

/// A recording helper (DISPATCH_CAPTURE) has its hosts' records too, each from the host helper's first instruction
/// (bootstrap.rs `captured`): the host's link record opens before the first call it read (the relay's ssh.host, the
/// permission grant, then udp.open; the channel's heartbeats in between are the link's own), and its UDP server read
/// exactly what the viewer sent and sent what the viewer read, one viewer address.
#[test]
#[cfg(all(target_os = "linux", feature = "capture"))]
fn a_recording_helper_records_its_hosts_from_their_first_instruction() {
    if fixture::isolated() { return; }
    use captures::Event;
    let fixture = fixture::Server::new();
    let (home, case) = (fixture.root.join("recorded"), fixture.root.join("recorded/case"));
    std::fs::create_dir_all(&case).unwrap();
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_CAPTURE", case.join("helper-%p.rpl.zst").to_str().unwrap())]);
    let params = SshOpenParams { destination: "127.0.0.1".into(), transport: SshTransport::Openssh(SshTransportOpenssh { command: fixture.command() }), server: Some(env!("CARGO_BIN_EXE_dispatch-helper").into()), payload: Vec::new(), pipe: None, permission: permission::grant(), scope: None , client: None, plain: false, launcher: None };
    app.call::<commands::SshOpen>(0, 1, params.encoded());
    let opened = app.result(0, 1);
    let Outcome::Ok(bytes) = &opened else { panic!("ssh.open: {opened:?}: {}", std::fs::read_to_string(home.join("local.log")).unwrap()) };
    assert_eq!(commands::SshOpen::read_result(bytes).unwrap().transport, messages::api::HostTransport::UDP);
    app.call::<commands::SshClose>(0, 2, SshRoute { route: 1, ..Default::default() }.encoded());
    assert_eq!(app.result(0, 2), Outcome::Ok(Vec::new()));
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
    eventually(Vec::new(), || hosts(&fixture.root.join("home")));
    let digest: String = messages::sha256::hash(case.to_str().unwrap().as_bytes())[..6].iter().map(|b| format!("{b:02x}")).collect();
    let remote = fixture.root.join("home/.cache/dispatch-capture").join(digest);
    let named = |folder: &Path, prefix: &str| {
        let mut found: Vec<PathBuf> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path())
            .filter(|p| p.file_name().unwrap().to_str().unwrap().starts_with(prefix) && p.extension().is_some_and(|e| e == "zst")).collect();
        found.sort();
        found
    };
    let [link] = &named(&remote, "link-")[..] else { panic!("one host link record in {remote:?}") };
    let beat = |e: &Envelope| matches!(e, Envelope::Notify(n) if (n.part, n.notify) == messages::api::Notify::Ssh(messages::api::notify::Ssh::Received(Default::default())).id());
    let first: Vec<Option<(u16, u16)>> = records(link).into_iter().filter_map(|e| match e.event {
        Event::Read(bytes, _) => match &surface::envelopes(&mut bytes.clone()).unwrap()[..] { [e] if beat(e) => None, [Envelope::Call(c)] => Some(Some((c.part, c.command))), other => panic!("{other:?}") },
        Event::Open(_) => Some(None),
        _ => None,
    }).take(4).collect();
    assert_eq!(first, vec![None, Some((commands::SshHost::PART, commands::SshHost::ID)), Some((commands::PermissionSet::PART, commands::PermissionSet::ID)), Some((commands::UdpOpen::PART, commands::UdpOpen::ID))]);
    let datagrams = |path: &Path| -> (Vec<Vec<u8>>, Vec<Vec<u8>>, std::collections::BTreeSet<String>) {
        let (mut read, mut written, mut peers) = (Vec::new(), Vec::new(), std::collections::BTreeSet::new());
        for entry in records(path).into_iter().filter(|e| e.stream == "datagrams") {
            match entry.event {
                Event::Read(bytes, Some(peer)) => (read.push(bytes), peers.insert(peer.address)).1,
                Event::Write(bytes, Some(peer)) => (written.push(bytes), peers.insert(peer.address)).1,
                _ => false,
            };
        }
        (read, written, peers)
    };
    let ([server], [viewer]) = (&named(&remote, "udp-")[..], &named(&case, "udp-")[..]) else { panic!("one UDP record each side") };
    let ((got, sent, viewers), (heard, said, servers)) = (datagrams(server), datagrams(viewer));
    assert_eq!((got, &sent[..heard.len()], viewers.len(), servers.len()), (said, &heard[..], 1, 1));
}

/// A login that fails leaves its record (spec: "replays start based on env flag, we need to start them before we did any
/// IO at all!"): the frontend's streams open before anything it does, and its link stream has what a local finding it
/// heard: connecting to the typed destination, then to the scope ssh's configuration resolves, then why it ended (a
/// server that never speaks: ssh gives up on its banner after its connect timeout).
#[test]
#[cfg(all(target_os = "linux", feature = "capture"))]
fn a_failed_login_leaves_its_record() {
    if fixture::isolated() { return; }
    use captures::{Entry, Event, Kind, Open};
    use messages::api::{EnvelopeNotify, Notify, SshConnecting, SshDestination, SshEnded, notify};
    let home = root("failed");
    let case = home.join("case");
    std::fs::create_dir(&case).unwrap();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let options = ["-F", "/dev/null", "-oBatchMode=yes", "-oConnectTimeout=1", "-p", &silent.local_addr().unwrap().port().to_string()].map(String::from);
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    command.arg("ssh").args(&options).arg("127.0.0.1").env("HOME", &home).env("DISPATCH_CAPTURE", case.join("helper-%p.rpl.zst"));
    let (mut child, terminal) = Process::terminal(&mut command);
    drop(command);
    eventually(true, || child.0.try_wait().unwrap().is_some());
    let (pid, status) = (child.0.id(), child.0.wait().unwrap());
    let said = |notice: Notify| {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Notify(EnvelopeNotify { route: 0, part: notice.id().0, notify: notice.id().1, data: notice.encoded() }).write(out));
        Event::Write(bytes, None)
    };
    let connecting = |scope| said(Notify::Ssh(notify::Ssh::Connecting(SshConnecting { route: 0, scope, pid })));
    let ended = said(Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 0, why: "ssh exited with status 255".into(), ..Default::default() })));
    let entry = |stream: &str, event| Entry { stream: stream.into(), clock: 0, event, error: None };
    let open = |stream: &str, kind| entry(stream, Event::Open(Open { kind, name: stream.as_bytes().to_vec(), pid: Some(pid) }));
    assert_eq!((status.code(), records(&case.join(format!("frontend-{pid}.rpl.zst")))), (Some(255), vec![
        open("host", Kind::FRAMES), open("terminal", Kind::BYTES), open("link", Kind::FRAMES),
        entry("link", connecting(SshDestination { destination: "127.0.0.1".into(), ..Default::default() })), entry("link", connecting(scope(&options))), entry("link", ended),
        entry("host", Event::Close), entry("terminal", Event::Close), entry("link", Event::Close),
    ]));
    drop((terminal, silent));
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn strict_udp_opens_a_real_link_and_never_returns_the_channel() {
    if fixture::isolated() { return; }
    use messages::api::HostTransport;
    let fixture = fixture::Server::new();
    let home = fixture.root.join("strict");
    std::fs::create_dir(&home).unwrap();
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
    app.call::<commands::SshHost>(0, 100, SshHostParams {}.encoded());
    let Outcome::Ok(data) = app.result(0, 100) else { panic!("host") };
    let here = commands::SshHost::read_result(&data).unwrap();
    let blocked = fixture.root.join("blocked");
    std::fs::write(&blocked, format!("#!/bin/sh\nDISPATCH_PROTOCOL_UDP_BIND=127.0.0.2 exec '{}' \"$@\"\n", env!("CARGO_BIN_EXE_dispatch-helper"))).unwrap();
    std::fs::set_permissions(&blocked, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // Strict is fatal for a fallback nobody planned (UDP blocked, the pipe asked for), never for what is ssh by design: a
    // multi-hop host (spec: "we should gracefully degrade to ssh in this case").
    let jump = fixture.command().iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    let proxied = [fixture.command(), vec![format!("-oProxyCommand={jump} -W %h:%p 127.0.0.1")]].concat();
    let helper = env!("CARGO_BIN_EXE_dispatch-helper").to_string();
    let opened = |route, transport, reason: Option<&str>| ok::<commands::SshOpen>(&SshRoute { route, host: Some(logged_in(here.clone(), &fixture.root.join("home"))), transport, reason: reason.map(String::from) });
    let cases = [
        (fixture.command(), helper.clone(), None, opened(1, HostTransport::UDP, None), 0),
        (fixture.command(), blocked.display().to_string(), None, Outcome::Error("UDP required: udp blocked".into()), 0),
        (proxied, helper.clone(), None, opened(3, HostTransport::SSH, Some("multi-hop")), 2),
        (fixture.command(), helper, Some(true), Outcome::Error("UDP required: pipe was requested".into()), 0),
    ];
    for (index, (command, helper, pipe, expected, kept)) in cases.into_iter().enumerate() {
        let route = index as u64 + 1;
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport: SshTransport::Openssh(SshTransportOpenssh { command }), server: Some(helper), payload: Vec::new(), pipe, permission: permission::grant(), scope: None , client: None, plain: false, launcher: None };
        app.call::<commands::SshOpen>(0, route, params.encoded());
        let open = matches!(expected, Outcome::Ok(_));
        assert_eq!(app.result(0, route), expected, "case {index}");
        eventually(kept, || fixture.connections());
        app.call::<commands::SshHost>(route, 10 + route, SshHostParams {}.encoded());
        assert_eq!(app.result(route, 10 + route), if open { ok::<commands::SshHost>(&logged_in(here.clone(), &fixture.root.join("home"))) } else { Outcome::Error(format!("route {route} is not open")) });
        if open {
            app.call::<commands::SshClose>(0, 20 + route, SshRoute { route, ..Default::default() }.encoded());
            assert_eq!(app.result(0, 20 + route), Outcome::Ok(Vec::new()));
            eventually(0, || fixture.connections());
        }
    }
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
    assert!(local.0.wait().unwrap().success());
    // The plain CLI has the same strict policy and reports the complete failure before it starts a remote pane.
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    for (mode, why) in [("--udp", "udp blocked"), ("--pipe", "pipe was requested")] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        command.args(["ssh", mode]).arg(format!("--server={}", blocked.display())).args(&args[at..]).arg("127.0.0.1")
            .env("HOME", &home).env("DISPATCH_TRANSPORT", "udp");
        let (mut child, mut terminal) = Process::terminal(&mut command);
        let _consent = Consent::new(&home, child.0.id());
        drop(command); // Release the test's slave descriptors so the master's EOF follows the child's exit.
        let mut output = Vec::new();
        let start = Instant::now();
        for _ in 0.. {
            assert!(start.elapsed() < Duration::from_secs(15), "strict CLI did not end");
            if !io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 { continue; }
            let mut bytes = [0; 65536];
            match terminal.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => output.extend_from_slice(&bytes[..n]),
                Err(e) if e.raw_os_error() == Some(5) => break,
                Err(e) => panic!("terminal: {e}"),
            }
        }
        assert_eq!((child.0.wait().unwrap().code(), output), (Some(1), format!("dispatch-helper: UDP required: {why}\r\n").into_bytes()));
        eventually(0, || fixture.connections());
    }
}

/// Under DISPATCH_TRANSPORT=udp a host where no helper starts is no plain-ssh fallback but the error, as UDP not
/// coming up is: for ssh.open (its payload has no helper for the host, or the helper it starts stops before it answers)
/// and for a typed login (its helper stops before it answers). Consent's own choice of an ordinary session stays ordinary (it asks for no UDP).
#[test]
#[cfg(target_os = "linux")]
fn strict_udp_refuses_a_host_where_no_helper_starts() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let home = fixture.root.join("strict-plain");
    std::fs::create_dir(&home).unwrap();
    let platform = match std::env::consts::ARCH { "x86_64" => "linux-x86_64", _ => "linux-aarch64" };
    let (mut app, mut local) = Process::local(&home, &[("DISPATCH_TRANSPORT", "udp")]);
    let absent = fixture.root.join("absent-helper").as_os_str().as_bytes().to_vec();
    let params = SshOpenParams { destination: "127.0.0.1".into(), transport: SshTransport::Openssh(SshTransportOpenssh { command: fixture.command() }),
        payload: vec![SshPayload { platform: "linux-absent".into(), path: absent }], permission: permission::grant(), ..Default::default() };
    app.call::<commands::SshOpen>(0, 1, params.encoded());
    assert_eq!(app.result(0, 1), Outcome::Error(format!("UDP required: no helper for {platform} in the payload")));
    eventually(0, || fixture.connections());
    // A helper that starts and stops before it greets (its plain retry, not the bootstrap, is what would open ssh).
    let failing = SshOpenParams { destination: "127.0.0.1".into(), transport: SshTransport::Openssh(SshTransportOpenssh { command: fixture.command() }),
        server: Some("/bin/false".into()), permission: permission::grant(), ..Default::default() };
    app.call::<commands::SshOpen>(0, 2, failing.encoded());
    assert_eq!(app.result(0, 2), Outcome::Error("UDP required: the helper stopped before it answered (exit status 1)".into()));
    eventually(0, || fixture.connections());
    drop(app);
    eventually(true, || local.0.try_wait().unwrap().is_some());
    assert!(local.0.wait().unwrap().success());
    let args = fixture.command();
    let at = args.iter().position(|a| a == "/usr/bin/ssh").unwrap() + 1;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    command.args(["ssh", "--server=/bin/false"]).args(&args[at..]).arg("127.0.0.1").env("HOME", &home).env("DISPATCH_TRANSPORT", "udp");
    let (mut child, mut terminal) = Process::terminal(&mut command);
    let _consent = Consent::new(&home, child.0.id());
    drop(command);
    let mut output = Vec::new();
    let start = Instant::now();
    for _ in 0.. {
        assert!(start.elapsed() < Duration::from_secs(15), "strict CLI did not end: {}", String::from_utf8_lossy(&output));
        if !io::wait(&[(terminal.as_raw_fd(), false)], Some(100))[0].0 { continue; }
        let mut bytes = [0; 65536];
        match terminal.read(&mut bytes) {
            Ok(0) => break,
            Ok(n) => output.extend_from_slice(&bytes[..n]),
            Err(e) if e.raw_os_error() == Some(5) => break,
            Err(e) => panic!("terminal: {e}"),
        }
    }
    assert_eq!((child.0.wait().unwrap().code(), String::from_utf8_lossy(&output).into_owned()), (Some(1), "dispatch-helper: UDP required: the helper stopped before it answered (exit status 1)\r\n".to_string()));
    eventually(0, || fixture.connections());
    std::fs::remove_dir_all(home).unwrap();
}

/// A cancel ends an opening at once: the ssh it started (to a server that accepts and never speaks) is gone, over
/// either transport.
#[test]
fn cancelling_an_opening_ends_its_ssh() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let mut openssh = fixture.command();
    let at = openssh.iter().position(|a| a == "-p").unwrap() + 1;
    openssh[at] = port.to_string();
    let key = |name: &str| fixture.root.join(name).as_os_str().as_bytes().to_vec();
    let russh = SshTransport::Swift(SshTransportSwift { port: Some(port), user: fixture.user.clone(), identity: key("user"), known: key("known"), credentials: None });
    let (mut app, server) = App::start();
    for (open, transport) in [(1, SshTransport::Openssh(SshTransportOpenssh { command: openssh })), (3, russh)] {
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport, server: None, payload: Vec::new(), pipe: None, permission: permission::grant(), scope: None , client: None, plain: false, launcher: None };
        app.call::<commands::SshOpen>(0, open, params.encoded());
        assert!(helper::io::wait(&[(silent.as_raw_fd(), false)], Some(30_000))[0].0, "the opening connected");
        let (mut connection, _) = silent.accept().unwrap();
        app.send(Envelope::Cancel(EnvelopeCancel { route: 0, call: open }));
        assert_eq!(app.result(0, open), Outcome::Error("cancelled".into()));
        // What ssh sent (its version line), then its end.
        connection.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let end = connection.read_to_end(&mut Vec::new()).map(drop).map_err(|e| e.kind());
        assert!(matches!(end, Ok(()) | Err(std::io::ErrorKind::ConnectionReset)), "the opening's ssh: {end:?}");
    }
    drop(app);
    server.join().unwrap().unwrap();
    drop(fixture);
}

/// The old bootstrap's authenticated-master contract: reuse the verified payload, and never redial after loss.
#[test]
fn bootstrap_reuses_the_authenticated_master_and_never_redials_after_loss() {
    if fixture::isolated() { return; }
    use std::{os::unix::process::CommandExt, process::{Command, Stdio}};
    let fixture = fixture::Server::new();
    let socket = fixture.root.join("m");
    // OpenSSH adds a random suffix while binding; keep the control path relative even in a deeply nested build.
    let program = fixture.root.join("ssh");
    let prefix = fixture.command().iter().map(|s| contract::quote(s)).collect::<Vec<_>>().join(" ");
    std::fs::write(&program, format!("#!/bin/sh\ncd {} || exit 1\nexec {prefix} \"$@\"\n", contract::quote(fixture.root.to_str().unwrap()))).unwrap();
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let prefix = vec![program.to_str().unwrap().to_string()];
    let mut command = Command::new(&prefix[0]);
    command.args(&prefix[1..]).args(["-M", "-N", "-S", "m", "-oControlPersist=no", "127.0.0.1"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(File::create(fixture.root.join("master.log")).unwrap()).process_group(0);
    let mut master = Process(command.spawn().unwrap());
    eventually(true, || {
        if let Some(status) = master.0.try_wait().unwrap() {
            panic!("master ended {status}: {}", std::fs::read_to_string(fixture.root.join("master.log")).unwrap());
        }
        socket.exists()
    });
    let prefix = [prefix, vec!["-S".into(), "m".into(), "-o".into(), "ControlMaster=no".into(), "-o".into(), "ProxyCommand=/usr/bin/false".into(), "-o".into(), "BatchMode=yes".into()]].concat();
    let transport = OpenSsh::new(prefix, "127.0.0.1".into(), Duration::ZERO).unwrap();
    let payload = b"#!/bin/sh\nprintf 'launched\\n' >> \"$HOME/starts\"\nprintf 'bootstrapped:%s\\n' \"$*\"\n";
    let path = fixture.root.join("payload");
    std::fs::write(&path, payload).unwrap();
    let digest: String = messages::sha256::hash(payload).iter().map(|b| format!("{b:02x}")).collect();
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => "darwin-universal", (_, "aarch64") => "linux-aarch64", _ => "linux-x86_64",
    };
    let params = SshOpenParams { payload: vec![SshPayload { platform: platform.into(), path: path.as_os_str().as_bytes().to_vec() }], ..Default::default() };
    let run = || -> std::io::Result<(Vec<u8>, ssh::State)> {
        let stop = ssh::Stop::default();
        let (channel, _, _) = helper::bootstrap::start(&transport, &params, "local", &[], &stop, &provider(), None)??;
        let (mut input, mut lease) = channel.finish()?;
        let mut output = Vec::new();
        for _ in 0.. {
            let mut bytes = [0; 4096];
            match input.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => output.extend_from_slice(&bytes[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => drop(stop.wait(&[(input.as_raw_fd(), false)], None)?),
                Err(error) => return Err(error),
            }
        }
        let state = loop {
            let state = lease.state()?;
            if state.exit.is_some() { break state; }
            stop.wait(&[(lease.fd(), false)], None)?;
        };
        assert_eq!(ssh::wait(lease.close())?, ssh::Exit::Status(0));
        Ok((output, state))
    };
    for _ in 0..2 {
        assert_eq!(run().unwrap(), (b"bootstrapped:local\n".to_vec(), ssh::State { exit: Some(ssh::Exit::Status(0)), stderr: Vec::new() }));
        assert_eq!(std::fs::read(fixture.root.join(format!("home/.dispatch/bin/versions/{digest}/dispatch-helper"))).unwrap(), payload);
        assert_eq!(fixture.connections(), 1);
    }
    assert_eq!(std::fs::read(fixture.root.join("home/starts")).unwrap(), b"launched\nlaunched\n");
    let close = Command::new(&program).args(["-S", "m", "-O", "exit", "127.0.0.1"]).output().unwrap();
    assert!(close.status.success(), "{}", String::from_utf8_lossy(&close.stderr));
    master.0.wait().unwrap();
    eventually(0, || fixture.connections());
    // The master gone, the probe's connection is lost: the SSH's own error (bootstrap.rs `start`), not a plain fallback.
    assert_eq!(run().unwrap_err().kind(), std::io::ErrorKind::ConnectionAborted);
    assert_eq!((fixture.connections(), std::fs::read(fixture.root.join("home/starts")).unwrap()), (0, b"launched\nlaunched\n".to_vec()));
}

/// Whether an OpenSSH master answers `-O check` at `socket` (as the app's SSHMaster.controlArguments asks it).
fn master_answers(socket: &str) -> bool {
    std::process::Command::new("/usr/bin/ssh").args(["-F", "/dev/null", "-S", socket, "-o", "BatchMode=yes", "-O", "check", "127.0.0.1"])
        .stdin(std::process::Stdio::null()).output().is_ok_and(|output| output.status.success())
}


/// Upstream SSHDriverTests' fallback contract on real SSH: a failed helper step says why,
/// while the same opening still lends an ordinary shell. No old-wire peer is involved.
#[cfg(target_os = "linux")]
fn bootstrap_refusal_keeps_the_ordinary_route(stage: &str, pattern: &str, why: &str) {
    use messages::api::{MuxCreateParams, MuxCreated, MuxKey, MuxKeyBackend, MuxOpenParams};
    let fixture = fixture::Server::new();
    let wrapper = fixture.root.join(format!("ssh-{stage}"));
    std::fs::write(&wrapper, format!("#!/bin/sh\nfor last; do :; done\ncase \"$last\" in {pattern} esac\nexec /usr/bin/ssh \"$@\"\n")).unwrap();
    std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let command = fixture.command().into_iter().map(|word| if word == "/usr/bin/ssh" { wrapper.to_str().unwrap().to_owned() } else { word }).collect();
    let platform = match std::env::consts::ARCH { "x86_64" => "linux-x86_64", _ => "linux-aarch64" };
    let params = SshOpenParams { destination: "127.0.0.1".into(), transport: SshTransport::Openssh(SshTransportOpenssh { command }),
        payload: vec![SshPayload { platform: platform.into(), path: Path::new(env!("CARGO_BIN_EXE_dispatch-helper")).as_os_str().as_bytes().to_vec() }],
        pipe: Some(true), permission: permission::grant(), ..Default::default() };
    let (mut app, server) = App::start();
    app.call::<commands::SshOpen>(0, 1, params.encoded());
    let outcome = app.result(0, 1);
    let Outcome::Ok(bytes) = &outcome else { panic!("{stage}: expected ordinary SSH with why, got {outcome:?}") };
    let opened = commands::SshOpen::read_result(bytes).unwrap();
    assert!(opened.host.is_none(), "{stage}: a failed helper is not ready");
    assert_eq!(opened.transport, messages::api::HostTransport::SSH);
    assert!(opened.reason.as_deref().is_some_and(|reason| reason.contains(why)), "{stage}: {:?}", opened.reason);
    app.call::<commands::MuxOpen>(opened.route, 2, MuxOpenParams { features: None, object: 1, key: MuxKey::Backend(MuxKeyBackend { id: 1 }) }.encoded());
    assert_eq!(app.result(opened.route, 2), Outcome::Ok(Vec::new()));
    app.call::<commands::MuxCreate>(opened.route, 3, MuxCreateParams { parent: 2, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
    assert_eq!(app.result(opened.route, 3), ok::<commands::MuxCreate>(&MuxCreated { node: 3, pane: 4 }));
    app.call::<commands::SshClose>(0, 4, SshRoute { route: opened.route, ..Default::default() }.encoded());
    assert_eq!(app.result(0, 4), Outcome::Ok(Vec::new()));
    eventually(0, || fixture.connections());
    drop(app);
    server.join().unwrap().unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn a_refused_platform_command_preserves_plain_ssh_and_says_why() {
    if fixture::isolated() { return; }
    bootstrap_refusal_keeps_the_ordinary_route("probe-refused", "*DISPATCH_PLATFORM*) printf 'exec request refused' >&2; exit 1;;", "the host refused commands");
}

#[test]
#[cfg(target_os = "linux")]
fn an_unidentified_platform_preserves_plain_ssh_and_says_why() {
    if fixture::isolated() { return; }
    bootstrap_refusal_keeps_the_ordinary_route("probe-unknown", "*DISPATCH_PLATFORM*) printf 'not a platform'; exit 0;;", "could not identify the host's platform");
}

#[test]
#[cfg(target_os = "linux")]
fn a_helper_without_a_greeting_preserves_plain_ssh_and_its_stderr() {
    if fixture::isolated() { return; }
    bootstrap_refusal_keeps_the_ordinary_route("helper-stderr", "*DISPATCH_START*) printf 'DISPATCH_START\\n'; printf 'dispatch-helper: cannot open the socket folder\\n' >&2; exit 1;;", "dispatch-helper: cannot open the socket folder");
}


/// The helper's providers with the OpenSSH engine table registered as the app's (Linux has no app engine).
fn provider() -> helper::ssh::Provider {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    // SAFETY: the table lives for the process.
    REGISTERED.call_once(|| assert!(unsafe { dispatch_protocol_ssh::client::dispatch_helper_ssh_engine(dispatch_protocol_ssh::openssh_engine::engine().0) }));
    dispatch_protocol_ssh::provider()
}

/// Upstream 00bcfa5 SSHDriverTests testAKeyHostsReconnectSendsTheKeyDirect, on ours: the plan is the in-process ssh's
/// (transport.rs, an app key's credential: KeyLogins asked through the engine table, `direct_login`, and told how the key
/// fared, `login_answered`), the memory the app's KeyLogins (Mobile/Transport/Integration/KeyLogins.swift, its own tests;
/// here the table's DIRECT gives its answer). A key host's first connection asks the key first, no direct request, and
/// tells KeyLogins it logged in; once KeyLogins says that key logged in there, the reconnect sends it direct first and
/// tells KeyLogins the direct login worked. (Upstream's third connection, a direct request refused while the asked key
/// logs in, needs a server that does that: OpenSSH does not, so it is not here.)
#[test]
#[cfg(target_os = "linux")]
fn a_key_hosts_reconnect_sends_the_key_direct() {
    if fixture::isolated() { return; }
    use messages::api::{HostTransport, PermissionDecision, SshCredential, SshCredentialMaterial, SshKeyMaterial, SshKeyMaterialOpenssh, SshTrustDecision};
    let fixture = fixture::Server::new();
    let file = std::fs::read(fixture.root.join("user")).unwrap();
    let credentials = vec![SshCredential::Material(SshCredentialMaterial { key: SshKeyMaterial::Openssh(SshKeyMaterialOpenssh { file, passphrase: None }) }),
                           SshCredential::KeyboardInteractive(Default::default())];
    let connect = || {
        let transport = SshTransport::Swift(SshTransportSwift { port: Some(fixture.port), user: fixture.user.clone(), identity: Vec::new(), known: Vec::new(), credentials: Some(credentials.clone()) });
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport, payload: vec![SshPayload { platform: "linux-absent".into(), path: Vec::new() }],
            pipe: Some(true), permission: Some(PermissionDecision { capabilities: Some(Vec::new()) }), ..Default::default() };
        let (mut app, server) = App::start();
        app.call::<commands::SshOpen>(0, 1, params.encoded());
        let trust = app.question::<commands::SshTrust>();
        app.send(Envelope::Result(EnvelopeResult { route: trust.route, call: trust.call, outcome: ok::<commands::SshTrust>(&SshTrustDecision::Trust(Default::default())) }));
        assert_eq!(app.result(0, 1), ok::<commands::SshOpen>(&SshRoute { route: 1, host: None, transport: HostTransport::SSH, reason: None }));
        app.call::<commands::SshClose>(0, 2, SshRoute { route: 1, ..Default::default() }.encoded());
        assert_eq!(app.result(0, 2), Outcome::Ok(Vec::new()));
        eventually(0, || fixture.connections());
        drop(app);
        server.join().unwrap().unwrap();
    };
    let asked = || openssh_engine::KEY_LOGINS.lock().unwrap().iter().filter(|(port, _)| *port == fixture.port).map(|(_, direct)| *direct).collect::<Vec<_>>();
    let told = || openssh_engine::ANSWERS.lock().unwrap().iter().filter(|answer| answer.1 == fixture.port).cloned().collect::<Vec<_>>();
    connect();
    let first = told();
    assert_eq!((asked(), first.iter().map(|answer| answer.4).collect::<Vec<_>>()), (vec![false], vec![engine::Login::LoggedIn as i32]), "asked first");
    // What KeyLogins keeps of it: that key logs in at that host, port and user.
    let (host, port, user, key, _) = first[0].clone();
    assert_eq!((host.as_str(), port, user.as_str(), key.starts_with("SHA256:")), ("127.0.0.1", fixture.port, fixture.user.as_str(), true), "{key}");
    openssh_engine::DIRECT.lock().unwrap().push((host, port, user, key));
    connect();
    assert_eq!((asked(), told().iter().map(|answer| answer.4).collect::<Vec<_>>()), (vec![false, true], vec![engine::Login::LoggedIn as i32, engine::Login::DirectLoggedIn as i32]), "the reconnect goes direct");
}

/// Upstream 00bcfa5 HelperBridgeTests DelayRelay: a TCP relay to `port` on loopback that holds what goes each way for
/// `one_way` before passing it on, in order (a slow link's latency; no loss, no bandwidth limit). Test instrument.
#[cfg(target_os = "linux")]
struct DelayRelay { port: u16, stop: Arc<std::sync::atomic::AtomicBool> }

#[cfg(target_os = "linux")]
impl DelayRelay {
    fn new(to: u16, one_way: Duration) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let Ok((client, _)) = listener.accept() else { std::thread::sleep(Duration::from_millis(1)); continue };
                client.set_nonblocking(false).unwrap();
                let server = std::net::TcpStream::connect(("127.0.0.1", to)).unwrap();
                for (from, into) in [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client)] {
                    from.set_nodelay(true).unwrap();
                    let (held, taken) = std::sync::mpsc::channel::<(Instant, Vec<u8>)>();
                    std::thread::spawn(move || {
                        let mut from = from;
                        let mut chunk = vec![0; 1 << 16];
                        // Its end goes on as an empty chunk, after what came before it.
                        loop {
                            let n = from.read(&mut chunk).unwrap_or(0);
                            if held.send((Instant::now() + one_way, chunk[..n].to_vec())).is_err() || n == 0 { break }
                        }
                    });
                    std::thread::spawn(move || {
                        let mut into = into;
                        for (due, bytes) in taken {
                            std::thread::sleep(due.saturating_duration_since(Instant::now()));
                            if bytes.is_empty() || into.write_all(&bytes).is_err() { let _ = into.shutdown(std::net::Shutdown::Write); break }
                        }
                    });
                }
            }
        });
        Self { port, stop }
    }
}

#[cfg(target_os = "linux")]
impl Drop for DelayRelay {
    fn drop(&mut self) { self.stop.store(true, std::sync::atomic::Ordering::Relaxed); }
}

/// Upstream 00bcfa5 HelperBridgeTests LatencyTests.testReconnectOverASlowLink, on ours: the host's setup as ssh.open
/// runs it (helper/bin bootstrap.rs `start`), the helper already in the host's cache, through a `DelayRelay` at several
/// round trip times, timed from the start to the helper's answer to its first line (upstream: to `hello` answered). Two
/// ways: as a reconnect of the iPhone goes (its in-process ssh: the cached helper started in one command) and as a full
/// setup goes (the platform probe, then the start). Each step is a connection of its own over OpenSSH, as each of the
/// in-process ssh's steps is (helper/ssh transport.rs `exec`). Printed as MEASURE lines with the round trips each took
/// beyond the same exchange at no delay. Asserted: upstream's relative bound only (the full setup takes more than four
/// round trips more). Upstream's absolute bound (fewer than 8 round trips from the cache) is printed, not asserted:
/// OpenSSH asks for the key before signing and has no direct request, so that count is the engine's, not ours.
#[test]
#[cfg(target_os = "linux")]
fn a_reconnect_over_a_slow_link() {
    if fixture::isolated() { return; }
    use messages::api::SshTransportSwift as Swift;
    const ROUND_TRIPS: [u64; 5] = [0, 50, 100, 200, 400];
    const SAMPLES: usize = 3;
    let fixture = fixture::Server::new();
    // The helper: answers its first line with it (the round trip upstream's `hello` costs).
    let helper = fixture.root.join("echo-helper");
    std::fs::write(&helper, b"#!/bin/sh\nIFS= read -r line; printf '%s\\n' \"$line\"\n").unwrap();
    let platform = format!("linux-{}", std::env::consts::ARCH);
    let payload = vec![SshPayload { platform, path: helper.as_os_str().as_bytes().to_vec() }];
    let swift = SshTransport::Swift(Swift { port: None, user: String::new(), identity: Vec::new(), known: Vec::new(), credentials: None });
    let ways = [("probe first, full setup", SshTransport::Openssh(SshTransportOpenssh { command: Vec::new() })), ("from the cache, one command", swift)];
    let host_key = std::fs::read_to_string(fixture.root.join("host.pub")).unwrap();
    // One setup over `port`: the seconds to the helper's answer.
    let setup = |port: u16, transport: &SshTransport| -> f64 {
        let known = fixture.root.join(format!("known-{port}"));
        std::fs::write(&known, format!("[127.0.0.1]:{port} {host_key}")).unwrap();
        let mut command = fixture.command();
        let at = command.iter().position(|word| *word == "-p").unwrap() + 1;
        command[at] = port.to_string();
        // ssh takes an option's first value: the relay's port's known host in place of the server's.
        let at = command.iter().position(|word| word.starts_with("-oUserKnownHostsFile=")).unwrap();
        command[at] = format!("-oUserKnownHostsFile={}", known.display());
        let ssh = OpenSsh::new(command, "127.0.0.1".into(), Duration::ZERO).unwrap();
        let params = SshOpenParams { destination: "127.0.0.1".into(), transport: transport.clone(), payload: payload.clone(), ..Default::default() };
        let (stop, provider) = (ssh::Stop::default(), ssh::Provider::default());
        let started = Instant::now();
        let (mut channel, _, _) = helper::bootstrap::start(&ssh, &params, "local", &[], &stop, &provider, None).unwrap().unwrap();
        channel.output.write_all(b"hello\n").unwrap();
        let mut answer = Vec::new();
        let mut byte = [0];
        while answer.last() != Some(&b'\n') {
            match channel.input.read(&mut byte) {
                Ok(0) => panic!("the helper ended before it answered: {answer:?}"),
                Ok(_) => answer.push(byte[0]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => panic!("{e}"),
            }
            assert!(started.elapsed() < Duration::from_secs(60), "no answer in 60 s");
        }
        assert_eq!(answer, b"hello\n");
        started.elapsed().as_secs_f64()
    };
    // The helper into the cache first.
    setup(fixture.port, &ways[0].1);
    let median = |mut values: Vec<f64>| { values.sort_by(f64::total_cmp); values[values.len() / 2] };
    let (mut floor, mut trips) = ([0.0; 2], [0.0; 2]);
    for round_trip in ROUND_TRIPS {
        let relay = DelayRelay::new(fixture.port, Duration::from_micros(round_trip * 500));
        // The samples of both ways at once: the link's delay, not the machine, is most of each.
        let taken: Vec<Vec<f64>> = std::thread::scope(|scope| {
            let runs: Vec<_> = ways.iter().map(|(_, transport)| (0..SAMPLES).map(|_| scope.spawn(|| setup(relay.port, transport))).collect::<Vec<_>>()).collect();
            runs.into_iter().map(|samples| samples.into_iter().map(|run| run.join().unwrap()).collect()).collect()
        });
        for (way, samples) in taken.into_iter().enumerate() {
            let answered = median(samples);
            let mut line = format!("MEASURE reconnect at {round_trip:3} ms round trip, {}: helper answered after {:.0} ms", ways[way].0, answered * 1000.0);
            if round_trip == 0 { floor[way] = answered } else {
                trips[way] = (answered - floor[way]) * 1000.0 / round_trip as f64;
                line += &format!(" ({:.1} round trips)", trips[way]);
            }
            println!("{line}");
        }
    }
    let (full, cached) = (trips[0], trips[1]);
    println!("MEASURE at 400 ms: from the cache {cached:.1} round trips (upstream asserts < 8 with its direct key; not asserted here), full setup {full:.1}");
    assert!(full > cached + 4.0, "the full setup takes more than four round trips more: {full:.1} vs {cached:.1}");
}

/// The facts a helper reached over the fixture's sshd login gives: its own login HOME (the sshd's SetEnv HOME,
/// fixture.rs:35), as each helper reports a login HOME that differs from passwd as its own (11606135, port of 0.1.9
/// features.rs:431-438).
#[cfg(target_os = "linux")]
fn logged_in(mut host: messages::api::SshHost, home: &std::path::Path) -> messages::api::SshHost {
    if let Some(account) = &mut host.account { account.login_home = Some(home.to_str().unwrap().into()); }
    host
}
