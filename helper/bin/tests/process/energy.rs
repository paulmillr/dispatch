//! What a local helper costs under synthetic agent load (docs/benchmarks.md, "The helper under agent load"): a
//! measurement, not a check, run by name with `--ignored`. Real Claude Code and Codex against their loopback fixtures
//! (scripts/claude_fixture.py, scripts/codex_fixture.py), in panes of a helper with a private root. Each phase prints
//! `ENERGY <phase> <metric> <value>` lines: the helper's CPU per wall second (`proc_pid_rusage`, threads included)
//! and its wakeups per second.
use super::*;
use std::collections::BTreeMap;

unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
}

/// The helper's CPU time in nanoseconds and its wakeups (package idle exits, interrupts) so far.
fn usage(pid: u32) -> (u64, u64, u64) {
    let mut buffer = [0u64; 64];
    // RUSAGE_INFO_V2: a 16-byte uuid, then ri_user_time, ri_system_time, ri_pkg_idle_wkups, ri_interrupt_wkups.
    assert_eq!(unsafe { proc_pid_rusage(pid as i32, 2, buffer.as_mut_ptr()) }, 0);
    let mut base = [0u32; 2];
    unsafe { mach_timebase_info(&mut base) };
    let ticks = buffer[2] + buffer[3];
    (ticks * u64::from(base[0]) / u64::from(base[1]), buffer[4], buffer[5])
}

fn seconds() -> u64 { std::env::var("DISPATCH_ENERGY_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(30) }

/// What the bench follows of the helper's output: the chat list's rows and each pty view's cursor.
#[derive(Default)]
struct Seen { rows: BTreeMap<u32, api::ChatRow>, cursors: BTreeMap<u32, (u16, u16, u64)>, states: u64, chat: u64, chat_bytes: u64, mux_chat: Option<u32>, kinds: BTreeMap<String, (u64, u64)> }

/// Reads and decodes everything the helper sent until `until`, as an app would.
fn pump(app: &mut App, seen: &mut Seen, until: Instant) {
    loop {
        let now = Instant::now();
        if now >= until { return }
        let wait = (until - now).as_millis().min(50) as u64;
        if !io::wait(&[(app.output.as_raw_fd(), false)], Some(wait))[0].0 { continue }
        let mut bytes = [0; 1 << 16];
        let n = match app.output.read(&mut bytes) {
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
            n => n.unwrap(),
        };
        assert_ne!(n, 0, "helper ended: {}", std::fs::read_to_string(app.root.join("helper.log")).unwrap());
        app.bytes.extend_from_slice(&bytes[..n]);
        for envelope in envelopes(&mut app.bytes).unwrap() {
            if let Envelope::Notify(n) = &envelope && let Some(Notify::Chat(c)) = Notify::read(n.part, n.notify, &n.data) {
                seen.chat_bytes += n.data.len() as u64;
                let kind = format!("{c:?}").split('(').next().unwrap_or("").to_owned();
                let entry = seen.kinds.entry(kind).or_default(); entry.0 += 1; entry.1 += n.data.len() as u64;
            }
            match &envelope {
                Envelope::Notify(n) => match Notify::read(n.part, n.notify, &n.data) {
                    Some(Notify::Chat(notify::Chat::List(v))) => {
                        seen.chat += 1;
                        if let Some(list) = v.list { seen.rows = list.chats.into_iter().map(|row| (row.chat, row)).collect(); }
                    }
                    Some(Notify::Chat(_)) => seen.chat += 1,
                    Some(Notify::Mux(notify::Mux::Tree(v))) => {
                        seen.mux_chat = v.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find_map(|p| p.chat).or(seen.mux_chat);
                    }
                    Some(Notify::Pty(notify::Pty::State(s))) => {
                        seen.states += 1;
                        if let Some(cursor) = s.state.as_ref().and_then(|state| state.cursor.as_ref()) {
                            let count = seen.cursors.get(&s.object).map_or(0, |c| c.2) + 1;
                            seen.cursors.insert(s.object, (cursor.x, cursor.y, count));
                        }
                    }
                    _ => {}
                },
                Envelope::Result(_) => app.records.push_back(envelope),
                _ => {}
            }
        }
    }
}

/// Waits (reading) until `done` holds, at most `limit`.
fn pump_until(app: &mut App, seen: &mut Seen, limit: Duration, done: impl Fn(&Seen) -> bool) {
    let end = Instant::now() + limit;
    while !done(seen) {
        assert!(Instant::now() < end, "timed out; rows {:?}", seen.rows.values().map(|r| (r.chat, &r.harness, r.busy)).collect::<Vec<_>>());
        pump(app, seen, Instant::now() + Duration::from_millis(2));
    }
}

fn answered(app: &mut App, seen: &mut Seen, call: u64) -> Outcome {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(at) = app.records.iter().position(|e| matches!(e, Envelope::Result(r) if r.call == call)) {
            let Some(Envelope::Result(r)) = app.records.remove(at) else { unreachable!() };
            return r.outcome;
        }
        assert!(Instant::now() < end, "call {call} unanswered");
        pump(app, seen, Instant::now() + Duration::from_millis(50));
    }
}

fn create(app: &mut App, seen: &mut Seen, call: u64, command: Option<String>) -> u16 {
    app.call(call, commands::MuxCreate::PART, commands::MuxCreate::ID, api::MuxCreateParams { parent: 0, command, ..Default::default() }.encoded());
    let Outcome::Ok(bytes) = answered(app, seen, call) else { panic!("pane not created") };
    commands::MuxCreate::read_result(&bytes).unwrap().pane
}

fn open(app: &mut App, seen: &mut Seen, call: u64, object: u32, key: api::ChatKey) {
    app.call(call, commands::ChatOpen::PART, commands::ChatOpen::ID, api::ChatOpenParams { object, key }.encoded());
    assert!(matches!(answered(app, seen, call), Outcome::Ok(_)), "chat.open {object}");
}

/// Measures the helper over `window`, running `during` every 100 ms meanwhile.
fn measure(app: &mut App, seen: &mut Seen, phase: &str, window: Duration, mut during: impl FnMut(&mut App, &mut Seen)) {
    let pid = app.child.id();
    let (states, chat) = (seen.states, seen.chat);
    let (cpu, idle, interrupts) = usage(pid);
    let start = Instant::now();
    while start.elapsed() < window {
        during(app, seen);
        pump(app, seen, Instant::now() + Duration::from_millis(100));
    }
    let elapsed = start.elapsed().as_secs_f64();
    let (cpu2, idle2, interrupts2) = usage(pid);
    println!("ENERGY {phase} cpu_percent {:.2}", (cpu2 - cpu) as f64 / 1e9 / elapsed * 100.0);
    println!("ENERGY {phase} idle_wakeups_per_s {:.1}", (idle2 - idle) as f64 / elapsed);
    println!("ENERGY {phase} interrupt_wakeups_per_s {:.1}", (interrupts2 - interrupts) as f64 / elapsed);
    println!("ENERGY {phase} pty_states_per_s {:.1}", (seen.states - states) as f64 / elapsed);
    println!("ENERGY {phase} chat_notifications_per_s {:.1}", (seen.chat - chat) as f64 / elapsed);
}

fn quote(s: &std::ffi::OsStr) -> String { format!("'{}'", s.to_str().unwrap().replace('\'', "'\\''")) }

/// Twenty panes: a Claude fixture server, five Claude Code agents with a few turns each, fourteen shells; the chat list
/// and each agent's chat open. Then idle, then every agent working with four of its terminals shown.
#[test]
#[ignore = "a measurement: real Claude Code against the localhost fixture (docs/benchmarks.md)"]
fn energy_claude_agents() {
    println!();
    let mut app = App::new();
    let mut seen = Seen::default();
    let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let script = checkout.join("scripts/claude_fixture.py");
    let state = app.root.join("state");
    let claude = std::env::var_os("DISPATCH_TEST_CLAUDE").unwrap_or_else(|| "claude".into());
    create(&mut app, &mut seen, 1, Some(format!("/usr/bin/python3 {} serve --state {}", quote(script.as_os_str()), quote(state.as_os_str()))));
    let until = Instant::now() + Duration::from_secs(15);
    while !state.join("endpoint.json").exists() { assert!(Instant::now() < until, "Claude fixture did not start"); io::wait(&[], Some(10)); }
    let launch = format!("/usr/bin/python3 {} launch --state {} --claude {} --integration", quote(script.as_os_str()), quote(state.as_os_str()), quote(&claude));
    let agents: Vec<u16> = (0..5).map(|i| create(&mut app, &mut seen, 10 + i, Some(launch.clone()))).collect();
    let shells: Vec<u16> = (0..14).map(|i| create(&mut app, &mut seen, 20 + i, None)).collect();
    open(&mut app, &mut seen, 40, 1, api::ChatKey::List);
    pump_until(&mut app, &mut seen, Duration::from_secs(90), |s| agents.iter().all(|pane| s.rows.values().any(|r| r.terminal == Some(*pane) && r.harness == "Claude Code")));
    let chats: Vec<u32> = agents.iter().map(|pane| seen.rows.values().find(|r| r.terminal == Some(*pane)).unwrap().chat).collect();
    for (i, chat) in chats.iter().enumerate() {
        let i = i as u32;
        open(&mut app, &mut seen, 50 + u64::from(i), 10 + 2 * i, api::ChatKey::Chat(api::ChatKeyChat { chat: *chat }));
        open(&mut app, &mut seen, 60 + u64::from(i), 11 + 2 * i, api::ChatKey::Open(api::ChatKeyOpen { chat: *chat }));
    }
    let mut call = 100;
    let mut send = |app: &mut App, chat: u32, text: &str| {
        call += 1;
        app.call(call, commands::ChatSend::PART, commands::ChatSend::ID, api::ChatSendParams { chat, text: text.into(), ..Default::default() }.encoded());
    };
    // A few turns each, so every chat has a transcript.
    for turn in 0..3 {
        for chat in &chats { send(&mut app, *chat, &format!("long reply {turn}")); }
        pump(&mut app, &mut seen, Instant::now() + Duration::from_secs(3));
        pump_until(&mut app, &mut seen, Duration::from_secs(120), |s| chats.iter().all(|c| s.rows.get(c).is_some_and(|r| !r.busy && r.preview.as_deref().is_some_and(|p| p.contains(&format!("reply {turn}"))))));
    }
    pump(&mut app, &mut seen, Instant::now() + Duration::from_secs(5));
    let window = Duration::from_secs(seconds());
    measure(&mut app, &mut seen, "idle", window, |_, _| {});
    for (i, pane) in agents.iter().take(4).enumerate() {
        app.call(70 + i as u64, commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 30 + i as u32, pane: *pane, grid: None, above: None }.encoded());
        answered(&mut app, &mut seen, 70 + i as u64);
    }
    let mut asked: BTreeMap<u32, Instant> = BTreeMap::new();
    measure(&mut app, &mut seen, "busy", window, |app, seen| {
        for chat in &chats {
            let idle = seen.rows.get(chat).is_some_and(|r| !r.busy);
            if idle && asked.get(chat).is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
                asked.insert(*chat, Instant::now());
                send(app, *chat, "thinking long reply");
            }
        }
    });
    let _ = shells;
    app.end();
}

/// A Codex conversation with a seeded history (`scripts/seed-codex-history.py`: 40 turns of six synthetic sections)
/// streams a long reply while its chat is open; meanwhile a shell in another shown pane is typed into, and each
/// keystroke's echo is timed.
#[test]
#[ignore = "a measurement: real Codex against the localhost fixture (docs/benchmarks.md)"]
fn energy_codex_stream() {
    println!();
    let mut app = App::new();
    let mut seen = Seen::default();
    let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let fixture = checkout.join("scripts/codex_fixture.py");
    let codex = std::env::var_os("DISPATCH_TEST_CODEX").unwrap_or_else(|| "codex".into());
    // Below the helper's root: a test's helper writes nowhere else.
    let state = app.root.join("codex");
    let seeded = Command::new("/usr/bin/python3").arg(checkout.join("scripts/seed-codex-history.py")).args(["--turns", "40", "--paragraphs", "6", "--no-instructions", "--state"])
        .arg(&state).arg("--codex").arg(&codex).stdout(Stdio::null()).status().unwrap();
    assert!(seeded.success(), "the Codex history was not seeded");
    let history = std::fs::read_to_string(state.join("history.json")).unwrap();
    let session = history.split("\"session_id\": \"").nth(1).and_then(|rest| rest.split('"').next()).expect("history.json's session").to_owned();
    struct Server(Child);
    impl Drop for Server { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    let _ = std::fs::remove_file(state.join("endpoint.json"));
    let _server = Server(Command::new("/usr/bin/python3").arg(&fixture).args(["serve", "--no-hooks", "--delay", "0.02", "--state"]).arg(&state)
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let until = Instant::now() + Duration::from_secs(20);
    while !state.join("endpoint.json").exists() { assert!(Instant::now() < until, "fixture did not start"); io::wait(&[], Some(10)); }
    let launch = format!("/usr/bin/python3 {} launch --state {} --codex {} --resume {}; exec /bin/sh", quote(fixture.as_os_str()), quote(state.as_os_str()), quote(&codex), session);
    let pane = create(&mut app, &mut seen, 1, Some(launch));
    let shell = create(&mut app, &mut seen, 2, None);
    open(&mut app, &mut seen, 3, 1, api::ChatKey::List);
    pump_until(&mut app, &mut seen, Duration::from_secs(90), |s| s.rows.values().any(|r| r.terminal == Some(pane) && r.harness == "Codex" && r.preview.is_some()));
    let chat = seen.rows.values().find(|r| r.terminal == Some(pane)).unwrap().chat;
    open(&mut app, &mut seen, 4, 2, api::ChatKey::Chat(api::ChatKeyChat { chat }));
    open(&mut app, &mut seen, 5, 3, api::ChatKey::Open(api::ChatKeyOpen { chat }));
    app.call(6, commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 4, pane: shell, grid: None, above: None }.encoded());
    answered(&mut app, &mut seen, 6);
    pump_until(&mut app, &mut seen, Duration::from_secs(20), |s| s.cursors.contains_key(&4));
    pump(&mut app, &mut seen, Instant::now() + Duration::from_secs(5));
    // 4,800 characters: 400 deltas of 12, one every 20 ms.
    let text = (0..80).map(|i| format!("Synthetic streamed sentence number {i:02} for the energy bench. ")).collect::<String>();
    app.call(7, commands::ChatSend::PART, commands::ChatSend::ID, api::ChatSendParams { chat, text: text.clone(), ..Default::default() }.encoded());
    let pid = app.child.id();
    let (cpu, idle, interrupts) = usage(pid);
    let start = Instant::now();
    pump_until(&mut app, &mut seen, Duration::from_secs(30), |s| s.rows.get(&chat).is_some_and(|r| r.busy));
    let mut latencies = Vec::new();
    let mut typed = 0u8;
    while start.elapsed() < Duration::from_secs(60) {
        if seen.rows.get(&chat).is_some_and(|r| !r.busy) { break }
        let before = seen.cursors[&4];
        let key = b'a' + typed % 26;
        typed += 1;
        let sent = Instant::now();
        app.call(1000 + u64::from(typed), commands::PtySend::PART, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: vec![key] }.encoded());
        pump_until(&mut app, &mut seen, Duration::from_secs(5), |s| s.cursors[&4].0 != before.0);
        latencies.push(sent.elapsed().as_secs_f64() * 1000.0);
        pump(&mut app, &mut seen, Instant::now() + Duration::from_millis(200));
    }
    let elapsed = start.elapsed().as_secs_f64();
    let (cpu2, idle2, interrupts2) = usage(pid);
    latencies.sort_by(f64::total_cmp);
    println!("ENERGY stream seconds {elapsed:.1}");
    println!("ENERGY stream cpu_percent {:.2}", (cpu2 - cpu) as f64 / 1e9 / elapsed * 100.0);
    println!("ENERGY stream idle_wakeups_per_s {:.1}", (idle2 - idle) as f64 / elapsed);
    println!("ENERGY stream interrupt_wakeups_per_s {:.1}", (interrupts2 - interrupts) as f64 / elapsed);
    println!("ENERGY stream chat_notifications {}", seen.chat);
    if !latencies.is_empty() {
        println!("ENERGY stream echo_ms_median {:.1}", latencies[latencies.len() / 2]);
        println!("ENERGY stream echo_ms_p90 {:.1}", latencies[latencies.len() * 9 / 10]);
        println!("ENERGY stream echo_samples {}", latencies.len());
    }
    app.end();
}

/// Launches Pi with Dispatch's bridge against the Messages fixture (pi_fixture's settings), in the pane's folder.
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

/// A model that streams a great deal of text quickly through Pi in a tmux pane: about 150 KB in 32-character deltas,
/// one every 2 ms (the fixture's `flood`; `DISPATCH_ENERGY_DELAY` seconds, 0 for as fast as Pi reads), with the chat open; a shell in another shown pane
/// is typed into every 200 ms and each echo timed (`echo_ms_*`). `chat_megabytes` is what the chat notifications carried.
#[test]
#[ignore]
fn energy_pi_flood() {
    println!();
    let mut app = App::new();
    let mut seen = Seen::default();
    let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let scripts = checkout.join("scripts");
    let pi = std::env::var_os("DISPATCH_TEST_PI").map(PathBuf::from).unwrap_or_else(|| checkout.join("build/test-tools/bin/pi"));
    let state = app.root.join("pi-state");
    struct Server(Child);
    impl Drop for Server { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    let _server = Server(Command::new("/usr/bin/python3").arg(scripts.join("claude_fixture.py")).args(["serve", "--delay"]).arg(std::env::var("DISPATCH_ENERGY_DELAY").unwrap_or_else(|_| "0.002".into())).arg("--state").arg(&state)
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let until = Instant::now() + Duration::from_secs(20);
    while !std::fs::read_to_string(state.join("endpoint.json")).is_ok_and(|s| !s.contains("\"port\": 0")) {
        assert!(Instant::now() < until, "fixture did not start"); io::wait(&[], Some(10));
    }
    std::fs::write(app.root.join("pi.py"), PI).unwrap();
    let bridge = checkout.join("helper/bin/src/parts/chat/pi.js");
    // Pi in the helper's default tmux server (its private socket below the test's root), as `mux.find` finds it.
    use std::os::unix::fs::DirBuilderExt;
    unsafe extern "C" { fn getuid() -> u32; }
    let tmux = isolation::tool("tmux");
    let socket = app.root.join(format!("tmux/tmux-{}/default", unsafe { getuid() }));
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(socket.parent().unwrap()).unwrap();
    struct Tmux(PathBuf, PathBuf);
    impl Drop for Tmux { fn drop(&mut self) { let _ = Command::new(&self.0).arg("-S").arg(&self.1).arg("kill-server").status(); } }
    let started = Command::new(&tmux).args(["-f", "/dev/null"]).arg("-S").arg(&socket).args(["new-session", "-d", "-s", "flood", "-x", "160", "-y", "48"])
        .arg("/usr/bin/python3").arg(app.root.join("pi.py")).arg(&scripts).arg(&state).arg(app.root.join("pi-home")).arg(&pi).arg(&bridge)
        .env("HOME", &app.root).env_remove("TMUX").status().unwrap();
    assert!(started.success(), "tmux did not start");
    let _tmux = Tmux(tmux, socket);
    app.call(1, commands::MuxFind::PART, commands::MuxFind::ID, api::MuxFindParams { kind: api::MuxKind::TMUX, key: String::new() }.encoded());
    let Outcome::Ok(found) = answered(&mut app, &mut seen, 1) else { panic!("mux.find") };
    let found = commands::MuxFind::read_result(&found).unwrap();
    app.call(2, commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 10, key: api::MuxKey::Backend(api::MuxKeyBackend { id: found.id }) }.encoded());
    answered(&mut app, &mut seen, 2);
    pump_until(&mut app, &mut seen, Duration::from_secs(90), |s| s.mux_chat.is_some());
    let chat = seen.mux_chat.unwrap();
    let shell = create(&mut app, &mut seen, 3, None);
    open(&mut app, &mut seen, 20, 1, api::ChatKey::List);
    open(&mut app, &mut seen, 4, 2, api::ChatKey::Chat(api::ChatKeyChat { chat }));
    open(&mut app, &mut seen, 5, 3, api::ChatKey::Open(api::ChatKeyOpen { chat }));
    app.call(6, commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 4, pane: shell, grid: None, above: None }.encoded());
    answered(&mut app, &mut seen, 6);
    pump_until(&mut app, &mut seen, Duration::from_secs(20), |s| s.cursors.contains_key(&4));
    pump(&mut app, &mut seen, Instant::now() + Duration::from_secs(3));
    // Until Pi's bridge has connected, Chat refuses the send ("not ready"): ask again.
    let ready = Instant::now() + Duration::from_secs(60);
    for call in 7.. {
        app.call(call + 100, commands::ChatSend::PART, commands::ChatSend::ID, api::ChatSendParams { chat, text: "flood please".into(), ..Default::default() }.encoded());
        let sent = answered(&mut app, &mut seen, call + 100);
        if matches!(sent, Outcome::Ok(_)) { break }
        assert!(Instant::now() < ready, "chat.send: {sent:?}; registrations {:?}; log {}", std::fs::read_dir(app.root.join("pi-home/dispatch/sessions")).map(|d| d.count()),
            std::fs::read_to_string(app.root.join("helper.log")).unwrap_or_default().lines().rev().take(15).collect::<Vec<_>>().join("\n"));
        pump(&mut app, &mut seen, Instant::now() + Duration::from_millis(500));
    }
    let pid = app.child.id();
    let (cpu, _, _) = usage(pid);
    let (notifications, bytes) = (seen.chat, seen.chat_bytes);
    let start = Instant::now();
    pump_until(&mut app, &mut seen, Duration::from_secs(30), |s| s.rows.get(&chat).is_some_and(|r| r.busy));
    let mut latencies = Vec::new();
    let mut typed = 0u8;
    while start.elapsed() < Duration::from_secs(180) {
        if seen.rows.get(&chat).is_some_and(|r| !r.busy) { break }
        let before = seen.cursors[&4];
        let key = b'a' + typed % 26;
        typed += 1;
        let sent = Instant::now();
        app.call(1000 + u64::from(typed), commands::PtySend::PART, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: vec![key] }.encoded());
        pump_until(&mut app, &mut seen, Duration::from_secs(60), |s| s.cursors[&4].0 != before.0);
        latencies.push(sent.elapsed().as_secs_f64() * 1000.0);
        pump(&mut app, &mut seen, Instant::now() + Duration::from_millis(200));
    }
    let elapsed = start.elapsed().as_secs_f64();
    let (cpu2, _, _) = usage(pid);
    latencies.sort_by(f64::total_cmp);
    println!("ENERGY flood seconds {elapsed:.1}");
    println!("ENERGY flood cpu_percent {:.2}", (cpu2 - cpu) as f64 / 1e9 / elapsed * 100.0);
    println!("ENERGY flood chat_notifications {}", seen.chat - notifications);
    println!("ENERGY flood chat_megabytes {:.1}", (seen.chat_bytes - bytes) as f64 / 1e6);
    for (kind, (count, bytes)) in &seen.kinds { println!("ENERGY flood kind_{kind} {count} {:.1}MB", *bytes as f64 / 1e6); }
    if !latencies.is_empty() {
        println!("ENERGY flood echo_ms_median {:.1}", latencies[latencies.len() / 2]);
        println!("ENERGY flood echo_ms_p90 {:.1}", latencies[latencies.len() * 9 / 10]);
        println!("ENERGY flood echo_ms_max {:.1}", latencies[latencies.len() - 1]);
        println!("ENERGY flood echo_samples {}", latencies.len());
    }
    app.end();
}

#[path = "energy/udp.rs"]
mod udp;
