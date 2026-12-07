//! Slow connection mode (`local.output`) end to end: `dispatch-helper local` whose app link stops saying what it took
//! (a stalled slow link: every state flies, so each view's state waits untaken), with a program flooding its terminal.
//! An interrupt typed meanwhile reaches the program on every backend (native, tmux and herdr), and once the link moves
//! again the terminal shows the shell it went back to. Runs the pinned tmux and herdr (isolation::tool).
use super::*;

/// Says the app took everything read so far (its heartbeat; the first one opts the link into pacing), as the app's
/// link does after each chunk it took; from then on each read is said taken (`Tmux::until`).
fn ack(t: &mut Tmux) {
    t.heard = Some(t.taken);
    let beat = api::Notify::Ssh(notify::Ssh::Received(api::SshReceived { bytes: t.taken }));
    let (part, notify) = beat.id();
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify, data: beat.encoded() }).write(out));
    t.to.write_all(&bytes).unwrap();
}

/// Reads for `time` without saying it took any of it (a stalled link); the bytes count once it says so again.
fn stall(t: &mut Tmux, time: Duration) {
    let start = Instant::now();
    let mut read = 0u64;
    while start.elapsed() < time {
        if !dispatch_helper::io::wait(&[(t.from.as_raw_fd(), false)], Some(50))[0].0 { continue; }
        let mut chunk = vec![0; 1 << 16];
        let n = t.from.read(&mut chunk).unwrap();
        assert!(n > 0, "the helper ended");
        read += n as u64;
        t.buffer.extend_from_slice(&chunk[..n]);
    }
    t.taken += read;
}

/// The text of view `object`'s newest state.
fn text(t: &Tmux, object: u32) -> String {
    t.views.get(&object).cloned().flatten().map_or(String::new(), |s| s.lines.iter().map(|l| String::from_utf8_lossy(&l.text).into_owned()).collect::<Vec<_>>().join("\n"))
}

/// Turns Slow connection mode on (call `call`), floods view `object`'s shell, stalls the link past the mode's wait,
/// types an interrupt and a marker command while it is stalled, then lets the link move: the marker runs, so the
/// interrupt reached the flooding program.
fn interrupted(t: &mut Tmux, call: u64, object: u32) {
    t.call(call, commands::LocalOutput::PART, commands::LocalOutput::ID, api::LocalOutputParams { window: true }.encoded());
    t.until(&|t| t.results.contains_key(&call));
    assert_eq!(t.results.get(&call), Some(&Outcome::Ok(Vec::new())));
    t.pty(call + 1, commands::PtySend::ID, api::PtySendParams { object, bytes: b"yes flood\n".to_vec() }.encoded());
    t.until(&|t| text(t, object).matches("flood").count() > 3);
    assert!(text(t, object).matches("flood").count() > 3, "the flood: {}", text(t, object));
    stall(t, Duration::from_millis(1500));
    t.pty(call + 2, commands::PtySend::ID, api::PtySendParams { object, bytes: vec![3] }.encoded());
    t.pty(call + 3, commands::PtySend::ID, api::PtySendParams { object, bytes: b"printf 'STOPPED_%s\\n' OK\n".to_vec() }.encoded());
    stall(t, Duration::from_millis(1500));
    ack(t);
    t.until(&|t| text(t, object).lines().any(|l| l.trim_end().ends_with("STOPPED_OK")));
    assert!(text(t, object).lines().any(|l| l.trim_end().ends_with("STOPPED_OK")), "the interrupt reached the flooding program: {}", text(t, object));
    for typed in call + 1..=call + 3 { assert_eq!(t.results.get(&typed), Some(&Outcome::Ok(Vec::new())), "typed {typed}"); }
}

#[test]
fn an_interrupt_reaches_a_native_flood_while_the_link_stalls() {
    if isolation::isolated() { return; }
    let (mut t, _) = Tmux::shell(1, None);
    ack(&mut t);
    interrupted(&mut t, 40, 4);
}

#[test]
fn an_interrupt_reaches_a_tmux_flood_while_the_link_stalls() {
    if isolation::isolated() { return; }
    let mut t = Tmux::start("new-session");
    ack(&mut t);
    t.until(&|t| t.trees.get(&3).is_some_and(|t| t.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty())));
    let pane = t.trees[&3].sessions[0].windows[0].panes[0].id;
    t.pty(30, commands::PtyOpen::ID, api::PtyOpenParams { object: 6, pane, grid: None, above: None }.encoded());
    t.until(&|t| t.results.contains_key(&30) && !text(t, 6).trim().is_empty());
    interrupted(&mut t, 40, 6);
}

/// herdr panes are left alone by the mode (herdr cannot pause a program; it keeps one frame per slow client): the
/// interrupt goes through herdr's own input path while its frames wait.
#[test]
fn an_interrupt_reaches_a_herdr_flood_while_the_link_stalls() {
    if isolation::isolated() { return; }
    let found = std::env::var("PATH").unwrap_or_default();
    let source = isolation::tool("herdr");
    // Unix socket paths must fit sun_path: the server's socket below the run's short folder for them.
    let short = isolation::sockets();
    let runtime = short.join(format!("dispatch-window-{}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&runtime).unwrap();
    let socket = runtime.join("herdr.sock");
    let socket_text = socket.to_str().unwrap().to_owned();
    // As a normal install has it (and `started` in mux.local.test.rs): an executable named herdr, not a symlink to a
    // versioned file. The server's executable is what the helper checks the server against (native/herdr/endpoint.rs:
    // named herdr, or the binary it found); a versioned name is a different program to it, the endpoint refused.
    let bin = runtime.join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::copy(&source, bin.join("herdr")).unwrap();
    let path = std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&found))).unwrap().into_string().unwrap();
    let mut t = Tmux::launch(&[("HERDR_SOCKET_PATH", &socket_text), ("SHELL", "/bin/bash"), ("PATH", &path)]);
    t.child.server = Some((path.clone(), socket.clone()));
    let home = t.child.root.join("h");
    std::fs::write(home.join(".bash_profile"), format!("export PATH='{}'\n", path.replace('\'', "'\\''"))).unwrap();
    std::fs::create_dir_all(home.join(".config/herdr")).unwrap();
    std::fs::write(home.join(".config/herdr/config.toml"), "onboarding = false\n[update]\nversion_check = false\nmanifest_check = false\n").unwrap();
    // The harness claims tmux; herdr is claimed too, so the herdr typed below is the helper's client (mux.launch.test.rs).
    t.send(5, commands::MuxClaim::ID, api::MuxClaimParams { kind: api::MuxKind::HERDR, enabled: true, close_launching: false }.encoded());
    t.until(&|t| t.results.contains_key(&5));
    assert_eq!(t.results.get(&5), Some(&Outcome::Ok(Vec::new())));
    ack(&mut t);
    let session = t.trees[&2].sessions[0].id;
    t.send(6, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
    t.until(&|t| matches!(t.results.get(&6), Some(Outcome::Ok(_))));
    let Some(Outcome::Ok(bytes)) = t.results.get(&6) else { panic!("the shell pane: {:?}", t.results.get(&6)) };
    let shell = commands::MuxCreate::read_result(bytes).unwrap().pane;
    t.pty(7, commands::PtyOpen::ID, api::PtyOpenParams { object: 4, pane: shell, grid: None, above: None }.encoded());
    t.until(&|t| t.results.contains_key(&7) && !text(t, 4).trim().is_empty());
    t.pty(8, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"herdr\n".to_vec() }.encoded());
    t.until(&|t| t.client(shell).is_some());
    let backend = t.client(shell).unwrap_or_else(|| panic!("the pane's herdr client: {}", text(&t, 4)));
    t.send(9, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 3, key: MuxKey::Backend(api::MuxKeyBackend { id: backend }) }.encoded());
    t.until(&|t| t.trees.get(&3).is_some_and(|t| t.sessions.iter().flat_map(|s| &s.windows).any(|w| !w.panes.is_empty())));
    let pane = t.trees[&3].sessions[0].windows[0].panes[0].id;
    t.pty(30, commands::PtyOpen::ID, api::PtyOpenParams { object: 6, pane, grid: None, above: None }.encoded());
    t.until(&|t| t.results.contains_key(&30) && !text(t, 6).trim().is_empty());
    assert_eq!(t.results.get(&30), Some(&Outcome::Ok(Vec::new())));
    interrupted(&mut t, 40, 6);
    let _ = std::fs::remove_dir_all(&runtime);
}
