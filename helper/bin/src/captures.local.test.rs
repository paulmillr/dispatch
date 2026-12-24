//! Captures end to end: `dispatch-helper local` as its own process recording its link (link-PID-N) and its reactor
//! (reactor-PID-N: its passes, the app's frames and its parts' tape) beside the capture DISPATCH_CAPTURE names, the app
//! here on its standard streams. Each keeps what the app sent as it was (spec: a replay returns exactly what the helper
//! returned): a public key too (protocol 19).
use dispatch_helper::surface::envelopes;
use messages::api::{Call, Envelope, EnvelopeCall, MuxKey, MuxOpenParams, SshCredential, SshCredentialKey, SshOpenParams, SshTransport, SshTransportSwift, StatsGetParams, commands};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
#[path = "parts/permission/fixture.rs"]
mod permission;

fn call<C: Call>(call: u64, params: Vec<u8>) -> Envelope {
    Envelope::Call(EnvelopeCall { route: 0, call, part: C::PART, command: C::ID, params })
}

fn open(public_key: &str) -> Envelope {
    let credentials = Some(vec![SshCredential::Key(SshCredentialKey { key: "the app's key".into(), public_key: public_key.into() })]);
    let transport = SshTransport::Swift(SshTransportSwift { port: None, user: "user".into(), identity: Vec::new(), known: Vec::new(), credentials });
    call::<commands::SshOpen>(1, SshOpenParams { destination: "host".into(), transport, server: None, payload: Vec::new(), pipe: Some(true), permission: permission::grant(), scope: None , client: None, plain: false, launcher: None }.encoded())
}

fn entries(path: &std::path::Path) -> Vec<captures::Entry> {
    let mut reader = captures::Reader::new(std::fs::File::open(path).unwrap(), 64 << 20).unwrap();
    std::iter::from_fn(|| reader.next().unwrap()).collect()
}

#[test]
fn the_link_and_engine_captures_keep_what_the_app_sent() {
    if isolation::isolated() { return; }
    const PUBLIC: &str = "the app's public key";
    let root = std::env::temp_dir().join(format!("dispatch-helper-captures-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"))
        .arg("local")
        .current_dir(&root)
        .env_clear()
        .env("HOME", root.join("home"))
        .env("PATH", "/usr/bin:/bin")
        .env("SHELL", "/bin/bash")
        .env("TERM", "xterm-256color")
        .env("DISPATCH_CAPTURE", root.join("helper-%p.rpl.zst"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    // ssh.open with the app's public key (this build has no in-process ssh: an error), the mux part's backends and
    // stats.get.
    let backends = call::<commands::MuxOpen>(2, MuxOpenParams { features: None, object: 9, key: MuxKey::Backends }.encoded());
    let stats = call::<commands::StatsGet>(3, StatsGetParams::default().encoded());
    let mut bytes = Vec::new();
    [open(PUBLIC), backends, stats].iter().for_each(|e| messages::wire::sized(&mut bytes, |out| e.write(out)));
    to.write_all(&bytes).unwrap();
    let (start, mut buffer, mut answered) = (Instant::now(), Vec::new(), Vec::new());
    for _ in 0.. {
        if answered.len() == 3 || start.elapsed() > Duration::from_secs(30) {
            break;
        }
        if !dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 {
            continue;
        }
        let mut chunk = vec![0; 1 << 16];
        let n = from.read(&mut chunk).unwrap();
        assert!(n > 0, "the helper ended");
        buffer.extend_from_slice(&chunk[..n]);
        answered.extend(envelopes(&mut buffer).unwrap().into_iter().filter_map(|e| match e { Envelope::Result(r) => Some(r.call), _ => None }));
    }
    // Its input ends: the link, then the engine, finish their captures; the process ends.
    drop(to);
    let status = child.wait().unwrap();
    let pid = child.id();
    let (link, reactor) = (entries(&root.join(format!("link-{pid}-0.rpl.zst"))), entries(&root.join(format!("reactor-{pid}-0.rpl.zst"))));
    let _ = std::fs::remove_dir_all(&root);
    answered.sort();
    assert_eq!((status.success(), answered), (true, vec![1, 2, 3]));
    let bytes = |e: &captures::Entry| match &e.event {
        captures::Event::Open(open) => open.name.clone(),
        captures::Event::Read(bytes, _) | captures::Event::Write(bytes, _) => bytes.clone(),
        captures::Event::Record(_, args, output) => [&args[..], output].concat(),
        captures::Event::Close => Vec::new(),
    };
    // The ssh.open as the app sent it.
    let mut sent = Vec::new();
    messages::wire::sized(&mut sent, |out| open(PUBLIC).write(out));
    let first = |entries: &[captures::Entry], stream: &str| entries.iter().find(|e| e.stream == stream && matches!(e.event, captures::Event::Read(..))).map(bytes);
    let kinds = |entries: &[captures::Entry]| entries.iter().filter_map(|e| match &e.event { captures::Event::Open(open) => Some((e.stream.clone(), open.kind)), _ => None }).collect::<Vec<_>>();
    // The reactor's own streams first; every other is a part's tape section (record.rs).
    let streams = kinds(&reactor);
    let (opened, sections) = streams.split_at(3);
    assert_eq!(
        (first(&link, "link"), first(&reactor, "app"), kinds(&link), opened.to_vec(), sections.iter().all(|(_, kind)| *kind == captures::Kind::RECORDS)),
        (Some(sent.clone()), Some(sent), vec![("link".into(), captures::Kind::FRAMES)],
            vec![("reactor".into(), captures::Kind::BYTES), ("app".into(), captures::Kind::FRAMES), ("tape".into(), captures::Kind::RECORDS)], true),
    );
}

/// A login without a terminal passes through: the helper replaces itself with sh, which replaces itself with the
/// helper's `exec`, which replaces itself with ssh, all in one process. Each helper image records its own frontend
/// streams (a process id names no single image), and ssh's streams carry only what ssh writes.
#[test]
fn each_helper_image_of_a_passthrough_login_records_and_leaves_sshs_streams_alone() {
    if isolation::isolated() { return; }
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("dispatch-helper-passthrough-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("captures")).unwrap();
    let ssh = root.join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nprintf '%s\\000' \"$@\"\n").unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"))
        .args(["ssh", "-V", "two words", "$HOME", ""])
        .env_clear()
        .env("HOME", &root)
        .env("PATH", "/usr/bin:/bin")
        .env("DISPATCH_SSH_EXECUTABLE", &ssh)
        .env("DISPATCH_CAPTURE", root.join("captures/helper-%p.rpl.zst"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let output = child.wait_with_output().unwrap();
    let mut names: Vec<String> = std::fs::read_dir(root.join("captures")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    let records: Vec<Vec<captures::Entry>> = names.iter().map(|name| entries(&root.join("captures").join(name)).into_iter().map(|e| captures::Entry { clock: 0, ..e }).collect()).collect();
    let _ = std::fs::remove_dir_all(&root);
    let entry = |stream: &str, event| captures::Entry { stream: stream.into(), clock: 0, event, error: None };
    let open = |stream: &str, kind| entry(stream, captures::Event::Open(captures::Open { kind, name: stream.as_bytes().to_vec(), pid: Some(pid) }));
    let image = vec![open("host", captures::Kind::FRAMES), open("terminal", captures::Kind::BYTES), open("link", captures::Kind::FRAMES),
                     entry("host", captures::Event::Close), entry("terminal", captures::Event::Close), entry("link", captures::Event::Close)];
    assert_eq!(
        (output.status.code(), String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap(), names, records),
        (Some(0), "-V\0two words\0$HOME\0\0".to_string(), String::new(), vec![format!("frontend-{pid}-1.rpl.zst"), format!("frontend-{pid}.rpl.zst")], vec![image.clone(), image]),
    );
}

/// A recording helper (DISPATCH_CAPTURE) serves what comes late as a live one does: a pane's program writes after a
/// pause, with nothing else happening, and its view shows it; at its input's end it closes its parts (their workers'
/// completions, then their joins) and exits. A capture changes only what is kept, never when the helper gets to what came.
#[test]
fn a_recording_helper_shows_late_output_and_ends_at_its_input_end() {
    if isolation::isolated() { return; }
    use messages::api::{MuxCreateParams, Notify, PtyOpenParams, notify};
    let root = std::env::temp_dir().join(format!("dispatch-helper-late-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"))
        .arg("local").current_dir(&root).env_clear()
        .env("HOME", root.join("home")).env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh").env("TERM", "xterm-256color")
        .env("DISPATCH_CAPTURE", root.join("helper-%p.rpl.zst"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let send = |to: &mut std::process::ChildStdin, e: Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| e.write(out)); to.write_all(&bytes).unwrap(); };
    // One program, as a Mac's explicit command runs (`exec -l <command>`, native.rs prepare): a shell for a script.
    send(&mut to, call::<commands::MuxCreate>(1, MuxCreateParams { parent: 0, command: Some("/bin/sh -c 'sleep 1; printf LATE_OUTPUT; exec sleep 30'".into()), ..Default::default() }.encoded()));
    let (start, mut buffer, mut opened, mut shown) = (Instant::now(), Vec::new(), false, false);
    while !shown && start.elapsed() < Duration::from_secs(20) {
        if !dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 { continue; }
        let mut chunk = vec![0; 1 << 16];
        let n = from.read(&mut chunk).unwrap();
        assert!(n > 0, "the helper ended");
        buffer.extend_from_slice(&chunk[..n]);
        for envelope in envelopes(&mut buffer).unwrap() {
            match envelope {
                Envelope::Result(r) if r.call == 1 && !opened => {
                    let messages::api::Outcome::Ok(bytes) = r.outcome else { panic!("create: {:?}", r.outcome) };
                    let pane = commands::MuxCreate::read_result(&bytes).unwrap().pane;
                    send(&mut to, call::<commands::PtyOpen>(2, PtyOpenParams { object: 1, pane, grid: None, above: None }.encoded()));
                    opened = true;
                }
                Envelope::Notify(n) => if let Some(Notify::Pty(notify::Pty::State(u))) = Notify::read(n.part, n.notify, &n.data) {
                    shown |= u.state.is_some_and(|s| s.lines.iter().any(|l| l.text.windows(11).any(|w| w == b"LATE_OUTPUT")));
                },
                _ => {}
            }
        }
    }
    drop(to);
    let ended = (0..1500).any(|_| { std::thread::sleep(Duration::from_millis(10)); child.try_wait().unwrap().is_some() });
    if !ended { let _ = child.kill(); let _ = child.wait(); }
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!((shown, ended), (true, true), "the late output reached the view within 20 s; the helper ended within 15 s of its input's end");
}

/// A recording helper killed while it runs (PaneTests end their local helper so) leaves its captures cut: the records
/// before the kill are whole. The store takes them as they are (`capture replace`: its strict read and its scrub).
#[test]
fn a_recording_helper_killed_while_it_runs_is_taken_by_the_store() {
    if isolation::isolated() { return; }
    use messages::api::{MuxCreateParams, Notify, PtyOpenParams, notify};
    let root = std::env::temp_dir().join(format!("dispatch-helper-killed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for folder in ["home", "captures/Case/test"] { std::fs::create_dir_all(root.join(folder)).unwrap(); }
    let mut child = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"))
        .arg("local").current_dir(&root).env_clear()
        .env("HOME", root.join("home")).env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh").env("TERM", "xterm-256color")
        .env("DISPATCH_CAPTURE", root.join("captures/Case/test/helper-%p.rpl.zst"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let send = |to: &mut std::process::ChildStdin, e: Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| e.write(out)); to.write_all(&bytes).unwrap(); };
    send(&mut to, call::<commands::MuxCreate>(1, MuxCreateParams { parent: 0, command: Some("/bin/sh -c 'printf KILLED_HERE; exec sleep 30'".into()), ..Default::default() }.encoded()));
    let (start, mut buffer, mut opened, mut shown) = (Instant::now(), Vec::new(), false, false);
    while !shown && start.elapsed() < Duration::from_secs(20) {
        if !dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 { continue; }
        let mut chunk = vec![0; 1 << 16];
        let n = from.read(&mut chunk).unwrap();
        assert!(n > 0, "the helper ended");
        buffer.extend_from_slice(&chunk[..n]);
        for envelope in envelopes(&mut buffer).unwrap() {
            match envelope {
                Envelope::Result(r) if r.call == 1 && !opened => {
                    let messages::api::Outcome::Ok(bytes) = r.outcome else { panic!("create: {:?}", r.outcome) };
                    let pane = commands::MuxCreate::read_result(&bytes).unwrap().pane;
                    send(&mut to, call::<commands::PtyOpen>(2, PtyOpenParams { object: 1, pane, grid: None, above: None }.encoded()));
                    opened = true;
                }
                Envelope::Notify(n) => if let Some(Notify::Pty(notify::Pty::State(u))) = Notify::read(n.part, n.notify, &n.data) {
                    shown |= u.state.is_some_and(|s| s.lines.iter().any(|l| l.text.windows(11).any(|w| w == b"KILLED_HERE")));
                },
                _ => {}
            }
        }
    }
    // Some passes after the view showed it, then the kill.
    std::thread::sleep(Duration::from_millis(300));
    child.kill().unwrap();child.wait().unwrap();
    assert!(shown, "the view showed the pane's output within 20 s");
    let helper = |args: &[&std::ffi::OsStr]| Command::new(env!("CARGO_BIN_EXE_dispatch-helper")).args(args).current_dir(&root).output().unwrap();
    let text = |output: &std::process::Output| format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let reactor = std::fs::read_dir(root.join("captures/Case/test")).unwrap().flatten().map(|entry| entry.path())
        .find(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("reactor-"))).expect("a reactor capture");
    let cut = captures::trace::prefix(std::fs::File::open(&reactor).unwrap(), 64 << 20).unwrap();
    assert!(cut.2 && cut.1.len() > 1, "the kill cut the capture after whole records");
    std::fs::write(root.join("needles"), "").unwrap();
    let (captured, stored) = (root.join("captures"), root.join("stored"));
    // Its strict read and scrub, before and after (the helper replays it does besides need the replay worker, which this
    // crate does not build: dispatch-protocol-replay's case tests replay a cut capture).
    let replaced = helper(&["capture".as_ref(), "replace".as_ref(), captured.as_os_str(), stored.as_os_str(), "--needles".as_ref(), root.join("needles").as_os_str(), "--dry-run".as_ref()]);
    assert!(replaced.status.success(), "capture replace took the cut captures: {}", text(&replaced));
    let _ = std::fs::remove_dir_all(&root);
}

/// An install's recording holds the Pi extension it wrote, so a later edit to `pi.js` leaves it replaying.
#[test]
fn an_install_keeps_pis_extension_in_its_recording() {
    if isolation::isolated() { return; }
    use messages::api::ChatSetupParams;
    let root = std::env::temp_dir().join(format!("dispatch-helper-extension-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"))
        .arg("local").current_dir(&root).env_clear()
        .env("HOME", root.join("home")).env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh").env("TERM", "xterm-256color")
        .env("DISPATCH_TEST_ROOT", &root).env("DISPATCH_CAPTURE", root.join("helper-%p.rpl.zst"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| call::<commands::ChatSetup>(1, ChatSetupParams { harness: "pi".into(), enabled: None, chat: None, terminal: None }.encoded()).write(out));
    to.write_all(&bytes).unwrap();
    let (start, mut buffer, mut planned) = (Instant::now(), Vec::new(), None);
    while planned.is_none() && start.elapsed() < Duration::from_secs(20) {
        if !dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 { continue; }
        let mut chunk = vec![0; 1 << 16];
        let n = from.read(&mut chunk).unwrap();
        assert!(n > 0, "the helper ended");
        buffer.extend_from_slice(&chunk[..n]);
        planned = envelopes(&mut buffer).unwrap().into_iter().find_map(|e| match e { Envelope::Result(r) if r.call == 1 => Some(r.outcome), _ => None });
    }
    drop(to);
    let status = child.wait().unwrap();
    let reactor = entries(&root.join(format!("reactor-{}-0.rpl.zst", child.id())));
    let _ = std::fs::remove_dir_all(&root);
    assert!(matches!(planned, Some(messages::api::Outcome::Ok(_))), "{planned:?}");
    assert!(status.success());
    let script = include_bytes!("parts/chat/pi.js");
    assert!(reactor.iter().any(|e| e.stream.ends_with("/script") &&
        matches!(&e.event, captures::Event::Record(_, _, output) if output.windows(script.len()).any(|w| w == script))),
        "the script is in the recording");
}
