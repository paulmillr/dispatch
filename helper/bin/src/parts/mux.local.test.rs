//! The mux part end to end: `dispatch-helper local` as its own process (its parts, parts.rs `all`; the panes of its
//! own ptys start with its startup, startup.rs), the app here on its standard streams.
use dispatch_helper::surface::envelopes;
use messages::api::{self, Call, Envelope, EnvelopeCall, MuxKey, Outcome, commands, notify};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// herdr's own `api snapshot`, read by the mux oracle's independent reader (what that reader's module gives it).
#[path = "../../../multiplexers/oracle/src/native/herdr/snapshot.rs"]
#[allow(dead_code)]
mod snapshot;
/// Ordering on a pane a control client reads (kept apart: this file is over the size limit).
#[path = "mux.order.test.rs"]
mod order;
/// A terminal's agent under a revoked backend (kept apart: this file is over the size limit).
#[path = "mux.revoke.test.rs"]
mod revoke;
#[cfg(target_os = "linux")]
#[path = "mux.bound.test.rs"]
mod bound;
use json::Json;
#[path = "mux.ended.test.rs"]
mod ended;
#[path = "mux.cancel.test.rs"]
mod cancel;
/// A view's history pushed to the app (kept apart: this file is over the size limit).
#[path = "mux.history.test.rs"]
mod history;
/// A multiplexer's own command (kept apart: this file is over the size limit).
#[path = "mux.command.test.rs"]
mod command;
/// A command on a node that ended (kept apart: this file is over the size limit).
#[path = "mux.expired.test.rs"]
mod expired;
/// A tmux client detached on purpose (kept apart: this file is over the size limit).
#[path = "mux.detached.test.rs"]
mod detached;
/// A pane killed during its screen capture (kept apart: this file is over the size limit).
#[path = "mux.killed.test.rs"]
mod killed;
/// The app's integration under the shells the helper creates (kept apart: this file is over the size limit).
#[path = "mux.environment.test.rs"]
mod environment;
/// A typed herdr against the helper's claims (kept apart: this file is over the size limit).
#[path = "mux.launch.test.rs"]
mod launch;
/// Slow connection mode under a stalled link (kept apart: this file is over the size limit).
#[path = "mux.window.test.rs"]
mod window;
#[derive(Debug)]
struct Error { _message: String }
fn error(message: impl Into<String>) -> Error { Error { _message: message.into() } }
type Grid = (u16, u16);
fn boolean(value: &Json) -> Option<bool> { if let Json::Bool(value) = value { Some(*value) } else { None } }
fn number(value: &Json) -> Option<f64> { match value { Json::Number(value) => Some(*value as f64), Json::Decimal(value) => value.parse().ok(), _ => None } }

struct Running {
    process: std::process::Child,
    root: std::path::PathBuf,
    runtime: std::path::PathBuf,
    server: Option<(String, std::path::PathBuf)>,
}
impl std::ops::Deref for Running {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target { &self.process }
}
impl std::ops::DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.process }
}
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        if let Some((path, socket)) = &self.server {
            let _ = Command::new("herdr").args(["server", "stop"]).env_clear().env("HOME", self.root.join("h"))
                .env("PATH", path).env("HERDR_SOCKET_PATH", socket).output();
        }
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir_all(&self.runtime);
    }
}

/// codex typed in a pane of the helper's own (mux.create running `codex`) starts through the helper (`dispatch-helper
/// launch codex`), which binds it to that pane: the pane's chat appears in the tree the app gets. Runs the pinned codex.
#[test]
fn codex_started_in_a_pane_binds_to_it() {
    if isolation::isolated() { return; }
    started("codex", false, "/bin/bash", false, None);
}

#[test]
fn plain_shells_bind_typed_programs() {
    if isolation::isolated() { return; }
    for shell in ["/bin/bash", "/bin/zsh", "/usr/bin/fish", "/opt/homebrew/bin/fish"].into_iter().filter(|shell| std::path::Path::new(shell).exists()) {
        started("codex", false, shell, true, None);
    }
}

/// A multiplexer typed in a native pane is listed and named by that pane's client. The app opens that backend's
/// tree and gets its sessions; it needs no knowledge of which program made it.
#[test]
fn multiplexer_started_in_a_pane_is_its_client() {
    if isolation::isolated() { return; }
    for shell in ["/bin/bash", "/bin/zsh", "/usr/bin/fish", "/opt/homebrew/bin/fish"].into_iter().filter(|shell| std::path::Path::new(shell).exists()) {
        // Claimed: a herdr the claims leave off runs itself, never the pane's client (mux.launch.test.rs).
        for close in [Some(false), Some(true)] { started("herdr", true, shell, true, close); }
    }
}

fn started(program: &str, client: bool, shell: &str, typed: bool, close: Option<bool>) {
    // Parallel tests and successive shells each own their home, startup files and server socket.
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Unix socket paths must fit sun_path even when the caller's TMPDIR is deep: the server socket, and the helper's
    // own below HOME (its run folder), are below the run's short folder for them.
    let short = isolation::sockets();
    let root = short.join(format!("m{}-{n}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("h")).unwrap();
    let runtime = short.join(format!("dispatch-mux-{}-{n}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&runtime).unwrap();
    let socket = runtime.join("herdr.sock");
    // The program typed: the pinned herdr or codex (isolation::tool), first on PATH, never whichever the host has. Without
    // it no pane binds, which only shows as a wait run out.
    let source = isolation::tool(program);
    let mut path = std::env::join_paths(std::iter::once(source.parent().unwrap().to_owned()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())))
        .unwrap().into_string().unwrap();
    if client {
        // Match a normal install: the server's executable is named herdr, not a versioned symlink target.
        let bin = runtime.join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::copy(source, bin.join(program)).unwrap();
        path = std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&path))).unwrap().into_string().unwrap();
    }
    // A login shell may replace its inherited PATH. This test home's login profile makes its test programs available.
    // An initialized zsh home skips its new-user wizard, so terminal input goes to a command-ready shell.
    for profile in [".bash_profile", ".zshrc"] {
        std::fs::write(root.join("h").join(profile), format!("export PATH='{}'\n", path.replace('\'', "'\\''"))).unwrap();
    }
    // A live local fixture must not check for updates over the network.
    let config = root.join("h/.config/herdr");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "onboarding = false\n[update]\nversion_check = false\nmanifest_check = false\n").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
    command.arg("local")
        .current_dir(&root)
        .env_clear()
        .env("HOME", root.join("h"))
        .env("PATH", &path)
        .env("SHELL", shell)
        .env("TERM", "xterm-256color")
        .env("TMPDIR", &root)
        .env("HERDR_SOCKET_PATH", &socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    #[cfg(feature = "capture")]
    if let Some(directory) = std::env::var_os("DISPATCH_MUX_CAPTURES") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        command.env("DISPATCH_CAPTURE", directory.join(format!("{program}-{}-{n}.rpl.zst", std::process::id())));
    }
    let mut child = Running { process: command.spawn().unwrap(), root: root.clone(), runtime: runtime.clone(), server: client.then(|| (path.clone(), socket.clone())) };
    // Startup files an earlier helper with this pid left in the shared account folder (pid-named folders are reused):
    // a new helper's panes start in its own run folder, never in another run's files.
    let stale = root.join("h/.dispatch/run").join(child.id().to_string()).join("startup/0");
    let (_, files) = dispatch_helper::startup::prepare(std::path::Path::new(shell), &root.join("h"), &stale, std::path::Path::new(env!("CARGO_BIN_EXE_dispatch-helper")),
        None, Some(&dispatch_helper::startup::Integration::typed(&[])), None, &|_| None, &|_| false);
    for (name, bytes) in files {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(stale.join(&name).parent().unwrap()).unwrap();
        std::fs::write(stale.join(name), bytes).unwrap();
    }
    let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (mux, pty) = (commands::MuxOpen::PART, commands::PtyOpen::PART);
    let mut send = |call: u64, part: u16, command: u16, params: Vec<u8>| {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Call(EnvelopeCall { route: 0, call, part, command, params }).write(out));
        to.write_all(&bytes).unwrap();
    };
    // The newest tree (object 2), the backends (object 1) and the results, until `done` takes them (30 s at most).
    let (mut buffer, mut trees, mut backends, mut results, mut states) = (Vec::new(), BTreeMap::new(), None, BTreeMap::new(), BTreeMap::<u32, api::PtyState>::new());
    let mut until = |done: &dyn Fn(&BTreeMap<u32, api::MuxTree>, &Option<api::MuxBackends>, &BTreeMap<u64, Outcome>, &BTreeMap<u32, api::PtyState>) -> bool| {
        let start = Instant::now();
        for _ in 0.. {
            if done(&trees, &backends, &results, &states) || start.elapsed() > Duration::from_secs(30) {
                break;
            }
            if !dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 {
                continue;
            }
            let mut chunk = vec![0; 1 << 16];
            let n = from.read(&mut chunk).unwrap();
            assert!(n > 0, "the helper ended");
            buffer.extend_from_slice(&chunk[..n]);
            for envelope in envelopes(&mut buffer).unwrap() {
                match envelope {
                    Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
                        Some(api::Notify::Mux(notify::Mux::Backends(v))) => backends = Some(v.backends),
                        Some(api::Notify::Mux(notify::Mux::Tree(v))) => drop(trees.insert(v.object, v.tree)),
                        Some(api::Notify::Pty(notify::Pty::State(v))) => match v.state {
                            Some(state) => drop(states.insert(v.object, state)),
                            None => drop(states.remove(&v.object)),
                        },
                        _ => {}
                    },
                    Envelope::Result(r) => drop(results.insert(r.call, r.outcome)),
                    _ => {}
                }
            }
        }
        (trees.clone(), backends.clone(), results.clone(), states.clone())
    };
    send(1, mux, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded());
    let native = |b: &Option<api::MuxBackends>| b.as_ref().and_then(|b| b.backends.iter().find(|b| b.default).map(|b| b.id));
    let (_, got, _, _) = until(&|_, b, _, _| native(b).is_some());
    if let Some(close) = close {
        send(11, mux, commands::MuxClaim::ID, api::MuxClaimParams { kind: if client { api::MuxKind::HERDR } else { api::MuxKind::NATIVE }, enabled: true, close_launching: close }.encoded());
        let (_, _, claim, _) = until(&|_, _, r, _| r.contains_key(&11));
        assert_eq!(claim.get(&11), Some(&Outcome::Ok(Vec::new())));
    }
    send(2, mux, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(api::MuxKeyBackend { id: native(&got).expect("the native backend") }) }.encoded());
    let (trees, _, _, _) = until(&|t, _, _, _| t.get(&2).is_some_and(|t| !t.sessions.is_empty()));
    let session = trees[&2].sessions[0].id;
    send(8, mux, commands::MuxFocus::ID, api::MuxFocusParams { pane: Some(session) }.encoded());
    let (_, _, focus, _) = until(&|_, _, r, _| r.contains_key(&8));
    assert_eq!(focus.get(&8), Some(&Outcome::Ok(Vec::new())), "a container focus is resolved by the registered helper");
    send(3, mux, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: (!typed).then(|| program.into()), wait: false, login: None, detached: false, environment: None }.encoded());
    let pane = |t: &BTreeMap<u32, api::MuxTree>, r: &BTreeMap<u64, Outcome>| {
        let Some(Outcome::Ok(bytes)) = r.get(&3) else { return None };
        let created = commands::MuxCreate::read_result(bytes)?;
        t.get(&2)?.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find(|p| p.id == created.pane).cloned()
    };
    let mut initial = None;
    if typed {
        let (trees, _, results, _) = until(&|t, _, r, _| pane(t, r).is_some());
        let pane = pane(&trees, &results).expect("the shell pane");
        let mut value = pane.clone();
        value.id = 0;
        value.directory = None;
        value.alerts.activity = false;
        value.foreground.clear();
        value.busy = None;
        initial = Some(value);
        send(6, pty, commands::PtyOpen::ID, api::PtyOpenParams { object: 4, pane: pane.id, grid: None, above: None }.encoded());
        until(&|_, _, r, states| r.contains_key(&6) && states.get(&4).is_some_and(|s| s.lines.iter().any(|l| !l.text.is_empty())));
        send(7, pty, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: format!("{program}\n").into_bytes() }.encoded());
    }
    let (trees, backends, results, _) = until(&|t, _, r, _| pane(t, r).is_some_and(|p| if client { p.client.is_some() } else { p.chat.is_some() }));
    let bound = pane(&trees, &results).map(|p| if client { p.client.is_some() } else { p.chat.is_some() });
    let mut released = None;
    let nested = if client {
        if let Some((id, source)) = pane(&trees, &results).and_then(|p| p.client.map(|c| (c.backend, p.id))) {
            assert!(backends.unwrap().backends.iter().any(|b| b.id == id), "the pane names a listed backend");
            send(5, mux, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 3, key: MuxKey::Backend(api::MuxKeyBackend { id }) }.encoded());
            let (trees, _, _, _) = until(&|t, _, _, _| t.get(&3).is_some_and(|t| !t.sessions.is_empty()));
            let result = trees.get(&3).map(|t| !t.sessions.is_empty());
            let snapshot = || {
                let output = Command::new("herdr").args(["api", "snapshot"]).env_clear()
                    .env("HOME", root.join("h")).env("PATH", &path).env("HERDR_SOCKET_PATH", &socket).output().unwrap();
                assert!(output.status.success());
                let json = Json::parse(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
                snapshot::Snapshot::read(json.get("result").unwrap().get("snapshot").unwrap()).unwrap()
            };
            let native = snapshot();
            let split = Command::new("herdr").args(["pane", "split", "--direction", "right", "--ratio", "0.5", "--no-focus", "--pane", &native.panes[0].key])
                .env_clear().env("HOME", root.join("h")).env("PATH", &path).env("HERDR_SOCKET_PATH", &socket).output().unwrap();
            assert!(split.status.success(), "{}", String::from_utf8_lossy(&split.stderr));
            let (trees, _, _, _) = until(&|t, _, _, _| t.get(&3).is_some_and(|t| t.sessions[0].windows[0].panes.len() == 2));
            let native = snapshot();
            let mut expected = native.layouts[0].clone();
            let geometry = |view: &snapshot::View, window: &api::MuxWindow| {
                let rect = |rect: &snapshot::Rect, cell, divider| api::MuxLayout {
                    x: rect.x as u16, y: rect.y as u16, cols: rect.width as u16, rows: rect.height as u16, cell, divider,
                };
                let children = view.panes.iter().map(|(key, bounds)| {
                    let terminal = &native.panes.iter().find(|pane| &pane.key == key).unwrap().terminal;
                    let pane = window.panes.iter().find(|pane| pane.target.as_ref().is_some_and(|target| target == key || target == terminal)).unwrap();
                    rect(bounds, api::MuxCell::Pane(api::MuxCellPane { id: pane.id }), None)
                }).collect();
                rect(&view.area, api::MuxCell::Split(api::MuxCellSplit { axis: api::MuxAxis::COLUMNS, children }), window.layout.as_ref().unwrap().divider)
            };
            let window = &trees[&3].sessions[0].windows[0];
            assert_eq!((&window.layout, &window.visible), (&Some(geometry(&expected, window)), &Some(geometry(&expected, window))));
            let first = (expected.area.width * 0.25).round();
            expected.panes[0].1.width = first;
            expected.panes[1].1.x = expected.area.x + first;
            expected.panes[1].1.width = expected.area.width - first;
            expected.splits.as_mut().unwrap()[0].ratio = 0.25;
            send(14, mux, commands::MuxResizeSplit::ID, api::MuxResizeSplitParams { window: window.id, divider: window.layout.as_ref().unwrap().divider.unwrap(), ratio: 0.25 }.encoded());
            let (_, _, results, _) = until(&|_, _, r, _| r.contains_key(&14));
            assert_eq!(results.get(&14), Some(&Outcome::Ok(Vec::new())), "a native divider needs no terminal attachment");
            assert_eq!(snapshot().layouts[0], expected);
            let (trees, _, _, _) = until(&|t, _, _, _| t.get(&3).is_some_and(|t| t.sessions[0].windows[0].layout.as_ref() == Some(&geometry(&expected, &t.sessions[0].windows[0]))));
            let window = &trees[&3].sessions[0].windows[0];
            assert_eq!((&window.layout, &window.visible), (&Some(geometry(&expected, window)), &Some(geometry(&expected, window))));
            let terminal = window.panes[0].id;
            send(15, pty, commands::PtyOpen::ID, api::PtyOpenParams { object: 6, pane: terminal, grid: None, above: None }.encoded());
            let (_, _, results, _) = until(&|_, _, r, states| r.contains_key(&15) && states.get(&6).is_some_and(|s| s.lines.iter().any(|l| !l.text.is_empty())));
            assert_eq!(results.get(&15), Some(&Outcome::Ok(Vec::new())));
            send(16, mux, commands::MuxResize::ID, api::MuxResizeParams { node: terminal, cols: 146, rows: 44 }.encoded());
            let (trees, _, results, _) = until(&|t, _, r, _| r.contains_key(&16) && t.get(&3).is_some_and(|t|
                t.sessions[0].windows[0].panes.iter().any(|p| p.id == terminal && (p.cols, p.rows) == (146, 44))));
            assert_eq!(results.get(&16), Some(&Outcome::Ok(Vec::new())));
            let window = &trees[&3].sessions[0].windows[0];
            assert_eq!((&window.layout, &window.visible), (&Some(geometry(&expected, window)), &Some(geometry(&expected, window))), "controller sizes leave saved geometry unchanged");
            assert_eq!(snapshot().layouts[0], expected);
            // Identified once, a herdr pane is still observed every sample: a program started in it now is its
            // foreground, and gone again once it ends (the agent observation a later agent needs).
            let foreground = |t: &BTreeMap<u32, api::MuxTree>| t.get(&3).and_then(|t| t.sessions[0].windows[0].panes.iter().find(|p| p.id == terminal))
                .map(|p| p.foreground.iter().map(|program| program.name.clone()).collect::<Vec<_>>());
            send(18, pty, commands::PtySend::ID, api::PtySendParams { object: 6, bytes: b"sleep 30\n".to_vec() }.encoded());
            let (trees, _, _, _) = until(&|t, _, _, _| foreground(t).is_some_and(|names| names.iter().any(|name| name == "sleep")));
            assert!(foreground(&trees).is_some_and(|names| names.iter().any(|name| name == "sleep")), "the program started after identification: {:?}", foreground(&trees));
            send(19, pty, commands::PtySend::ID, api::PtySendParams { object: 6, bytes: vec![3] }.encoded());
            let (trees, _, _, _) = until(&|t, _, _, _| foreground(t).is_some_and(|names| !names.iter().any(|name| name == "sleep")));
            assert!(foreground(&trees).is_some_and(|names| !names.iter().any(|name| name == "sleep")), "ended: {:?}", foreground(&trees));
            send(17, pty, commands::PtyClose::ID, api::PtyCloseParams { object: 6 }.encoded());
            until(&|_, _, r, _| r.contains_key(&17));
            // A detached workspace or tab is reopened as upstream's backend observation did: its native layout and
            // server selection stay intact, and the retained node becomes visible again without new terminals.
            let retained = trees[&3].clone();
            for (at, node) in [retained.sessions[0].windows[0].id, retained.sessions[0].id].into_iter().enumerate() {
                let before = snapshot();
                let call = 20 + at as u64 * 5;
                send(call, mux, commands::MuxDetach::ID, api::MuxDetachParams { node, detached: true }.encoded());
                let (_, _, results, _) = until(&|_, _, r, _| r.contains_key(&call));
                assert_eq!(results.get(&call), Some(&Outcome::Ok(Vec::new())));
                send(call + 1, mux, commands::MuxDetach::ID, api::MuxDetachParams { node, detached: false }.encoded());
                let (trees, _, results, _) = until(&|_, _, r, _| r.contains_key(&(call + 1)));
                assert_eq!(results.get(&(call + 1)), Some(&Outcome::Ok(Vec::new())));
                let restored = &trees[&3].sessions[0];
                assert_eq!((restored.id, restored.detached, restored.windows[0].id, restored.windows[0].detached),
                    (retained.sessions[0].id, false, retained.sessions[0].windows[0].id, false));
                assert_eq!(snapshot(), before);
                send(call + 2, pty, commands::PtyOpen::ID, api::PtyOpenParams { object: 6, pane: terminal, grid: None, above: None }.encoded());
                let (_, _, results, _) = until(&|_, _, r, _| r.contains_key(&(call + 2)));
                assert_eq!(results.get(&(call + 2)), Some(&Outcome::Ok(Vec::new())), "the restored terminal's view opens again");
                let marker = format!("RESTORED_{at}");
                send(call + 3, pty, commands::PtySend::ID, api::PtySendParams { object: 6, bytes: format!("printf '%s\\n' {marker}\n").into_bytes() }.encoded());
                let shown = |s: &BTreeMap<u32, api::PtyState>| s.get(&6).is_some_and(|s| s.lines.iter().any(|line| line.text.trim_ascii_end() == marker.as_bytes()));
                let (_, _, results, states) = until(&|_, _, r, s| r.contains_key(&(call + 3)) && shown(s));
                assert_eq!((results.get(&(call + 3)), shown(&states)), (Some(&Outcome::Ok(Vec::new())), true), "typing reaches the restored terminal");
                send(call + 4, pty, commands::PtyClose::ID, api::PtyCloseParams { object: 6 }.encoded());
                until(&|_, _, r, _| r.contains_key(&(call + 4)));
            }
            // As the app does once it has the backend's topology (HelperWorkspace release): it releases the launcher,
            // whose herdr client ends; the pane is no client any more, its backend goes on.
            let client_of = |t: &BTreeMap<u32, api::MuxTree>, r: &BTreeMap<u64, Outcome>| pane(t, r).and_then(|p| p.client.map(|c| c.backend));
            let kept = |t: &BTreeMap<u32, api::MuxTree>, b: &Option<api::MuxBackends>| t.get(&3).is_some_and(|t| !t.sessions.is_empty())
                && b.as_ref().is_some_and(|b| b.backends.iter().any(|b| b.id == id));
            send(40, mux, commands::MuxRelease::ID, api::MuxReleaseParams { kind: api::MuxKind::HERDR, origin: source }.encoded());
            let (trees, _, results, _) = until(&|t, _, r, _| r.contains_key(&40) && client_of(t, r).is_none());
            assert_eq!((results.get(&40), client_of(&trees, &results)), (Some(&Outcome::Ok(Vec::new())), None), "a released launcher is no client");
            let gone = |t: &BTreeMap<u32, api::MuxTree>| t.get(&2).is_some_and(|t| t.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).all(|p| p.id != source));
            if close == Some(true) {
                // Closing launchers on: the app then ends the launching pane (HelperWorkspace close, policy terminate).
                send(41, mux, commands::MuxKill::ID, api::MuxKillParams { node: source }.encoded());
                let (trees, backends, results, _) = until(&|t, b, r, _| r.contains_key(&41) && gone(t) && kept(t, b));
                assert_eq!(results.get(&41), Some(&Outcome::Ok(Vec::new())));
                assert!(gone(&trees), "the app's kill retires the launching pane after release");
                assert!(kept(&trees, &backends), "the independent backend survives its launcher");
            } else {
                // The retained pane is its shell again; command echo is not a whole marker line. Typed again, herdr is
                // the pane's client of the same backend until the app releases it again.
                for (call, again, marker) in [(12, false, "RELEASED"), (13, true, "RELEASED_AGAIN")] {
                    if again {
                        send(call + 30, pty, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: format!("{program}\n").into_bytes() }.encoded());
                        let (trees, _, results, _) = until(&|t, _, r, _| client_of(t, r) == Some(id));
                        assert_eq!(client_of(&trees, &results), Some(id), "a herdr typed again is the pane's client of the same backend");
                        send(call + 40, mux, commands::MuxRelease::ID, api::MuxReleaseParams { kind: api::MuxKind::HERDR, origin: source }.encoded());
                        let (trees, _, results, _) = until(&|t, _, r, _| r.contains_key(&(call + 40)) && client_of(t, r).is_none());
                        assert_eq!((results.get(&(call + 40)), client_of(&trees, &results)), (Some(&Outcome::Ok(Vec::new())), None));
                    }
                    send(call, pty, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: format!("printf '%s\\n' {marker}\n").into_bytes() }.encoded());
                    let shown = |s: &BTreeMap<u32, api::PtyState>| s.get(&4).is_some_and(|s| s.lines.iter().any(|l| l.text.trim_ascii_end() == marker.as_bytes()));
                    let (trees, backends, results, state) = until(&|t, b, r, s| shown(s) && client_of(t, r).is_none() && kept(t, b));
                    released = Some(released.unwrap_or(true) && shown(&state) && client_of(&trees, &results).is_none() && kept(&trees, &backends));
                }
            }
            result
        } else { Some(false) }
    } else { None };
    if !client && let Some(p) = pane(&trees, &results) {
        send(9, mux, commands::MuxDismiss::ID, api::MuxDismissParams { node: p.id, force: false, check: true }.encoded());
        let (_, _, checked, _) = until(&|_, _, r, _| r.contains_key(&9));
        let checked = checked.get(&9).and_then(|o| match o { Outcome::Ok(b) => commands::MuxDismiss::read_result(b), _ => None });
        assert_eq!(checked, Some(api::MuxDismissed { closed: false, confirmation: true, detached: false }));
        send(10, mux, commands::MuxDismiss::ID, api::MuxDismissParams { node: p.id, force: true, check: false }.encoded());
        let (_, _, closed, _) = until(&|_, _, r, _| r.contains_key(&10));
        let closed = closed.get(&10).and_then(|o| match o { Outcome::Ok(b) => commands::MuxDismiss::read_result(b), _ => None });
        assert_eq!(closed, Some(api::MuxDismissed { closed: true, confirmation: false, detached: false }));
    }
    // A persistent server outlives the helper; end only the one on this test's private socket.
    let stopped = client.then(|| Command::new("herdr").args(["server", "stop"]).env_clear()
        .env("HOME", root.join("h")).env("PATH", &path)
        .env("HERDR_SOCKET_PATH", &socket).output().unwrap());
    child.server = None;
    // EOF lets a successful helper finish its captures. The guard still kills it on panic or a stalled teardown.
    drop(send);
    drop(until);
    drop(to);
    let stopped_at = Instant::now();
    for _ in 0.. {
        if child.try_wait().unwrap().is_some() { break; }
        if stopped_at.elapsed() > Duration::from_secs(5) { let _ = child.kill(); break; }
        if dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 {
            let _ = from.read(&mut [0; 65536]);
        }
    }
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&root);
    std::fs::remove_dir_all(runtime).unwrap();
    assert_eq!(bound, Some(true), "results {results:?}");
    assert_eq!(nested, client.then_some(true));
    assert_eq!(released, (client && close != Some(true)).then_some(true), "the retained launcher returns to its shell on every launch");
    assert!(stopped.is_none_or(|s| s.status.success()), "the test's herdr server stopped");
    assert_eq!(initial, typed.then(|| api::MuxPane {
        id: 0, title: shell.into(), directory: None, cols: 80, rows: 24,
        alerts: api::MuxAlerts { activity: false, bell: false, attention: false, unknown: 0 },
        agent: None, chat: None, activity: None, detached: false, client: None, target: Some("native/2".into()), ssh: None, hidden: false,
        foreground: Vec::new(), busy: None, chat_process: None,
    }), "the native child is the shell itself");
}


/// `dispatch-helper local` with a tmux server of its own, the app on its standard streams: the pane of the native backend
/// runs `tmux -CC` (as typed in a terminal), and the helper and that tmux live in the test's own HOME and TMUX_TMPDIR, so
/// only the test's server can be found (never the host's). Needs tmux.
struct Tmux {
    child: Running,
    to: std::process::ChildStdin,
    from: std::process::ChildStdout,
    buffer: Vec<u8>,
    trees: BTreeMap<u32, api::MuxTree>,
    trees_seen: BTreeMap<u32, Vec<api::MuxTree>>,
    backends: Option<api::MuxBackends>,
    results: BTreeMap<u64, Outcome>,
    /// The objects the helper said are gone, with the tree each one showed then.
    gone: BTreeMap<u32, Option<api::MuxTree>>,
    /// Each pty view's newest state (none once its terminal ended).
    views: BTreeMap<u32, Option<api::PtyState>>,
    /// History the helper pushed per object (pty.history notifications), in the order it came; whether a state of that
    /// object had come before it.
    histories: BTreeMap<u32, Vec<(bool, api::PtyHistory)>>,
    /// The tmux backend (object 3's).
    backend: u16,
    /// The newest chat list (a chat.open of the list).
    chats: Option<api::ChatList>,
    listings: BTreeMap<u32, api::ChatListing>,
    records: BTreeMap<u32, api::ChatRecords>,
    /// A remote helper's: the bytes read from it, said back as a parent helper's heartbeat (ssh.received) so its paced
    /// link keeps sending (surface.rs `Paced`: past its floor without one only keystrokes go).
    heard: Option<u64>,
    /// Every byte read from it so far: what a heartbeat says once the link is paced.
    taken: u64,
}

impl Tmux {
    fn command(root: &std::path::Path, program: &str) -> Command {
        let mut command = Command::new(program);
        command.env_clear().env("HOME", root.join("h")).env("PATH", std::env::var("PATH").unwrap_or_default()).env("TMUX_TMPDIR", root.join("x"));
        command
    }

    /// Started with a server running `start` (tmux arguments after `-CC`) in a pane of the native backend: object 2 is
    /// the native backend's tree, object 3 the tmux backend's.
    fn start(start: &str) -> Self {
        let mut tmux = Self::open(None);
        let session = tmux.trees[&2].sessions[0].id;
        // One program, as a Mac's explicit command runs it (`exec -l <command>`, native.rs prepare).
        let start = format!("tmux -f /dev/null -CC {start}");
        tmux.send(4, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: Some(start), wait: false, login: None, detached: false, environment: None }.encoded());
        let client = |t: &Self| t.trees.get(&2)?.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find_map(|p| p.client.as_ref().map(|c| c.backend));
        tmux.until(&|t| client(t).is_some());
        tmux.backend = client(&tmux).expect("the pane's tmux client");
        tmux.send(5, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 3, key: MuxKey::Backend(api::MuxKeyBackend { id: tmux.backend }) }.encoded());
        tmux
    }

    /// The helper with tmux claimed and the native backend's tree open as object 2 (calls 1-3), no tmux client yet. With
    /// a `grant` it is a remote helper (ssh.open's heartbeat), granted those capabilities first (call 0).
    fn open(grant: Option<&[&str]>) -> Self { Self::spawn(grant, &[]) }

    /// Opened as a local helper whose process also has `environment` (what the app sets on its helper,
    /// Dispatch/Helper/Helper.swift).
    fn launch(environment: &[(&str, &str)]) -> Self { Self::spawn(None, environment) }

    fn spawn(grant: Option<&[&str]>, environment: &[(&str, &str)]) -> Self {
        // The helper's run folder in this HOME holds sockets, as tmux's folder does: below the run's short folder for them.
        let root = isolation::sockets().join(format!("t{}", std::process::id()));
        // One a killed run left under this pid (DISPATCH_TEST_ROOT is shared by every run and checkout) is gone before this
        // run's first: no live process has this pid, and each test's own root goes with it (`Running`). Kept short: the
        // tests type commands that name it into an 80-column pane.
        static STALE: std::sync::Once = std::sync::Once::new();
        STALE.call_once(|| { let _ = std::fs::remove_dir_all(&root); });
        std::fs::create_dir_all(root.join("h")).unwrap();
        // The pane's login /bin/sh reads the system profile, whose PATH may hold another tmux than this test's server runs:
        // its own profile puts the test's PATH back, so the tmux typed in the pane is the server's.
        let path = std::env::var("PATH").unwrap_or_default();
        std::fs::write(root.join("h/.profile"), format!("export PATH='{}'\n", path.replace('\'', "'\\''"))).unwrap();
        std::fs::DirBuilder::new().mode(0o700).create(root.join("x")).unwrap();
        let mut command = Self::command(&root, env!("CARGO_BIN_EXE_dispatch-helper"));
        command.arg("local").current_dir(&root).env("SHELL", "/bin/sh").env("TERM", "xterm-256color").env("TMPDIR", &root)
            .envs(environment.iter().copied()).stdin(Stdio::piped()).stdout(Stdio::piped());
        if grant.is_some() { command.env(dispatch_helper::surface::HEARTBEAT, "1"); }
        let runtime = root.join("r");
        std::fs::create_dir(&runtime).unwrap();
        let mut child = Running { process: command.spawn().unwrap(), root, runtime, server: None };
        let (to, from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let mut tmux = Self { child, to, from, buffer: Vec::new(), trees: BTreeMap::new(), trees_seen: BTreeMap::new(), backends: None, results: BTreeMap::new(), gone: BTreeMap::new(), views: BTreeMap::new(), histories: BTreeMap::new(), backend: 0, chats: None, listings: BTreeMap::new(), records: BTreeMap::new(), heard: grant.map(|_| 0), taken: 0 };
        if let Some(grant) = grant { tmux.grant(0, grant); }
        tmux.send(1, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: MuxKey::Backends }.encoded());
        let native = |t: &Self| t.backends.as_ref().and_then(|b| b.backends.iter().find(|b| b.default).map(|b| b.id));
        tmux.until(&|t| native(t).is_some());
        tmux.send(2, commands::MuxClaim::ID, api::MuxClaimParams { kind: api::MuxKind::TMUX, enabled: true, close_launching: false }.encoded());
        let id = native(&tmux).expect("the native backend");
        tmux.send(3, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: MuxKey::Backend(api::MuxKeyBackend { id }) }.encoded());
        tmux.until(&|t| t.results.contains_key(&2) && t.trees.get(&2).is_some_and(|t| !t.sessions.is_empty()));
        tmux
    }

    /// The whole grant (permission.set, last one wins), answered.
    fn grant(&mut self, call: u64, capabilities: &[&str]) {
        let grant = api::PermissionGrant { capabilities: capabilities.iter().map(|c| c.to_string()).collect() };
        self.call(call, commands::PermissionSet::PART, commands::PermissionSet::ID, grant.encoded());
        self.until(&|t| t.results.contains_key(&call));
    }

    fn call(&mut self, call: u64, part: u16, command: u16, params: Vec<u8>) {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Call(EnvelopeCall { route: 0, call, part, command, params }).write(out));
        self.to.write_all(&bytes).unwrap();
    }

    fn send(&mut self, call: u64, command: u16, params: Vec<u8>) { self.call(call, commands::MuxOpen::PART, command, params) }

    /// Reads what the helper sends until `done` holds (30 s at most).
    fn until(&mut self, done: &dyn Fn(&Self) -> bool) {
        let start = Instant::now();
        for _ in 0.. {
            if done(self) || start.elapsed() > Duration::from_secs(30) { break; }
            if !dispatch_helper::io::wait(&[(self.from.as_raw_fd(), false)], Some(100))[0].0 { continue; }
            let mut chunk = vec![0; 1 << 16];
            let n = self.from.read(&mut chunk).unwrap();
            assert!(n > 0, "the helper ended");
            self.buffer.extend_from_slice(&chunk[..n]);
            self.taken += n as u64;
            if let Some(heard) = &mut self.heard {
                *heard = self.taken;
                let mut bytes = Vec::new();
                let beat = api::Notify::Ssh(notify::Ssh::Received(api::SshReceived { bytes: *heard }));
                let (part, notify) = beat.id();
                messages::wire::sized(&mut bytes, |out| Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify, data: beat.encoded() }).write(out));
                self.to.write_all(&bytes).unwrap();
            }
            for envelope in envelopes(&mut self.buffer).unwrap() {
                match envelope {
                    Envelope::Notify(n) => match api::Notify::read(n.part, n.notify, &n.data) {
                        Some(api::Notify::Mux(notify::Mux::Backends(v))) => self.backends = Some(v.backends),
                        Some(api::Notify::Mux(notify::Mux::Tree(v))) => { self.trees_seen.entry(v.object).or_default().push(v.tree.clone());self.trees.insert(v.object, v.tree); }
                        Some(api::Notify::Mux(notify::Mux::Gone(v))) => drop(self.gone.insert(v.object, self.trees.get(&v.object).cloned())),
                        Some(api::Notify::Pty(notify::Pty::State(v))) => drop(self.views.insert(v.object, v.state)),
                        Some(api::Notify::Chat(notify::Chat::List(v))) => self.chats = v.list,
                        Some(api::Notify::Chat(notify::Chat::Listing(v))) => { if let Some(value) = v.listing { self.listings.insert(v.object, value); } }
                        Some(api::Notify::Chat(notify::Chat::Records(v))) => { if let Some(value) = v.records { self.records.insert(v.object, value); } }
                        Some(api::Notify::Pty(notify::Pty::History(v))) => {
                            let after = self.views.contains_key(&v.object);
                            self.histories.entry(v.object).or_default().push((after, v.history));
                        }
                        _ => {}
                    },
                    Envelope::Result(r) => drop(self.results.insert(r.call, r.outcome)),
                    _ => {}
                }
            }
        }
    }

    fn shell(windows: usize, grant: Option<&[&str]>) -> (Self, u16) { Self::open(grant).serve(windows) }

    /// Opened with a server of its own (session `edge`, `windows` windows), not attached yet, and a shell pane of the
    /// native backend whose pty is object 4 (calls 6-7): where the user types the attach.
    fn serve(self, windows: usize) -> (Self, u16) {
        let mut tmux = self;
        let mut args = vec!["-f", "/dev/null", "new-session", "-d", "-s", "edge"];
        for _ in 1..windows { args.extend([";", "new-window", "-d"]); }
        let server = Self::command(&tmux.child.root, "tmux").args(&args).output().unwrap();
        assert!(server.status.success(), "{}", String::from_utf8_lossy(&server.stderr));
        let session = tmux.trees[&2].sessions[0].id;
        tmux.send(6, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
        tmux.until(&|t| matches!(t.results.get(&6), Some(Outcome::Ok(_))));
        let Some(Outcome::Ok(bytes)) = tmux.results.get(&6) else { unreachable!() };
        let pane = commands::MuxCreate::read_result(bytes).expect("the created pane").pane;
        tmux.pty(7, commands::PtyOpen::ID, api::PtyOpenParams { object: 4, pane, grid: None, above: None }.encoded());
        tmux.until(&|t| t.results.contains_key(&7));
        // Let the shell draw its first prompt before typing, so the echoed assignment ends that row.
        let first_prompt = |t: &Self| {
            let state = t.views.get(&4)?.as_ref()?;
            let row = usize::from(state.cursor.as_ref()?.y);
            matches!(state.lines.get(row)?.text.trim_ascii_end().last(), Some(b'$' | b'#')).then_some(row)
        };
        tmux.until(&|t| first_prompt(t).is_some());
        let next_row = first_prompt(&tmux).map_or(0, |row| row + 1);
        // A prompt with an escape sequence, as interactive shells draw theirs (colors, titles, marks): it is what ends a
        // control stream that was cut off without tmux's own end.
        tmux.pty(5, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"PS1=\"$(printf '\\033[m')$ \"\n".to_vec() }.encoded());
        // Ready for typing once that prompt shows, as a user waits for it: a line typed ahead of it is echoed before
        // the prompts, and the program's first output shares their row.
        tmux.until(&|t| t.views.get(&4).cloned().flatten().is_some_and(|s| s.lines.iter().skip(next_row).any(|l| l.text.trim_ascii_end() == b"$")));
        (tmux, pane)
    }

    fn pty(&mut self, call: u64, command: u16, params: Vec<u8>) { self.call(call, commands::PtyOpen::PART, command, params) }

    /// Types the attach of `edge` in the shell pane; its client's backend tree is opened as `object` (call `call` + 1).
    fn attach(&mut self, call: u64, pane: u16, object: u32) -> u16 {
        self.pty(call, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"tmux -f /dev/null -CC attach -t edge\n".to_vec() }.encoded());
        self.until(&|t| t.client(pane).is_some());
        let backend = self.client(pane).expect("the pane's client");
        self.send(call + 1, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object, key: MuxKey::Backend(api::MuxKeyBackend { id: backend }) }.encoded());
        backend
    }

    /// The backend whose client `pane` runs.
    fn client(&self, pane: u16) -> Option<u16> {
        self.trees.get(&2)?.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find(|p| p.id == pane)?.client.as_ref().map(|c| c.backend)
    }

    /// The server's control clients.
    fn controls(&self) -> usize {
        let output = Self::command(&self.child.root, "tmux").args(["list-clients", "-F", "#{client_control_mode}"]).output().unwrap();
        String::from_utf8(output.stdout).unwrap().lines().filter(|mode| *mode == "1").count()
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = Self::command(&self.child.root, "tmux").arg("kill-server").output();
    }
}

/// Upstream's tmux semantics on the new link (TmuxEdgeCase): a session's windows detached one by one each stay listed as
/// a window detached on its own (the tree's `detached`, in no session), and once nothing is shown the control client
/// ends: the server has none left. That clean end (%exit) leaves the backend available (its retained windows restore),
/// so its object is not gone. Needs tmux.
#[test]
fn tmux_windows_detached_one_by_one_stay_listed_and_end_the_control_client() {
    if isolation::isolated() { return; }
    let mut tmux = Tmux::start("new-session -s edge \\; new-window -d");
    tmux.until(&|t| t.trees.get(&3).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 2)));
    let windows = tmux.trees[&3].sessions[0].windows.clone();
    for (n, window) in windows.iter().enumerate() {
        let call = 6 + n as u64;
        tmux.send(call, commands::MuxDetach::ID, api::MuxDetachParams { node: window.id, detached: true }.encoded());
        tmux.until(&|t| t.results.contains_key(&call));
    }
    tmux.until(&|t| t.trees.get(&3).is_some_and(|t| t.sessions.is_empty() && t.detached.len() == 2) && t.controls() == 0);
    let shape = |w: &api::MuxWindow| (w.name.clone(), w.detached, w.panes.len());
    let detached = tmux.trees.get(&3).map(|t| (t.sessions.len(), t.detached.iter().map(shape).collect::<Vec<_>>()));
    let outcomes: Vec<_> = (6..8).map(|call| tmux.results.get(&call).cloned()).collect();
    assert_eq!((outcomes, detached, tmux.controls(), tmux.gone.contains_key(&3)),
        (vec![Some(Outcome::Ok(Vec::new())); 2], Some((0, windows.iter().map(|w| (w.name.clone(), true, 0)).collect())), 0, false));
}

/// mux.move of a node of another kind gives it a container of its own there, as the old app placed a window by its lone
/// pane (Workspace+Containers moveWindowToNewSpace: memberships.place workspace with the new space's name as label): a
/// pane put into its backend is a space of its own, which tmux names by its directory (the label is its fallback); a pane
/// put into its own session asks for a window of its own (place extract), which tmux refuses as upstream's did
/// ("unsupported": its split terminals stay in their window). Needs tmux.
#[test]
fn tmux_panes_moved_into_their_backend_get_a_space_of_their_own() {
    if isolation::isolated() { return; }
    let mut tmux = Tmux::start("new-session -s edge \\; new-window -d");
    tmux.until(&|t| t.trees.get(&3).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 2)));
    let session = tmux.trees[&3].sessions[0].clone();
    let pane = session.windows[1].panes[0].id;
    tmux.send(6, commands::MuxMove::ID, api::MuxMoveParams { node: pane, parent: tmux.backend, before: None, name: Some("moved".into()) }.encoded());
    let spaces = |t: &Tmux| t.trees.get(&3).map(|t| {
        let mut spaces: Vec<_> = t.sessions.iter().map(|s| (s.name.clone(), s.windows.iter().flat_map(|w| w.panes.iter().map(|p| p.id)).collect::<Vec<_>>())).collect();
        spaces.sort();
        spaces
    });
    tmux.until(&|t| t.results.contains_key(&6) && spaces(t).is_some_and(|s| s.len() == 2));
    let kept = session.windows[0].panes[0].id;
    tmux.send(7, commands::MuxMove::ID, api::MuxMoveParams { node: kept, parent: session.id, before: None, name: Some("extracted".into()) }.encoded());
    tmux.until(&|t| t.results.contains_key(&7));
    // The session's own space keeps its chosen name; the moved pane's follows its folder (0.1.9 c4b785bfd), the run's.
    let folder = tmux.child.root.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!((tmux.results.get(&6).cloned(), spaces(&tmux), tmux.results.get(&7).cloned()), (
        Some(Outcome::Ok(Vec::new())),
        Some(vec![(session.name.clone(), vec![kept]), (folder, vec![pane])]),
        Some(Outcome::Error("unsupported: Tmux keeps split terminals in their native window.".into())),
    ));
}

/// A divider of a tmux window moves where the app puts it (mux.resize_split), as the old app asked the engine
/// (layouts.resize: tmux's own split resize): the left pane takes that share of the window, as TmuxIntegrationTests'
/// divider reconciliation reads it from tmux. Needs tmux.
#[test]
fn tmux_dividers_move_to_the_asked_ratio() {
    if isolation::isolated() { return; }
    let mut tmux = Tmux::start("new-session -s edge \\; split-window -h -d");
    tmux.until(&|t| t.trees.get(&3).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.first().is_some_and(|w| w.panes.len() == 2))));
    let window = tmux.trees[&3].sessions[0].windows[0].id;
    let left = |t: &Tmux| -> Option<f64> {
        let output = Tmux::command(&t.child.root, "tmux").args(["list-panes", "-t", "edge", "-F", "#{pane_left} #{pane_width} #{window_width}"]).output().ok()?;
        let rows: Vec<Vec<f64>> = String::from_utf8(output.stdout).ok()?.lines().map(|l| l.split(' ').filter_map(|n| n.parse().ok()).collect()).collect();
        rows.iter().find(|r| r.first() == Some(&0.0) && r.len() == 3).map(|r| r[1] / (r[2] - 1.0))
    };
    for (call, ratio) in [(6, 0.6), (7, 0.7)] {
        tmux.send(call, commands::MuxResizeSplit::ID, api::MuxResizeSplitParams { window, divider: 0, ratio }.encoded());
    }
    tmux.until(&|t| t.results.contains_key(&7) && left(t).is_some_and(|l| (l - 0.7).abs() < 0.04));
    let share = left(&tmux).map(|l| (l * 10.0).round() / 10.0);
    assert_eq!((tmux.results.get(&6).cloned(), tmux.results.get(&7).cloned(), share), (Some(Outcome::Ok(Vec::new())), Some(Outcome::Ok(Vec::new())), Some(0.7)));
}

/// A tmux session whose last window closes ends its control client (%exit), typed in a shell pane: the backend's last
/// tree shows no session before its object is gone, as the old engine's last topology did (the app's TmuxIntegration
/// "closing the last window ends the session" removes the space from it). Needs tmux.
#[test]
fn tmux_a_session_that_ended_is_shown_before_its_backend_is_gone() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    Tmux::command(&tmux.child.root, "tmux").args(["kill-window", "-t", "edge:0"]).output().unwrap();
    tmux.until(&|t| t.gone.contains_key(&5));
    let last = tmux.gone.get(&5).cloned().flatten().map(|t| api::MuxTree { key: None, ..t });
    assert_eq!((last, tmux.client(pane)), (Some(api::MuxTree { active: None, sessions: Vec::new(), focus: None, detached: Vec::new(), key: None }), None));
}

/// A tmux control client that is cut off (killed: no %exit) is a lost client: its server still has the session, so
/// its backend ends at once and its object keeps the tree it showed (the app keeps those views offline), as the old
/// engine's subscription ended at the last control claim; the multiplexer's later emptied topology is not shown
/// (HostNativeIntegration testDisconnectDuringTmuxHostMoveReleasesSidebarLock). The object stays open: once a client
/// attaches the same server again, it shows that backend's tree again, newer than its gone (the app's spaces come back
/// online; TmuxIntegration testDisconnectDropsUnconfirmedTmuxNames). Needs tmux.
#[test]
fn a_tmux_client_cut_off_ends_its_backend_with_the_tree_it_showed() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    // What it showed: its sessions, windows and panes (their flags may still change before the end).
    let shape = |t: &api::MuxTree| t.sessions.iter().map(|s| (s.id, s.windows.iter().map(|w| (w.id, w.panes.iter().map(|p| p.id).collect::<Vec<_>>())).collect::<Vec<_>>())).collect::<Vec<_>>();
    let shown = shape(&tmux.trees[&5]);
    assert!(!shown.is_empty());
    let clients = Tmux::command(&tmux.child.root, "tmux").args(["list-clients", "-F", "#{client_control_mode} #{client_pid}"]).output().unwrap();
    let pid = String::from_utf8(clients.stdout).unwrap().lines().find_map(|l| l.strip_prefix("1 ").map(String::from)).expect("the control client");
    assert!(Command::new("kill").args(["-KILL", &pid]).status().unwrap().success());
    tmux.until(&|t| t.gone.contains_key(&5));
    let gone = (tmux.gone.get(&5).cloned().flatten().map(|t| shape(&t)), tmux.client(pane));
    tmux.trees.remove(&5);
    tmux.pty(10, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"tmux -f /dev/null -CC attach -t edge\n".to_vec() }.encoded());
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    let again = tmux.trees.get(&5).map(|t| shape(t));
    assert_eq!((gone, again), ((Some(shown.clone()), None), Some(shown)),
        "reattach outcome: {:?}; PTY output: {:?}; fresh backend id: {:?}",
        tmux.results.get(&10),
        tmux.views.get(&4).and_then(Option::as_ref).map(|state|
            state.lines.iter().map(|line| String::from_utf8_lossy(&line.text)).collect::<Vec<_>>()),
        tmux.client(pane));
}

/// A view of a tmux pane ends with its control client (its window detached, nothing shown: the client ends). Reopened on
/// that pane once a second attach restored the window, the view reads the pane live again and what is typed reaches it,
/// as upstream's renderer attached anew (TmuxEdgeCase NewTabAfterReattachingDetachedWindow and
/// RestoreDetachedTabAndSpaceKeepsExistingProcesses re-open their ended view object on the restored pane). Needs tmux.
#[test]
fn a_tmux_pane_view_reopened_after_its_client_ended_reads_the_pane_again() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    let first = tmux.attach(8, pane, 5);
    let shown = |t: &Tmux| t.trees.get(&5)?.sessions.iter().flat_map(|s| &s.windows).find(|w| !w.detached && !w.panes.is_empty()).cloned();
    tmux.until(&|t| shown(t).is_some());
    let window = shown(&tmux).expect("the attached window");
    tmux.pty(10, commands::PtyOpen::ID, api::PtyOpenParams { object: 9, pane: window.panes[0].id, grid: None, above: None }.encoded());
    tmux.until(&|t| t.views.get(&9).is_some_and(Option::is_some));
    tmux.send(11, commands::MuxDetach::ID, api::MuxDetachParams { node: window.id, detached: true }.encoded());
    tmux.until(&|t| t.results.contains_key(&11) && t.client(pane).is_none() && t.views.get(&9) == Some(&None));
    tmux.attach(12, pane, 6);
    tmux.until(&|t| t.client(pane) == Some(first) && t.trees.get(&5).is_some_and(|t| !t.detached.is_empty()));
    let detached = tmux.trees[&5].detached[0].id;
    tmux.send(14, commands::MuxDetach::ID, api::MuxDetachParams { node: detached, detached: false }.encoded());
    tmux.until(&|t| t.results.contains_key(&14) && shown(t).is_some());
    let again = shown(&tmux).expect("the restored window").panes[0].id;
    tmux.pty(15, commands::PtyOpen::ID, api::PtyOpenParams { object: 9, pane: again, grid: None, above: None }.encoded());
    tmux.pty(16, commands::PtySend::ID, api::PtySendParams { object: 9, bytes: b"echo REATTACHED-$((6*7))\n".to_vec() }.encoded());
    let read = |t: &Tmux| t.views.get(&9).cloned().flatten().is_some_and(|s| s.lines.iter().any(|l| l.text.windows(13).any(|w| w == b"REATTACHED-42")));
    tmux.until(&|t| t.results.contains_key(&16) && read(t));
    assert_eq!((tmux.results.get(&14).cloned(), tmux.results.get(&15).cloned(), tmux.results.get(&16).cloned(), read(&tmux)),
        (Some(Outcome::Ok(Vec::new())), Some(Outcome::Ok(Vec::new())), Some(Outcome::Ok(Vec::new())), true), "views {:?}", tmux.views.get(&9));
}

/// A session detached whole (its space, as the app's detachSpace does) ends the control client typed in a shell pane.
/// Typing the same attach in that pane again is a client of the same server and session: once its backend is opened,
/// the pane names the first backend again (the multiplexer continued it, as upstream's backends.open answered it), so
/// the app restores its detached space there (HelperWorkspace activate -> restore: mux.detach, detached false) and the
/// session shows with its windows (TmuxIntegration testSpaceNameWithSpecialCharactersSurvivesReattach). Needs tmux.
#[test]
fn a_tmux_session_detached_whole_is_its_first_backend_again_when_its_pane_attaches_it_again() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(2, None);
    let first = tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 2)));
    // By id: tmux's automatic-rename can retitle a window meanwhile (its starting command, then the shell).
    let windows: Vec<_> = tmux.trees[&5].sessions[0].windows.iter().map(|w| w.id).collect();
    let space = tmux.trees[&5].sessions[0].id;
    assert!(!tmux.trees[&5].sessions[0].detached);
    tmux.send(10, commands::MuxDetach::ID, api::MuxDetachParams { node: space, detached: true }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && t.client(pane).is_none() && t.controls() == 0);
    // The app opens the backend the pane's client names (HelperWorkspace activate).
    tmux.attach(11, pane, 6);
    tmux.until(&|t| t.client(pane) == Some(first));
    let again = tmux.client(pane);
    // The space as the first backend keeps it while detached (its retained view): what the app restores.
    let retained = tmux.trees[&5].sessions.iter().find(|s| s.detached).map(|s| s.id).expect("the detached session");
    tmux.send(13, commands::MuxDetach::ID, api::MuxDetachParams { node: retained, detached: false }.encoded());
    let shown = |t: &Tmux| t.trees.get(&5)?.sessions.iter().find(|s| !s.detached).map(|s| s.windows.iter().map(|w| w.id).collect::<Vec<_>>());
    tmux.until(&|t| t.results.contains_key(&13) && shown(t).is_some_and(|w| w.len() == 2));
    assert_eq!((tmux.results.get(&10).cloned(), again, tmux.results.get(&13).cloned(), shown(&tmux)),
        (Some(Outcome::Ok(Vec::new())), Some(first), Some(Outcome::Ok(Vec::new())), Some(windows)), "trees {:?}", tmux.trees);
}

/// The login's identity belongs to the child the native mux started, including while a job owns its foreground.
#[test]
fn native_child_identity_survives_foreground_jobs_and_ends_with_its_pane() {
    if isolation::isolated() { return; }
    let mut t = Tmux::open(None);
    let session = t.trees[&2].sessions[0].id;
    t.send(4, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: Some("/bin/sh".into()), wait: false, login: None, detached: false, environment: None }.encoded());
    t.until(&|t| t.results.contains_key(&4));
    let Some(Outcome::Ok(bytes)) = t.results.get(&4) else { panic!("create: {:?}", t.results.get(&4)) };
    let pane = commands::MuxCreate::read_result(bytes).unwrap().pane;
    t.send(5, commands::MuxProcess::ID, api::MuxProcessParams { pane }.encoded());
    t.until(&|t| t.results.contains_key(&5));
    let Some(Outcome::Ok(bytes)) = t.results.get(&5) else { panic!("identity: {:?}", t.results.get(&5)) };
    let first = commands::MuxProcess::read_result(bytes).unwrap();
    assert!(first.process.is_some(), "native child has an identity");
    let pid = first.process.as_ref().unwrap().pid;
    t.pty(6, commands::PtyOpen::ID, api::PtyOpenParams { object: 77, pane, grid: None, above: None }.encoded());
    t.until(&|t| t.results.contains_key(&6));
    t.pty(7, commands::PtySend::ID, api::PtySendParams { object: 77, bytes: b"sleep 60\n".to_vec() }.encoded());
    t.until(&|t| t.trees[&2].sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).any(|p| p.id == pane && p.foreground.iter().any(|p| p.pid != pid)));
    t.send(8, commands::MuxProcess::ID, api::MuxProcessParams { pane }.encoded());
    t.until(&|t| t.results.contains_key(&8));
    let Some(Outcome::Ok(bytes)) = t.results.get(&8) else { panic!("identity: {:?}", t.results.get(&8)) };
    assert_eq!(commands::MuxProcess::read_result(bytes), Some(first));
    t.send(9, commands::MuxKill::ID, api::MuxKillParams { node: pane }.encoded());
    t.until(&|t| t.results.contains_key(&9));
    t.send(10, commands::MuxProcess::ID, api::MuxProcessParams { pane }.encoded());
    t.until(&|t| t.results.contains_key(&10));
    assert!(!matches!(t.results.get(&10), Some(Outcome::Ok(bytes)) if commands::MuxProcess::read_result(bytes).unwrap().process.is_some()));
}

/// A tmux window closed (mux.dismiss, no force) the moment it appears, before any periodic process sample of the
/// helper saw its pane, is judged by its pane's actual process: an idle shell ends with its window, a running program
/// stays (detached) (TmuxChatIntegrationTests testLayoutsRearrangeFourExistingWindowsWithoutCreatingShells). Needs tmux.
#[test]
fn tmux_windows_closed_as_they_appear_are_judged_by_their_processes() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 1)));
    let programs = ["/bin/sh", "/bin/sh", "/bin/sh", "sleep 1000"];
    for (n, program) in programs.iter().enumerate() {
        let name = format!("w{n}");
        Tmux::command(&tmux.child.root, "tmux").args(["new-window", "-d", "-t", "edge", "-n", &name, program]).output().unwrap();
        let window = |t: &Tmux| t.trees.get(&5)?.sessions.first()?.windows.iter().find(|w| w.name == name).map(|w| w.id);
        tmux.until(&|t| window(t).is_some());
        let call = 10 + n as u64;
        tmux.send(call, commands::MuxDismiss::ID, api::MuxDismissParams { node: window(&tmux).unwrap(), force: false, check: false }.encoded());
        tmux.until(&|t| t.results.contains_key(&call));
    }
    let left = |t: &Tmux| String::from_utf8(Tmux::command(&t.child.root, "tmux").args(["list-windows", "-t", "edge", "-F", "#{window_name}"]).output().unwrap().stdout).unwrap()
        .lines().filter(|name| name.starts_with('w')).map(str::to_owned).collect::<Vec<_>>();
    tmux.until(&|t| left(t).len() == 1);
    let closed = |detached| Some(Outcome::Ok(api::MuxDismissed { closed: true, confirmation: false, detached }.encoded()));
    assert_eq!(((10..14).map(|call| tmux.results.get(&call).cloned()).collect::<Vec<_>>(), left(&tmux)),
        (vec![closed(false), closed(false), closed(false), closed(true)], vec!["w3".to_owned()]));
}

/// mux.dismiss with check, as the app's Close of a server's tab asks before deciding (019 8b9e268fa,
/// AppDelegate.closeServerTab): it closes nothing and says whether work runs, an idle shell's window as idle and one
/// running a program as needing confirmation, as herdr's check does. Needs tmux.
#[test]
fn a_tmux_check_closes_nothing_and_says_whether_work_runs() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 1)));
    for (n, program) in ["/bin/sh", "sleep 1000"].iter().enumerate() {
        let name = format!("c{n}");
        Tmux::command(&tmux.child.root, "tmux").args(["new-window", "-d", "-t", "edge", "-n", &name, program]).output().unwrap();
        let window = |t: &Tmux| t.trees.get(&5)?.sessions.first()?.windows.iter().find(|w| w.name == name).map(|w| w.id);
        tmux.until(&|t| window(t).is_some());
        tmux.send(20 + n as u64, commands::MuxDismiss::ID, api::MuxDismissParams { node: window(&tmux).unwrap(), force: false, check: true }.encoded());
        tmux.until(&|t| t.results.contains_key(&(20 + n as u64)));
    }
    let left = String::from_utf8(Tmux::command(&tmux.child.root, "tmux").args(["list-windows", "-t", "edge", "-F", "#{window_name}"]).output().unwrap().stdout).unwrap()
        .lines().filter(|name| name.starts_with('c')).map(str::to_owned).collect::<Vec<_>>();
    let checked = |idle: bool| Some(Outcome::Ok(api::MuxDismissed { closed: idle, confirmation: !idle, detached: false }.encoded()));
    assert_eq!((tmux.results.get(&20).cloned(), tmux.results.get(&21).cloned(), left), (checked(true), checked(false), vec!["c0".to_owned(), "c1".to_owned()]));
}

/// A shell the app creates in a tmux window starts with the helper's shell startup, as a native pane's does (native
/// create) and every multiplexer's did upstream (launch.rs `shell`): typed `ssh` there reaches the private wrapper even
/// when the tmux server was started outside Dispatch and its environment has none of it. Needs tmux.
#[test]
fn tmux_shells_the_app_creates_start_with_the_helper_startup() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    let panes = |t: &Tmux| String::from_utf8(Tmux::command(&t.child.root, "tmux").args(["list-panes", "-a", "-F", "#{pane_id}"]).output().unwrap().stdout).unwrap();
    let before = panes(&tmux);
    let session = tmux.trees[&5].sessions[0].id;
    tmux.send(10, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
    tmux.until(&|t| t.results.contains_key(&10));
    let created = panes(&tmux).lines().find(|p| !before.lines().any(|b| b == *p)).map(str::to_owned);
    let out = tmux.child.root.join("startup");
    if let Some(created) = &created {
        let line = format!("echo \"$DISPATCH_SSH_HELPER\" > '{}'", out.display());
        Tmux::command(&tmux.child.root, "tmux").args(["send-keys", "-t", created, &line, "Enter"]).output().unwrap();
    }
    tmux.until(&|_| std::fs::read(&out).is_ok_and(|b| b.ends_with(b"\n")));
    assert_eq!((matches!(tmux.results.get(&10), Some(Outcome::Ok(_))), created.is_some(), std::fs::read_to_string(&out).ok()),
        (true, true, Some(format!("{}\n", env!("CARGO_BIN_EXE_dispatch-helper")))));
}

/// Claims that turned tmux off (backends.claim enabled:false) leave a control client started meanwhile to its terminal:
/// its output is the pane's plain output, as upstream's refused route (2dc162c9: unclaimed mux, the app's Surface.plain
/// reads the bytes as plain output). Claims enabled again take a client that starts after it, never that one. Needs tmux.
#[test]
fn a_tmux_client_started_while_claims_turn_tmux_off_stays_its_terminals() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    let claim = |enabled| api::MuxClaimParams { kind: api::MuxKind::TMUX, enabled, close_launching: false }.encoded();
    tmux.send(8, commands::MuxClaim::ID, claim(false));
    tmux.until(&|t| t.results.contains_key(&8));
    tmux.pty(9, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"tmux -f /dev/null -CC attach -t edge\n".to_vec() }.encoded());
    let foreground = |t: &Tmux, pane: u16| t.trees.get(&2).is_some_and(|t| t.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).any(|p| p.id == pane && p.foreground.iter().any(|p| p.name == "tmux")));
    tmux.until(&|t| t.controls() == 1 && foreground(t, pane));
    tmux.send(10, commands::MuxClaim::ID, claim(true));
    let session = tmux.trees[&2].sessions[0].id;
    tmux.send(11, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: Some("tmux -f /dev/null -CC attach -t edge".into()), wait: false, login: None, detached: false, environment: None }.encoded());
    tmux.until(&|t| matches!(t.results.get(&11), Some(Outcome::Ok(_))));
    let Some(Outcome::Ok(bytes)) = tmux.results.get(&11) else { unreachable!() };
    let later = commands::MuxCreate::read_result(bytes).expect("the created pane").pane;
    tmux.until(&|t| t.client(later).is_some());
    assert_eq!((tmux.results.get(&10).cloned(), tmux.client(pane), tmux.client(later).is_some(), tmux.controls()), (Some(Outcome::Ok(Vec::new())), None, true, 2));
}
