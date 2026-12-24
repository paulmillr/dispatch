use super::*;
use std::os::unix::net::UnixStream;

/// Recovery greets the new authenticated carrier, not the offline launcher while attaching to its socket.
#[test]
fn a_selected_launcher_is_asked_for_identity_only_after_resume() {
    use std::io::Read;
    struct Socket(std::path::PathBuf);
    impl Drop for Socket { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }
    let helper = crate::parts::helper::Helper::fixture(false);
    let client = crate::parts::mux::Client::new(&helper);
    let sample = crate::process::snapshot(std::process::id()).unwrap();
    let owner = sample.process.clone();
    let panes = crate::ssh::Panes::default();
    panes.borrow_mut().origins.insert(sample.tty, crate::ssh::Origin { route: None,
        destination: SshDestination::default(), hidden: false, owner: Some(owner.clone()) });
    panes.borrow_mut().sampled.push(sample);
    let path = crate::host::directory(owner.pid).join("ssh.sock");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert!(!path.exists());
    let socket = Socket(path);
    let (_directory, address) = crate::surface::socket(&socket.0).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(address).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut ssh = Ssh::new(crate::ssh::Provider::default(), panes).unwrap();
    ssh.local = Some((helper, client));
    let params = SshOpenParams { launcher: Some(owner), ..Default::default() };
    let mut out = Out::default();
    ssh.call(92, commands::SshOpen::ID, &params.encoded(), 0, &mut out);
    assert_eq!(ssh.hosts.len(), 1, "the verified launcher is attached");
    let (mut launcher, _) = listener.accept().unwrap();
    launcher.set_nonblocking(true).unwrap();
    let read = |launcher: &mut UnixStream| {
        let mut bytes = Vec::new();
        match launcher.read_to_end(&mut bytes) {
            Ok(_) => {}, Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}, Err(error) => panic!("{error}"),
        }
        surface::envelopes(&mut bytes).unwrap()
    };
    assert!(read(&mut launcher).is_empty(), "attaching must not queue a query for the old carrier");
    let route = *ssh.hosts.keys().next().unwrap();
    let retained = ssh.hosts.get_mut(&route).unwrap().retained.as_mut().unwrap();
    retained.selected = None;
    retained.detached = true;
    ssh.resume(route, 92, params, 1, &mut out);
    let calls = read(&mut launcher);
    assert_eq!(calls.len(), 2, "one resume and one fresh identity query");
    assert!(matches!(&calls[0], Envelope::Call(call) if call.call == RETAIN && call.command == commands::SshOpen::ID));
    assert!(matches!(&calls[1], Envelope::Call(call) if call.call == HOST && call.command == commands::SshHost::ID));
}

/// Upstream's reconnect refusal: the typed scope stays approved, but a Match on -N changes the generated master's
/// port. The real bounded ssh-G owner reads both invocations before any authentication command can start.
#[test]
fn a_reconnect_checks_the_approved_scope_and_its_exact_master() {
    let root = std::env::temp_dir().join(format!("dispatch-reconnect-config-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let executable = root.join("ssh");
    let mode = root.join("mode");
    let queries = root.join("queries");
    let authenticated = root.join("authenticated");
    let quote = |path: &std::path::Path| crate::bootstrap::quote(path.to_str().unwrap());
    let script = format!(r#"#!/bin/sh
printf '%s\n' "$*" >> {queries}
query= master=
for word; do case "$word" in -G) query=yes;; -N) master=yes;; esac; done
if [ -z "$query" ]; then : > {authenticated}; exit 99; fi
mode=$(cat {mode})
port=22 session=default
if [ "$mode" = changed ] || {{ [ "$mode" = match ] && [ -n "$master" ]; }}; then port=1; fi
[ -z "$master" ] || session=none
printf 'hostname fixture.invalid\nuser sam\nport %s\nsessiontype %s\n' "$port" "$session"
"#, queries=quote(&queries), authenticated=quote(&authenticated), mode=quote(&mode));
    crate::io::executable(&executable, script.as_bytes());
    let scope = api::SshDestination { executable: executable.to_str().unwrap().into(), destination: "fixture".into(), ..Default::default() };
    let expected = super::super::super::permission::consent(&scope, "hostname fixture.invalid\nuser sam\nport 22\nsessiontype default\n").unwrap();
    let words = vec![scope.executable.clone()];
    let typed: Vec<_> = words.iter().cloned().chain(["--".into(), scope.destination.clone()]).collect();
    let automatic: Vec<_> = words.iter().cloned().chain(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"].map(String::from)).collect();
    for (mode_value, kind, words) in [("plain", crate::ssh::LoginKind::Reconnect, &words),
        ("plain", crate::ssh::LoginKind::SilentReconnect, &automatic), ("match", crate::ssh::LoginKind::Reconnect, &words),
        ("changed", crate::ssh::LoginKind::Reconnect, &words)] {
        std::fs::write(&mode, mode_value).unwrap();
        std::fs::write(&queries, "").unwrap();
        let actual = arguments(words, root.join("master").to_str().unwrap(), &scope.destination);
        let mut check = Configuration::new(Default::default(), "configuration-test".into(), expected.clone(), typed.clone(), actual, kind, 0, None).unwrap();
        let start = std::time::Instant::now();
        let result = loop {
            assert!(start.elapsed() < std::time::Duration::from_secs(5), "bounded ssh-G did not finish");
            match check.step(crate::io::ms(start)) { Ok(None) => { crate::io::wait(&[], Some(5)); }, done => break done }
        };
        let queries = std::fs::read_to_string(&queries).unwrap();
        assert_eq!(queries.lines().count(), if mode_value == "changed" { 1 } else { 2 }, "{queries}");
        assert!(!authenticated.exists(), "ssh-G connects nowhere");
        match mode_value {
            "match" => { let error = result.unwrap_err().to_string(); assert!(error.contains("cannot reconnect") && error.contains("(port)"), "{error}"); },
            "changed" => assert!(result.unwrap_err().to_string().contains("configuration changed")),
            _ => { assert_eq!(result.unwrap(), Some(())); assert!(queries.lines().last().unwrap().contains("-N -f fixture"), "{queries}"); }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// Upstream's relative-config reconnect: both configuration checks use the verified launcher's actual folder.
#[test]
fn a_reconnect_resolves_relative_configuration_in_the_original_launchers_directory() {
    struct Owned(std::process::Child);
    impl Drop for Owned { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    let root = std::env::temp_dir().join(format!("dispatch-relative-config-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("config"), "Host fixture\n  HostName fixture.example.invalid\n  User sam\n  IdentityFile ../key\n").unwrap();
    let child = Owned(std::process::Command::new("/bin/sleep").arg("30").current_dir(&root).spawn().unwrap());
    let launcher = crate::process::spawned(child.0.id());
    let words: Vec<String> = vec!["/usr/bin/ssh".into(), "-F".into(), "./config".into()];
    let typed: Vec<_> = words.iter().cloned().chain(["--".into(), "fixture".into()]).collect();
    let approved = std::process::Command::new(&words[0]).args(["-G", "-o", "ClearAllForwardings=no"]).args(&typed[1..]).current_dir(&root).output().unwrap();
    assert!(approved.status.success());
    let scope = api::SshDestination { executable: words[0].clone(), destination: "fixture".into(), options: words[1..].to_vec(), ..Default::default() };
    let expected = super::super::super::permission::consent(&scope, std::str::from_utf8(&approved.stdout).unwrap()).unwrap();
    for kind in [crate::ssh::LoginKind::Reconnect, crate::ssh::LoginKind::SilentReconnect] {
        let actual_words = if matches!(kind, crate::ssh::LoginKind::SilentReconnect) {
            std::iter::once(words[0].clone()).chain(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"].map(String::from)).chain(words[1..].iter().cloned()).collect()
        } else { words.clone() };
        let actual = arguments(&actual_words, root.join("master").to_str().unwrap(), "fixture");
        let mut check = Configuration::new(Default::default(), "relative-configuration".into(), expected.clone(), typed.clone(), actual, kind, 0, Some(launcher.clone())).unwrap();
        assert_eq!(check.directory, Some(root.clone()));
        let start = std::time::Instant::now();
        loop {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            match check.step(crate::io::ms(start)) { Ok(None) => { crate::io::wait(&[], Some(5)); }, Ok(Some(())) => break, Err(error) => panic!("{error}") }
        }
    }
    let params = api::SshOpenParams {
        destination: "fixture".into(), scope: Some(expected),
        transport: api::SshTransport::Openssh(api::SshTransportOpenssh { command: words }), ..Default::default()
    };
    let (owner, stopped) = UnixStream::pair().unwrap();
    let stop = crate::ssh::Stop(vec![stopped.into()]);
    super::super::super::permission::ssh::recheck_in(&params, &stop, &crate::ssh::Provider::default(), &Default::default(), Some(&root)).unwrap();
    drop(owner);
    drop(child);
    std::fs::remove_dir_all(root).unwrap();
}

/// Cancellation during the new preflight ends/reaps the bounded query and never starts authentication.
#[cfg(feature = "capture")]
#[test]
fn cancelling_a_reconnect_configuration_reaps_its_query_without_authentication() {
    let root = std::env::temp_dir().join(format!("dispatch-reconnect-cancel-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let executable = root.join("ssh");
    let pid_file = root.join("pid");
    crate::io::executable(&executable, format!("#!/bin/sh\nprintf '%s' $$ > {}\nexec /bin/sleep 60\n", crate::bootstrap::quote(pid_file.to_str().unwrap())).as_bytes());
    let expected = api::SshDestination { executable: executable.to_str().unwrap().into(), destination: "fixture".into(), ..Default::default() };
    let typed = vec![expected.executable.clone(), expected.destination.clone()];
    let check = Configuration::new(Default::default(), "cancel-test".into(), expected, typed.clone(), typed, crate::ssh::LoginKind::Reconnect, 0, None).unwrap();
    let start = std::time::Instant::now();
    while std::fs::read_to_string(&pid_file).unwrap_or_default().is_empty() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5)); crate::io::wait(&[], Some(5));
    }
    let pid: i32 = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
    let (stream, _peer) = UnixStream::pair().unwrap();
    let mut ssh = Ssh::replay(crate::ssh::Provider::default(), 1, Box::new(crate::surface::pipe(stream).unwrap())).unwrap();
    let replacing = Replacing { call: 7, params: Default::default(), master: root.join("master").to_str().unwrap().into(),
        held: Some((root.clone(), std::sync::Arc::new(std::fs::File::open(&root).unwrap()))), route: None, asked: false, take: None,
        exited: false, status: None, said: None, check: Some(check), environment: Default::default(), forward_agent: false, directory: None, askpass: Default::default() };
    ssh.hosts.get_mut(&1).unwrap().retained = Some(Retained { owed: 0, detached: true, selected: None, joining: false,
        carrier: None, auth: None, replacing: Some(replacing), master: None });
    let mut out = Out::default();
    assert!(ssh.cancel(7, 0, &mut out));
    assert!(ssh.hosts[&1].retained.as_ref().unwrap().replacing.is_none());
    unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
    assert_eq!(unsafe { kill(pid, 0) }, -1, "the query is reaped before cancellation answers");
    assert!(!root.exists(), "the unused master directory is removed");
    assert!(out.envelopes.iter().any(|e| matches!(e, Envelope::Result(r) if r.call == 7 && matches!(&r.outcome, Outcome::Error(e) if e == "cancelled"))));
}

/// A Reconnect through a retained login (route 2, replacing route 1 until its launcher takes it over) ends on its own:
/// its detach or close ends route 2 only, and the login stays retained under route 1, its broker (the launcher) not
/// retired. The app relies on it: closing route 1 after detaching route 2 retired that launcher (SSHReconnectIntegration
/// DisconnectDuringReplacementShellStartupCanRetry :724, the launcher dead after fg).
#[cfg(feature = "capture")]
#[test]
fn a_reconnect_ends_alone_and_its_login_stays_retained() {
    let ended = |close: bool| {
        let (stream, _peer) = UnixStream::pair().unwrap();
        let provider = crate::ssh::Provider { open: std::sync::Arc::new(|_: &SshOpenParams, _: crate::ssh::Ask| Err(io::Error::other("no hosts"))), ..Default::default() };
        let mut ssh = Ssh::replay(provider, 1, Box::new(crate::surface::pipe(stream).unwrap())).unwrap();
        let login = ssh.hosts.get_mut(&1).unwrap();
        login.retained = Some(Retained { owed: 0, detached: true, selected: None, joining: false, carrier: None, auth: None, replacing: None, master: None });
        let (stream, _peer2) = UnixStream::pair().unwrap();
        let mut reconnect = Ssh::replay(crate::ssh::Provider::default(), 2, Box::new(crate::surface::pipe(stream).unwrap())).unwrap().hosts.remove(&2).unwrap();
        reconnect.replaced = Some(Replaced { route: 1, take: Take::No });
        ssh.hosts.insert(2, reconnect);
        let mut out = Out::default();
        let params = SshRoute { route: 2, ..Default::default() }.encoded();
        if close { ssh.call(7, commands::SshClose::ID, &params, 0, &mut out); }
        else { ssh.call(7, commands::SshDetach::ID, &api::SshDetachParams { route: 2 }.encoded(), 0, &mut out); }
        (ssh.hosts.keys().copied().collect::<Vec<_>>(), ssh.hosts.get(&1).and_then(|h| h.retained.as_ref()).is_some_and(|r| r.detached), ssh.exits.contains_key(&1))
    };
    assert_eq!([ended(false), ended(true)], [(vec![1], true, false), (vec![1], true, false)]);
}

/// The launcher takes the Reconnect's route over (route 2, its udp.open answered): what was called on route 2 through
/// the Reconnect's own connection and is still unanswered goes with that connection, so its caller hears it lost; what
/// waited for the takeover (`Handover::held`) goes on the launcher's connection, still pending. Before, the takeover
/// dropped that connection and the call's caller waited for ever.
#[cfg(feature = "capture")]
#[test]
fn a_takeover_answers_what_went_with_the_reconnects_connection_lost() {
    let (stream, _launcher) = UnixStream::pair().unwrap();
    let mut ssh = Ssh::replay(crate::ssh::Provider::default(), 1, Box::new(crate::surface::pipe(stream).unwrap())).unwrap();
    let pane = || Pane { pid: std::process::id(), launcher: None, shell: None, tty: 0, scope: SshDestination::default(), consent: None, destination: String::new(),
        said: true, questions: BTreeMap::new(), terminal: Some(1), master: None, hidden: None, handover: None };
    let replacing = Replacing { call: 3, params: Default::default(), master: String::new(), held: None, route: Some(2), asked: true, take: None,
        exited: true, status: None, said: None, check: None, environment: Default::default(), forward_agent: false, directory: None, askpass: Default::default() };
    let login = ssh.hosts.get_mut(&1).unwrap();
    login.pane = Some(pane());
    login.retained = Some(Retained { owed: 0, detached: true, selected: None, joining: false, carrier: None, auth: None, replacing: Some(replacing), master: None });
    let (stream, _reconnect) = UnixStream::pair().unwrap();
    let mut reconnect = Ssh::replay(crate::ssh::Provider::default(), 2, Box::new(crate::surface::pipe(stream).unwrap())).unwrap().hosts.remove(&2).unwrap();
    let mut out = Out::default();
    let call = |call: u64| Envelope::Call(api::EnvelopeCall { route: 2, call, part: commands::MuxOpen::PART, command: commands::MuxOpen::ID, params: Vec::new() });
    let table = out.numbers.entry(2).or_default();
    table.call(0, None, call(5)).unwrap();
    let waiting = table.call(0, None, call(6)).unwrap().unwrap();
    reconnect.pane = Some(Pane { handover: Some(Handover { since: 0, before: vec![1], held: vec![waiting], due: false }), ..pane() });
    reconnect.replaced = Some(Replaced { route: 1, take: Take::Took(EnvelopeResult { route: 0, call: TAKE, outcome: Outcome::Ok(Vec::new()) }) });
    ssh.hosts.insert(2, reconnect);
    ssh.replacing(0, &mut out);
    assert_eq!(ssh.hosts.keys().copied().collect::<Vec<_>>(), vec![2], "the launcher's connection carries route 2");
    assert!(matches!(&out.completed[..], [Envelope::Result(r)] if (r.route, r.call) == (2, 5) && matches!(&r.outcome, Outcome::Error(e) if e == "lost")), "{:?}", out.completed);
    assert_eq!(out.numbers[&2].pending(), vec![2], "what waited is still called");
}

/// A reconnect immediately after Disconnect waits for its launcher's old SSH carrier to retire, then answers the app.
#[test]
fn a_ssh_reconnect_sent_during_detach_still_answers() {
    use crate::{surface::Link, view::{Door, Phase}};
    use messages::api::SshHost;
    let (local, launcher) = UnixStream::pair().unwrap();
    let mut door = Door::default();
    door.parent = Some(surface::pipe(launcher).unwrap());
    let helper = crate::parts::helper::Helper::fixture(false);
    let client = crate::parts::mux::Client::new(&helper);
    let sample = crate::process::snapshot(std::process::id()).unwrap();
    let pane = Pane { pid: sample.process.pid, launcher: Some(sample.process.clone()), tty: sample.tty,
        scope: Default::default(), consent: None, destination: "fixture".into(), said: true, questions: BTreeMap::new(),
        shell: None, terminal: Some(1), master: None, hidden: None, handover: None };
    let params = SshOpenParams { destination: pane.destination.clone(), launcher: pane.launcher.clone(), ..Default::default() };
    let mut ssh = Ssh::new(crate::ssh::Provider::default(), Default::default()).unwrap();
    let _mux = crate::parts::mux::Mux::new(helper.clone(), ssh.panes.clone(), client.clone()).unwrap();
    ssh.local = Some((helper, client));
    ssh.panes.borrow_mut().sampled.push(sample);
    ssh.next = 2;
    ssh.hosts.insert(1, Opened { retained: None, client: None, remote: Remote::Attached(surface::pipe(local).unwrap()),
        capabilities: Vec::new(), preflight: None, trying: None, host: Some(SshHost::default()), transport: Some(HostTransport::SSH),
        reason: None, asked: 0, by: None, open: None, pane: Some(pane), given: true, failed: None, rtt: None, again: None,
        ordinary: false, dropped: false, replaced: None });
    let step = |ssh: &mut Ssh, out: &mut Out| {
        let fds = ssh.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
        ssh.step(0, &crate::io::wait_on(&fds, Some(0)), out).unwrap();
    };
    let read = |door: &mut Door| {
        let fds = door.descriptors().into_iter().map(|(fd, r, w)| (fd.host().unwrap(), r, w)).collect::<Vec<_>>();
        door.step(0, &crate::io::wait_on(&fds, Some(0)))
    };
    let mut out = Out::default();
    ssh.call(5, commands::SshDetach::ID, &api::SshDetachParams { route: 1 }.encoded(), 0, &mut out);
    assert!(out.envelopes.iter().any(|e| matches!(e, Envelope::Result(r) if r.call == 5 && matches!(r.outcome, Outcome::Ok(_)))));
    ssh.call(6, commands::SshOpen::ID, &params.encoded(), 0, &mut out);
    // Both app requests arrived before the launcher had a chance to process either of them.
    let mut queries = read(&mut door);
    let recovery = door.recovery.as_mut().unwrap();
    assert_eq!(recovery.phase, Phase::Detaching);
    let [detach] = std::mem::take(&mut recovery.detaches).try_into().ok().unwrap();
    recovery.phase = Phase::Detached;
    door.parent.as_mut().unwrap().send(0, vec![Envelope::Result(api::EnvelopeResult {
        route: 0, call: detach.call.call, outcome: Outcome::Ok(Vec::new()),
    })]).unwrap();
    step(&mut ssh, &mut out);
    queries.extend(read(&mut door));
    // Once the launcher accepts the open, its new carrier answers the identity query and supplies a shell.
    if door.recovery.as_ref().unwrap().open.is_some() {
        let query = queries.into_iter().find_map(|e| match e {
            Envelope::Call(c) if c.command == commands::SshHost::ID && c.part == commands::SshHost::PART => Some(c),
            _ => None,
        }).expect("opening the new carrier requests identity");
        let mut bytes = Vec::new();
        commands::SshHost::write_result(&SshHost { identity: Some(api::SshIdentity { host: "fixture".into(), boot: "boot".into(), ..Default::default() }),
            account: Some(api::SshAccount { home: "/home/fixture".into(), ..Default::default() }) }, &mut bytes);
        let opened = Notify::Ssh(notify::Ssh::Opened(SshOpened { destination: params.destination, terminal: Some(1),
            transport: HostTransport::SSH, shell: params.launcher, ..Default::default() }));
        let (part, notify) = opened.id();
        door.parent.as_mut().unwrap().send(0, vec![
            Envelope::Result(api::EnvelopeResult { route: crate::view::HOSTED, call: query.call, outcome: Outcome::Ok(bytes) }),
            Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify, data: opened.encoded() }),
        ]).unwrap();
        step(&mut ssh, &mut out);
    }
    let result = out.envelopes.iter().find_map(|e| match e { Envelope::Result(r) if r.call == 6 => Some(&r.outcome), _ => None });
    assert!(matches!(result, Some(Outcome::Ok(bytes)) if commands::SshOpen::read_result(bytes).is_some_and(|r| r.route == 2)),
        "app ssh.open (call 6) should give the new route, got {result:?}");
}

/// The Reconnect's askpass socket takes a question only from its own asker: this helper's executable, run by the
/// login's ssh in its authentication terminal. Here the terminal's shell runs a stand-in `ssh` (a copy of this test binary
/// so named) that runs this binary as its askpass. A process that only learned the socket's path (this test itself, not
/// an ssh's child), another ssh executable, or an ssh outside that terminal is refused.
#[test]
fn only_the_logins_own_askpass_child_may_ask() {
    if isolation::isolated() { return; }
    use std::io::Write;
    let root = isolation::sockets().join(format!("askpass-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    struct Cleanup(std::path::PathBuf, Option<std::process::Child>);
    impl Drop for Cleanup { fn drop(&mut self) { if let Some(child) = &mut self.1 { let _ = child.kill(); let _ = child.wait(); } let _ = std::fs::remove_dir_all(&self.0); } }
    let mut cleanup = Cleanup(root.clone(), None);
    let socket = root.join("askpass.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let _mine = UnixStream::connect(&socket).unwrap();
    let (accepted, _) = listener.accept().unwrap();
    assert!(!verified(&accepted, Some(std::process::id()), "ssh"), "a process that is no ssh's child");
    let ssh = root.join("ssh");
    std::fs::copy(std::env::current_exe().unwrap(), &ssh).unwrap();
    let line = format!("'{}' --exact parts::ssh::replace::tests::a_stand_in_ssh_runs_its_askpass --ignored >/dev/null; :", ssh.display());
    let shell = std::process::Command::new("/bin/sh").args(["-c", &line]).env("DISPATCH_TEST_ASKPASS", &socket)
        .env("DISPATCH_TEST_HELPER", std::env::current_exe().unwrap()).spawn().unwrap();
    let terminal = shell.id();
    cleanup.1 = Some(shell);
    let (mut asker, _) = listener.accept().unwrap();
    let ssh = ssh.to_str().unwrap();
    assert!(verified(&asker, Some(terminal), ssh), "the login's own askpass child");
    assert!(!verified(&asker, Some(terminal), "/usr/bin/ssh"), "another ssh executable");
    let mut other = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let outside = verified(&asker, Some(other.id()), ssh);
    let _ = other.kill(); let _ = other.wait();
    assert!(!outside, "an ssh outside the authentication terminal");
    assert!(!verified(&asker, None, ssh), "no authentication terminal");
    asker.write_all(b"0").unwrap();
    assert!(cleanup.1.take().unwrap().wait().unwrap().success());
}

/// The stand-in ssh of the test above: runs this helper's executable as its askpass.
#[test]
#[ignore]
fn a_stand_in_ssh_runs_its_askpass() {
    let helper = std::env::var_os("DISPATCH_TEST_HELPER").expect("run by only_the_logins_own_askpass_child_may_ask");
    let status = std::process::Command::new(helper).args(["--exact", "parts::ssh::replace::tests::a_stand_in_askpass_asks", "--ignored"])
        .stdout(std::process::Stdio::null()).status().unwrap();
    assert!(status.success());
}

/// The stand-in askpass: connects and waits for its answer.
#[test]
#[ignore]
fn a_stand_in_askpass_asks() {
    use std::io::Read;
    let mut stream = UnixStream::connect(std::env::var_os("DISPATCH_TEST_ASKPASS").expect("run by a_stand_in_ssh_runs_its_askpass")).unwrap();
    let mut answer = [0u8; 1];
    stream.read_exact(&mut answer).unwrap();
}

/// A Reconnect's authentication terminal carries its session and askpass values as the terminal's environment, never
/// in its command's arguments (`ps` shows those to every account).
#[test]
fn a_reconnects_environment_is_never_in_its_arguments() {
    let environment = [("LANG".to_string(), "fixture-value".to_string()), ("SSH_ASKPASS".into(), "/private/askpass".into())].into_iter().collect();
    let create = authentication(&["ssh".into()], "/private/master", "host.example", None, &environment);
    assert!(!create.command.as_deref().unwrap().contains("fixture-value") && !create.command.as_deref().unwrap().contains("/private/askpass"));
    assert_eq!(create.environment, Some(vec!["LANG=fixture-value".into(), "SSH_ASKPASS=/private/askpass".into()]));
    assert!(create.detached && create.wait);
}

/// A Reconnect whose login fails answers with ssh's own reason: a stand-in `ssh` runs in the authentication terminal, as
/// the login's does, and the app's ssh.open hears its last line, whole where the terminal wrapped it. A login that
/// succeeded and left no connection (the check after it fails) says which, never the private socket's path.
#[cfg(feature = "capture")]
#[test]
fn a_failed_reconnect_says_what_ssh_said() {
    let root = std::env::temp_dir().join(format!("dispatch-reconnect-said-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let executable = root.join("ssh");
    crate::io::executable(&executable, br#"#!/bin/sh
for word; do last=$word; [ "$word" != check ] || check=1; done
socket="Control socket connect(/private/run/of/this/helper/with/a/long/path/that/wraps/replace-7/master)"
case "$last$check" in
  gone1) echo "$socket: No such file or directory" >&2; exit 255 ;;
  deaf1) echo "$socket: Connection refused" >&2; exit 255 ;;
  gone) echo "Warning: remote port forwarding failed for listen port 8080, which another program on fixture.example.invalid already uses" >&2 ;;
  refused) echo "sam@fixture: Permission denied (publickey)." >&2; exit 255 ;;
  unreachable) echo "ssh: connect to host fixture port 22: Connection refused" >&2; exit 255 ;;
  silent) exit 255 ;;
esac
exit 0
"#);
    let answer = |destination: &str| {
        let helper = crate::parts::helper::Helper::fixture(false);
        let client = crate::parts::mux::Client::new(&helper);
        // The helper's terminals as its mux part starts them.
        let _mux = crate::parts::mux::Mux::new(helper.clone(), Default::default(), client.clone()).unwrap();
        let (stream, _launcher) = UnixStream::pair().unwrap();
        let mut ssh = Ssh::replay(crate::ssh::Provider::default(), 1, Box::new(crate::surface::pipe(stream).unwrap())).unwrap();
        let mut out = Out::default();
        let words = vec![executable.to_str().unwrap().to_string()];
        let mut auth = Auth { helper: helper.clone(), client: client.clone(), pty: crate::parts::pty::Pty::new(helper.clone(), client), pane: None, closing: None, lease: None, failure: None, ended: None };
        // Not waiting for its view: the program that waits is the helper itself, which this test binary is not.
        let create = api::MuxCreateParams { wait: false, environment: None, ..authentication(&words, "/private/master", destination, None, &Default::default()) };
        let created = auth.create(create, 7, &mut out).unwrap();
        auth.pty.call(0, commands::PtyOpen::ID, &api::PtyOpenParams { object: crate::view::FIRST, pane: created.pane, grid: None, above: None }.encoded(), 0, &mut Out::default());
        let params = SshOpenParams { destination: destination.into(), transport: api::SshTransport::Openssh(api::SshTransportOpenssh { command: words }), ..Default::default() };
        let replacing = Replacing { call: 7, params, master: "/private/master".into(), held: None, route: None, asked: false, take: None, exited: false, status: None, said: None,
            check: None, environment: Default::default(), forward_agent: false, directory: None, askpass: Default::default() };
        ssh.hosts.get_mut(&1).unwrap().retained = Some(Retained { owed: 0, detached: true, selected: None, joining: false, carrier: None, auth: Some(auth), replacing: Some(replacing), master: None });
        let start = std::time::Instant::now();
        loop {
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "{destination}: no answer");
            let now = crate::io::ms(start);
            { let native = helper.native(); let mut native = native.borrow_mut(); native.begin(); native.step(now).unwrap(); }
            ssh.replacing(now, &mut out);
            if let Some(why) = out.envelopes.iter().find_map(|e| match e { Envelope::Result(r) if r.call == 7 => Some(match &r.outcome { Outcome::Error(why) => why.clone(), other => panic!("{other:?}") }), _ => None }) {
                assert!(ssh.hosts[&1].retained.as_ref().unwrap().replacing.is_none(), "the login stays retained, its Reconnect over");
                return why
            }
            crate::io::wait(&[], Some(5));
        }
    };
    assert_eq!(["gone", "deaf", "refused", "unreachable", "silent"].map(answer), [
        "unreachable: SSH logged in, but its connection did not become ready: ssh's background connection ended or never opened its control socket; ssh said “Warning: remote port forwarding failed for listen port 8080, which another program on fixture.example.invalid already uses”.",
        "unreachable: SSH logged in, but its connection did not become ready: its control socket did not answer.",
        "refused: sam@fixture: Permission denied (publickey).",
        "unreachable: ssh: connect to host fixture port 22: Connection refused",
        "refused: SSH ended with exit status 255 and gave no reason.",
    ]);
    std::fs::remove_dir_all(root).unwrap();
}
