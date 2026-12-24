use super::*;
use std::os::unix::fs::PermissionsExt;

/// A typed launch on a remote helper installs its harness's hooks for the launcher's own config root before the agent
/// reads it, as upstream 2dc162c9 helper.rs setup (audit, then install): the agent sees them at its first start.
#[test]
fn a_typed_launch_installs_its_hooks_before_the_agent_starts() {
    let mut app=App::peer(true);
    let quote=|p:&std::path::Path|format!("'{}'",p.to_str().unwrap().replace('\'',"'\\''"));
    let bin=app.root.join("bin");std::fs::create_dir(&bin).unwrap();
    let (seen,status,config,log)=(app.root.join("seen"),app.root.join("status"),app.root.join("custom"),app.root.join("launch.log"));
    std::fs::write(bin.join("codex"),format!("#!/bin/sh\n[ \"$1\" = --help ] && {{ echo --no-daemon; exit 0; }}\ncat \"$CODEX_HOME/hooks.json\" > {}\n",quote(&seen))).unwrap();
    std::fs::set_permissions(bin.join("codex"),std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(&config).unwrap();
    let grant=api::PermissionGrant{capabilities:{let mut all=api::permission_capability_names::ALL.iter().map(|name|(*name).to_owned()).collect::<Vec<_>>();all.sort();all}};
    app.call(1,commands::PermissionSet::PART,commands::PermissionSet::ID,grant.encoded());
    assert_eq!(api::PermissionGrant::decode(&app.result(1)),Some(grant));
    // The helper publishes its own image once (hashing a debug build takes long); the launcher's 12 s exchange must not
    // carry that: an account audit publishes it first.
    app.call(9,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"codex".into(),..Default::default()}.encoded());app.result(9);
    let helper=PathBuf::from(std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into()));
    let command=format!("export CODEX_HOME={}; PATH={}:\"$PATH\" {} launch codex > {} 2>&1; {}; exec /bin/sh",quote(&config),quote(&bin),quote(&helper),quote(&log),status_to(&status));
    app.call(2,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(command),..Default::default()}.encoded());
    app.result(2);
    let until=Instant::now()+Duration::from_secs(10);
    for _ in 0..{if status.exists(){break}assert!(Instant::now()<until,"launcher did not finish: {:?}",std::fs::read_to_string(&log));io::wait(&[],Some(10));}
    // What the agent read at its start is the installed file, and every hook in it runs this helper's stable copy.
    let installed=std::fs::read(config.join("hooks.json")).ok();
    let text=installed.as_deref().map(String::from_utf8_lossy).unwrap_or_default().into_owned();
    let hooks=text.split("\"command\":\"").skip(1).map(|rest|rest.split('"').next().unwrap().to_owned()).collect::<std::collections::BTreeSet<_>>();
    let own=format!("'{}' hook codex",app.root.canonicalize().unwrap().join(".dispatch/bin/dispatch-helper").display());
    assert_eq!((std::fs::read_to_string(&status).unwrap().trim().to_owned(),std::fs::read(&seen).ok(),hooks),
        ("0".into(),installed,[own].into()),"{:?}",std::fs::read_to_string(&log));
    app.end();
}

/// `helper launch codex` with `bin` first on PATH and no helper endpoint, in its own private root: the TUI's arguments
/// (one per line, as the fake codex wrote them), the launcher's status, and how long it took.
fn typed_codex(help: &str) -> (String, Option<i32>, Duration) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = isolation::sockets().join(format!("dl-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    struct Gone(PathBuf);
    impl Drop for Gone { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    let _gone = Gone(root.clone());
    let quote = |p: &std::path::Path| format!("'{}'", p.to_str().unwrap().replace('\'', "'\\''"));
    let (bin, seen) = (root.join("bin"), root.join("seen"));
    std::fs::create_dir(&bin).unwrap();
    // --help as `help` says; app-server listens on its --listen socket; the TUI writes its arguments and ends.
    let server = "exec python3 -c 'import socket,sys,time;s=socket.socket(socket.AF_UNIX);s.bind(sys.argv[1]);s.listen();time.sleep(60)' \"${3#unix://}\"";
    std::fs::write(bin.join("codex"), format!("#!/bin/sh\ncase \"$1\" in\n--help) {help};;\napp-server) {server};;\n*) printf '%s\\n' \"$@\" > {};;\nesac\n", quote(&seen))).unwrap();
    std::fs::set_permissions(bin.join("codex"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    let started = Instant::now();
    let status = Command::new(App::helper()).args(["launch", "codex"]).current_dir(&root)
        .env("PATH", path).env("HOME", &root).env("DISPATCH_TEST_ROOT", root.canonicalize().unwrap()).env_remove("DISPATCH_HELPER_ENDPOINT")
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
    (std::fs::read_to_string(&seen).unwrap_or_default(), status.code(), started.elapsed())
}

/// The first `codex --help` after an install or update runs the OS's first-exec check of the whole binary (1.8-2.2 s
/// for the 268 MB codex on an idle Mac): a help that takes ~3 s still gets its private App Server, and the TUI runs
/// against it (--remote). Ours: upstream 0.1.10 harnesses/codex/src/launch.rs:271-281 bounds this probe at 2 s.
#[test]
fn a_slow_first_codex_help_still_gets_its_app_server() {
    let (tui, status, _) = typed_codex("sleep 3; printf '%s\\n' '--remote <ADDR>' 'unix://' '--no-daemon'");
    assert_eq!(status, Some(0));
    assert_eq!(tui.lines().next(), Some("--remote"), "the TUI runs against its private server: {tui:?}");
}

/// A --help that never answers still ends at the probe's bound: the TUI then runs without a private server.
#[test]
fn a_hung_codex_help_ends_at_its_bound_and_launches_without_a_server() {
    let (tui, status, took) = typed_codex("exec sleep 120");
    assert_eq!(status, Some(0));
    assert!(!tui.lines().any(|line| line == "--remote"), "no server, no --remote: {tui:?}");
    assert!(took < Duration::from_secs(60), "the probe ended at its bound, not with the hung help: {took:?}");
}
