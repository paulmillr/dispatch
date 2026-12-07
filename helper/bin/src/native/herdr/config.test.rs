use super::*;

/// A herdr client's own environment, as discovery and a typed launch read it, becomes every environment herdr gets:
/// its persistent server, the panes the helper creates and the sidecar controls. Agents in those panes resolve their
/// hook owner from DISPATCH_TEST_ROOT (else HOME), the same root their helper publishes under, so the explicit
/// isolation root reaches all of them; per-launch Dispatch controls (endpoint, capability, Ghostty) reach none.
#[test]
fn herdr_environments_carry_the_isolation_root_and_no_launch_controls() {
    let given = [("HOME", "/h"), ("PATH", "/usr/bin:/bin"), ("SHELL", "/bin/sh"), ("XDG_CONFIG_HOME", "/x"), ("HERDR_ENV", "1"),
        ("HERDR_SOCKET_PATH", "/s/herdr.sock"), ("DISPATCH_TEST_ROOT", "/r"), ("DISPATCH_HELPER_ENDPOINT", "/r/.dispatch/run/1/7"),
        ("DISPATCH_HELPER_CAPABILITY", "00112233445566778899aabbccddeeff"), ("GHOSTTY_RESOURCES_DIR", "/g")];
    // Darwin hides platform binaries' environments. Reexecute this test binary instead of /bin/sleep.
    const CHILD: &str = "native::herdr::config::tests::herdr_environment_child";
    struct Owned(std::process::Child);
    impl Drop for Owned { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    let child = Owned(Command::new(std::env::current_exe().unwrap()).args(["--exact", CHILD, "--ignored"])
        .env_clear().envs(given).stdout(std::process::Stdio::null()).spawn().unwrap());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let read: io::Result<_> = loop {
        // Same-image exec readiness, as native.test.rs: the child's new arguments, not a different executable.
        if let Ok(process) = crate::process::identity(child.0.id())
            && crate::process::arguments(&process).is_ok_and(|args| args.iter().any(|arg| arg == CHILD))
            && let Ok(values) = crate::process::environment(&process, NAMES) && !values.is_empty()
            && crate::process::identity(child.0.id()).is_ok_and(|again| again == process) { break Ok(values) }
        assert!(std::time::Instant::now() < until, "the fixture finishes exec with a readable environment");
        std::thread::yield_now();
    };
    drop(child);
    let config = Config::new("/bin/herdr".into(), "/w".into(), read.unwrap(), Path::new("/h"), None).unwrap();
    let map = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
    let base = [("HOME", "/h"), ("PATH", "/usr/bin:/bin"), ("SHELL", "/bin/sh"), ("XDG_CONFIG_HOME", "/x"), ("DISPATCH_TEST_ROOT", "/r")];
    let sidecar = [&base[..], &[("HERDR_SESSION", "default")]].concat();
    assert_eq!((config.environment(true), config.environment(false)), (map(&base), map(&sidecar)));
    let server = config.server();
    let server = server.get_envs().map(|(k, v)| (k.to_str().unwrap(), v.unwrap().to_str().unwrap())).collect::<Vec<_>>();
    assert_eq!(map(&server), map(&[&base[..], &[("HERDR_SOCKET_PATH", "/s/herdr.sock"), ("HERDR_SESSION", "default")]].concat()));
}

/// A server the helper starts gets what its opening was given for its shells (Opening: Native::herdr, the app's and
/// the shell integration's), beneath the Herdr context: the shells herdr itself starts there get what the panes the
/// helper creates get (Config::pane).
#[test]
fn a_servers_shells_get_its_openings_environment_beneath_the_herdr_context() {
    let context = [("HOME", "/h"), ("PATH", "/usr/bin:/bin")].map(|(k, v)| (k.to_owned(), v.to_owned())).into_iter().collect();
    let mut config = Config::new("/bin/herdr".into(), "/w".into(), context, Path::new("/h"), None).unwrap();
    config.shells = [("ZDOTDIR", "/r/startup"), ("HOME", "/elsewhere")].map(|(k, v)| (k.to_owned(), v.to_owned())).to_vec();
    let server = config.server();
    let server = server.get_envs().map(|(k, v)| (k.to_str().unwrap().to_owned(), v.unwrap().to_str().unwrap().to_owned())).collect::<BTreeMap<_, _>>();
    let want = [("HOME", "/h"), ("PATH", "/usr/bin:/bin"), ("ZDOTDIR", "/r/startup"), ("HERDR_SOCKET_PATH", "/h/.config/herdr/herdr.sock"), ("HERDR_SESSION", "default")];
    assert_eq!(server, want.map(|(k, v)| (k.to_owned(), v.to_owned())).into_iter().collect::<BTreeMap<_, _>>());
}

/// Only the parent fixture selects this mode; remain alive until its Owned guard kills and reaps us.
#[test]
#[ignore]
fn herdr_environment_child() { loop { std::thread::park(); } }
