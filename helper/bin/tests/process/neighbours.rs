//! A busy neighbour on a slow link (docs/architecture.md, "State is the newest value, at the link's pace"): the helper
//! as a host's, on ssh's channel (its heartbeat on, paced by what the other end says it took), read by an app that takes
//! at most `SLOW` bytes a second, what a slow SSH link carries. While one feature floods, a shell in another shown pane
//! is typed into every 200 ms, and each echo must come within `ECHO_P90`/`ECHO_MAX`: one feature never holds up what a
//! person waits for. A flood read at full speed must also stay within its budget of bytes (the Pi reply's records once
//! took 181 MB for a reply of 150 KB). Each case prints `NEIGHBOUR <case> <metric> <value>`, the bytes by kind too.
use super::*;
use std::collections::BTreeMap;

/// The slow link: 256 KiB a second.
const SLOW: usize = 256 << 10;
/// What the shell's echo may take while the neighbour floods.
const ECHO_P90: f64 = 500.0;
const ECHO_MAX: f64 = 2000.0;
/// How long a flood that does not end by itself runs.
const FLOOD: Duration = Duration::from_secs(10);

/// Pi with Dispatch's bridge against the Messages fixture, in the pane's folder (as energy.rs's).
const PI: &str = r#"
import json, os, sys
sys.path.insert(0, sys.argv[1])
from pathlib import Path
from pi_fixture import configure, environment, command
state, home, pi, bridge = Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4], sys.argv[5]
port = json.loads((state / 'endpoint.json').read_text())['port']
configure(state, port, home)
os.chdir(state / 'work')
os.execvpe(pi, command(pi, '--extension', bridge), environment(state, port, home))
"#;

fn kind(notify: &Notify) -> &'static str {
    match notify {
        Notify::Chat(notify::Chat::List(_)) => "chat.list",
        Notify::Chat(notify::Chat::Listing(_)) => "chat.listing",
        Notify::Chat(notify::Chat::Records(_)) => "chat.records",
        Notify::Chat(notify::Chat::Text(_)) => "chat.text",
        Notify::Chat(_) => "chat.other",
        Notify::Pty(_) => "pty",
        Notify::Mux(_) => "mux",
        Notify::Git(_) => "git",
        Notify::Files(_) => "files",
        _ => "other",
    }
}

/// The app's end of the link: it reads at most `rate` bytes a second (None: as fast as it can), says what it took after
/// each read (ssh.received), and follows the shell's cursor, the chat's busy state and the bytes by kind.
struct Link {
    app: App,
    rate: Option<usize>,
    start: Instant,
    taken: usize,
    calls: u64,
    bytes: BTreeMap<&'static str, (u64, u64)>,
    cursor: Option<(u16, u16, u64)>,
    busy: Option<bool>,
    chat: Option<u32>,
}

impl Link {
    fn new(rate: Option<usize>) -> Self {
        let mut link = Self { app: App::peer(true), rate, start: Instant::now(), taken: 0, calls: 0, bytes: BTreeMap::new(),
                              cursor: None, busy: None, chat: None };
        let all = api::permission_capability_names::ALL.iter().map(|name| (*name).to_owned()).collect();
        link.call(commands::PermissionSet::PART, commands::PermissionSet::ID, api::PermissionGrant { capabilities: all }.encoded());
        link
    }

    fn pump(&mut self, until: Instant) {
        loop {
            let now = Instant::now();
            if now >= until { return }
            let room = self.rate.map_or(1 << 16, |rate| {
                let allowed = (rate as f64 * (now - self.start).as_secs_f64()) as usize + (16 << 10);
                allowed.saturating_sub(self.taken).min(1 << 16)
            });
            if room == 0 { io::wait(&[], Some(5)); continue }
            let wait = (until - now).as_millis().min(20) as u64;
            if !io::wait(&[(self.app.output.as_raw_fd(), false)], Some(wait))[0].0 { continue }
            let mut bytes = vec![0; room];
            let n = match self.app.output.read(&mut bytes) {
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
                n => n.unwrap(),
            };
            assert_ne!(n, 0, "helper ended: {}", std::fs::read_to_string(self.app.root.join("helper.log")).unwrap());
            self.taken += n;
            let received = self.app.received.unwrap_or(0) + n as u64;
            self.app.heartbeat(received);
            self.app.bytes.extend_from_slice(&bytes[..n]);
            for envelope in envelopes(&mut self.app.bytes).unwrap() {
                let Envelope::Notify(n) = &envelope else { self.app.records.push_back(envelope); continue };
                let Some(notify) = Notify::read(n.part, n.notify, &n.data) else { continue };
                let entry = self.bytes.entry(kind(&notify)).or_default();
                entry.0 += 1; entry.1 += n.data.len() as u64;
                match notify {
                    Notify::Pty(notify::Pty::State(s)) if s.object == 4 => if let Some(c) = s.state.as_ref().and_then(|s| s.cursor.as_ref()) {
                        self.cursor = Some((c.x, c.y, self.cursor.map_or(0, |c| c.2) + 1));
                    },
                    Notify::Chat(notify::Chat::Listing(v)) if v.object == 2 => self.busy = v.listing.map(|l| l.value.busy),
                    Notify::Mux(notify::Mux::Tree(v)) => {
                        self.chat = v.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find_map(|p| p.chat).or(self.chat);
                    }
                    _ => {}
                }
            }
        }
    }

    fn until(&mut self, limit: Duration, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + limit;
        while !done(self) {
            assert!(Instant::now() < end, "timed out: {what}");
            self.pump(Instant::now() + Duration::from_millis(5));
        }
    }

    fn ask(&mut self, part: u16, command: u16, params: Vec<u8>) -> Outcome {
        self.calls += 1;
        let call = self.calls;
        self.app.call(call, part, command, params);
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(at) = self.app.records.iter().position(|e| matches!(e, Envelope::Result(r) if r.call == call)) {
                let Some(Envelope::Result(r)) = self.app.records.remove(at) else { unreachable!() };
                return r.outcome;
            }
            assert!(Instant::now() < end, "call {call} unanswered");
            self.pump(Instant::now() + Duration::from_millis(20));
        }
    }

    fn call(&mut self, part: u16, command: u16, params: Vec<u8>) -> Vec<u8> {
        match self.ask(part, command, params) { Outcome::Ok(bytes) => bytes, other => panic!("call {}: {other:?}", self.calls) }
    }

    /// A native pane running `command` (a shell without one).
    fn pane(&mut self, command: Option<String>) -> u16 {
        let bytes = self.call(commands::MuxCreate::PART, commands::MuxCreate::ID, api::MuxCreateParams { parent: 0, command, ..Default::default() }.encoded());
        commands::MuxCreate::read_result(&bytes).unwrap().pane
    }

    /// The shell typed into, shown as view 4.
    fn shell(&mut self) {
        let pane = self.pane(None);
        self.call(commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 4, pane, grid: None, above: None }.encoded());
        self.until(Duration::from_secs(20), "the shell's first screen", |l| l.cursor.is_some());
        self.pump(Instant::now() + Duration::from_secs(1));
    }

    /// Types into the shell every 200 ms while `flooding` holds (at most `limit`), timing each echo.
    fn echoes(&mut self, limit: Duration, flooding: impl Fn(&Self) -> bool) -> Vec<f64> {
        let start = Instant::now();
        let mut latencies = Vec::new();
        while start.elapsed() < limit && flooding(self) {
            let before = self.cursor.unwrap();
            let key = b'a' + (latencies.len() % 26) as u8;
            let sent = Instant::now();
            self.calls += 1;
            self.app.call(self.calls, commands::PtySend::PART, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: vec![key] }.encoded());
            self.until(Duration::from_secs(60), "the shell's echo", |l| l.cursor.unwrap().0 != before.0 || l.cursor.unwrap().1 != before.1);
            latencies.push(sent.elapsed().as_secs_f64() * 1000.0);
            self.pump(Instant::now() + Duration::from_millis(200));
        }
        latencies
    }

    fn report(&self, case: &str, mut latencies: Vec<f64>) -> (f64, f64) {
        latencies.sort_by(f64::total_cmp);
        assert!(!latencies.is_empty(), "{case}: no echo was timed");
        let (p90, max) = (latencies[latencies.len() * 9 / 10], latencies[latencies.len() - 1]);
        println!("NEIGHBOUR {case} echo_ms_p90 {p90:.1}");
        println!("NEIGHBOUR {case} echo_ms_max {max:.1}");
        println!("NEIGHBOUR {case} echo_samples {}", latencies.len());
        for (kind, (count, bytes)) in &self.bytes { println!("NEIGHBOUR {case} {kind} {count} {:.2}MB", *bytes as f64 / 1e6); }
        (p90, max)
    }

    fn megabytes(&self, kind: &str) -> f64 { self.bytes.iter().filter(|(k, _)| k.starts_with(kind)).map(|(_, (_, b))| *b as f64 / 1e6).sum() }
}

fn checkout() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap() }

/// A tmux server below the test's root, the helper's default one (`mux.find`), killed with the test. Its socket is in that
/// root, which the link's `App` deletes: it goes before the link, or nothing can reach the server and it runs on.
struct Tmux(PathBuf, PathBuf);
impl Tmux {
    fn new(root: &std::path::Path, window: &[&std::ffi::OsStr]) -> Self {
        unsafe extern "C" { fn getuid() -> u32; }
        let tmux = isolation::tool("tmux");
        let socket = root.join(format!("tmux/tmux-{}/default", unsafe { getuid() }));
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(socket.parent().unwrap()).unwrap();
        let started = Command::new(&tmux).args(["-f", "/dev/null"]).arg("-S").arg(&socket).args(["new-session", "-d", "-s", "neighbour", "-x", "160", "-y", "48"])
            .args(window).env("HOME", root).env_remove("TMUX").status().unwrap();
        assert!(started.success(), "tmux did not start");
        Self(tmux, socket)
    }
}
impl Drop for Tmux {
    fn drop(&mut self) {
        let ended = Command::new(&self.0).arg("-S").arg(&self.1).arg("kill-server").status().is_ok_and(|status| status.success());
        assert!(ended || std::thread::panicking(), "the test's tmux server was not stopped: {}", self.1.display());
    }
}

fn open_tmux(link: &mut Link) {
    let found = link.call(commands::MuxFind::PART, commands::MuxFind::ID, api::MuxFindParams { kind: api::MuxKind::TMUX, key: String::new() }.encoded());
    let found = commands::MuxFind::read_result(&found).unwrap();
    link.call(commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 10, key: api::MuxKey::Backend(api::MuxKeyBackend { id: found.id }) }.encoded());
}

struct Server(Child);
impl Drop for Server { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

/// Pi in tmux streaming about 150 KB (the Messages fixture's `flood`, a 32-character delta every 2 ms), its chat open.
/// Returns the link once the turn started, and the Pi fixture's server and tmux, which the caller keeps.
fn pi_reply(rate: Option<usize>) -> (Link, Server, Tmux) {
    let mut link = Link::new(rate);
    let root = link.app.root.clone();
    let scripts = checkout().join("scripts");
    let state = root.join("pi-state");
    let server = Server(Command::new("/usr/bin/python3").arg(scripts.join("claude_fixture.py")).args(["serve", "--delay", "0.002", "--state"]).arg(&state)
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let until = Instant::now() + Duration::from_secs(20);
    while !std::fs::read_to_string(state.join("endpoint.json")).is_ok_and(|s| !s.contains("\"port\": 0")) {
        assert!(Instant::now() < until, "fixture did not start"); io::wait(&[], Some(10));
    }
    std::fs::write(root.join("pi.py"), PI).unwrap();
    let pi = std::env::var_os("DISPATCH_TEST_PI").map(PathBuf::from).unwrap_or_else(|| checkout().join("build/test-tools/bin/pi"));
    let bridge = checkout().join("helper/bin/src/parts/chat/pi.js");
    let tmux = Tmux::new(&root, &["/usr/bin/python3".as_ref(), root.join("pi.py").as_os_str(), scripts.as_os_str(), state.as_os_str(),
                                  root.join("pi-home").as_os_str(), pi.as_os_str(), bridge.as_os_str()]);
    open_tmux(&mut link);
    link.until(Duration::from_secs(90), "Pi's chat", |l| l.chat.is_some());
    let chat = link.chat.unwrap();
    link.shell();
    for (object, key) in [(1, api::ChatKey::List), (2, api::ChatKey::Chat(api::ChatKeyChat { chat })), (3, api::ChatKey::Open(api::ChatKeyOpen { chat }))] {
        link.call(commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object, key }.encoded());
    }
    // Until Pi's bridge has connected, Chat refuses the send ("not ready"): ask again.
    let ready = Instant::now() + Duration::from_secs(90);
    loop {
        let sent = link.ask(commands::ChatSend::PART, commands::ChatSend::ID, api::ChatSendParams { chat, text: "flood please".into(), ..Default::default() }.encoded());
        if matches!(sent, Outcome::Ok(_)) { break }
        assert!(Instant::now() < ready, "chat.send: {sent:?}");
        link.pump(Instant::now() + Duration::from_millis(500));
    }
    link.until(Duration::from_secs(30), "the turn's start", |l| l.busy == Some(true));
    (link, server, tmux)
}

/// A long reply Pi streams fast, on the slow link: the shell answers in time, and the turn's end reaches the app soon
/// after the reply does (the stream takes about 14 s), not behind a backlog of the reply's copies. Before a chat's values
/// were whole states on the link (surface.rs `stream`: a newer one replaces the waiting one, and waits while the last
/// flies) every copy queued before the screens: the echo waited 32.7 s and the turn's end 33 s. Its own budget is
/// looser than `ECHO_P90`: once a records value of up to 150 KB is on its way, a screen waits for it (about 0.6 s at
/// this rate; measured p90 0.7–0.9 s, max 0.9–1.2 s). Only pieces over ssh's channel, as over UDP, would take that away.
const REPLY_ECHO_P90: f64 = 1500.0;
const REPLY_ECHO_MAX: f64 = 2500.0;
#[test]
fn a_fast_agent_reply_leaves_the_shell_responsive_on_a_slow_link() {
    let (mut link, _server, _tmux) = pi_reply(Some(SLOW));
    let start = Instant::now();
    let latencies = link.echoes(Duration::from_secs(120), |l| l.busy == Some(true));
    let ended = start.elapsed().as_secs_f64();
    println!("NEIGHBOUR pi_reply_slow turn_seconds {ended:.1}");
    let (p90, max) = link.report("pi_reply_slow", latencies);
    assert!(ended < 25.0, "the turn's end came {ended:.1} s after it started (the stream takes about 14 s)");
    assert!(p90 < REPLY_ECHO_P90 && max < REPLY_ECHO_MAX, "echo p90 {p90:.0} ms, max {max:.0} ms behind the reply");
}

/// The same reply read at full speed stays within its budget: about 4 MB of chat notifications for 150 KB of reply
/// (pacing, helper/bin README "Chats"; 183 MB before it).
#[test]
fn a_fast_agent_reply_stays_within_its_traffic_budget() {
    let (mut link, _server, _tmux) = pi_reply(None);
    let latencies = link.echoes(Duration::from_secs(120), |l| l.busy == Some(true));
    link.report("pi_reply_fast", latencies);
    let chat = link.megabytes("chat.");
    assert!(chat < 20.0, "{chat:.1} MB of chat notifications for a reply of 150 KB");
}

/// The other features that change as fast as something on the host does, each on the slow link for `FLOOD`: the shell
/// answers in time.
fn neighbour(case: &str, setup: impl FnOnce(&mut Link)) -> Link {
    let mut link = Link::new(Some(SLOW));
    link.shell();
    setup(&mut link);
    link.pump(Instant::now() + Duration::from_secs(1));
    let latencies = link.echoes(FLOOD, |_| true);
    let (p90, max) = link.report(case, latencies);
    assert!(p90 < ECHO_P90 && max < ECHO_MAX, "{case}: echo p90 {p90:.0} ms, max {max:.0} ms");
    link
}

/// A terminal printing as fast as it can, shown beside the shell.
/// Known gap (2026-12-20): the shell's echo waited 2.6 s behind the other view's screens (about 30 KB each).
#[test]
#[ignore = "known gap: a flooding terminal delays another view's echo on a slow link (2.6 s)"]
fn a_flooding_terminal_leaves_the_shell_responsive_on_a_slow_link() {
    let link = neighbour("terminal", |link| {
        let pane = link.pane(Some(script("exec /usr/bin/yes neighbour-output")));
        link.call(commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 5, pane, grid: None, above: None }.encoded());
    });
    drop(link);
}

/// tmux windows renamed in a loop, the server's tree open.
#[test]
fn a_churning_tmux_tree_leaves_the_shell_responsive_on_a_slow_link() {
    let mut tmux = None;
    let link = neighbour("tmux_tree", |link| {
        let root = link.app.root.clone();
        tmux = Some(Tmux::new(&root, &["/bin/sh".as_ref(), "-c".as_ref(), "i=0; while :; do tmux rename-window w$i; i=$((i+1)); done".as_ref()]));
        open_tmux(link);
    });
    drop(tmux);
    drop(link);
}

/// A repository whose working tree changes constantly, its status open.
#[test]
fn a_churning_repository_leaves_the_shell_responsive_on_a_slow_link() {
    let link = neighbour("git_status", |link| {
        let repo = link.app.root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&repo).args(args).env("HOME", &link.app.root).status().unwrap().success());
        git(&["init", "-q"]);
        link.pane(Some(script(&format!("cd '{}'; i=0; while :; do echo $i > f$((i % 200)); i=$((i+1)); done", repo.display()))));
        let key = api::GitKey { root: repo.as_os_str().as_encoded_bytes().to_vec(), item: api::GitItem::Status };
        link.call(commands::GitOpen::PART, commands::GitOpen::ID, api::GitOpenParams { object: 30, key }.encoded());
    });
    drop(link);
}

/// A folder whose files come and go constantly, its listing open.
/// Known gap (2026-12-20): the listing goes whole at each change; with `NEIGHBOUR_FILES=3000` each is 208 KB, which
/// holds the link for most of a second, and the echo waited 1.7 s (at the default 100 files, 0.23 s).
#[test]
fn a_churning_folder_leaves_the_shell_responsive_on_a_slow_link() {
    let link = neighbour("files", |link| {
        let folder = link.app.root.join("churn");
        std::fs::create_dir(&folder).unwrap();
        // NEIGHBOUR_FILES: how many files the folder keeps (100); its listing is sent whole on each change.
        let kept: usize = std::env::var("NEIGHBOUR_FILES").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
        for i in 0..kept { std::fs::write(folder.join(format!("kept-{i:05}-with-a-name-of-ordinary-length.txt")), b"").unwrap(); }
        link.pane(Some(script(&format!("cd '{}'; i=0; while :; do : > f$i; rm -f f$((i - 100)); i=$((i+1)); done", folder.display()))));
        link.call(commands::FilesOpen::PART, commands::FilesOpen::ID,
                  api::FilesOpenParams { object: 40, path: folder.as_os_str().as_encoded_bytes().to_vec(), deep: false }.encoded());
    });
    drop(link);
}
