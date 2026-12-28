use crate::ssh::{OpenSsh, Transport};
use std::time::Duration;
#[path = "ssh.contract.rs"]
mod contract;
use contract::*;

/// Upstream SSHConfigurationTests/testChannelsCarryTheSessionEnvironmentAndTheResumedShellItsAgentForwarding,
/// at the helper-owned launcher: the same SendEnv selection, limits and exact channel options.
#[test]
#[cfg(feature = "local")]
fn helper_channels_name_only_the_session_environment_the_login_sends() {
    use crate::ssh::{session_environment, send_environment};
    let environment = [("LANG", "en_US.UTF-8"), ("LC_CTYPE", "UTF-8"), ("SAMPLE_SENT", "a value"), ("SAMPLE_SENTX", "no"),
        ("DISPATCH_OWN_TOKEN", "private"), ("LCX", "no"), ("PATH", "/usr/bin"), ("BAD-NAME", "no")]
        .map(|(name, value)| (name.into(), value.into())).into_iter().collect();
    let values = session_environment("user sam\nsendenv LANG\nsendenv LC_*\nsendenv SAMPLE_?ENT\nsendenv DISPATCH_*\nforwardagent no\n", environment);
    assert_eq!(values, [("LANG", "en_US.UTF-8"), ("LC_CTYPE", "UTF-8"), ("SAMPLE_SENT", "a value")]
        .map(|(name, value)| (name.into(), value.into())).into_iter().collect());
    assert!(session_environment("user sam\n", values.clone()).is_empty());
    assert_eq!(session_environment("sendenv *\n", [("A_LARGE".into(), "x".repeat(32_768)), ("B_SMALL".into(), "fits".into())].into_iter().collect()),
        [("B_SMALL".into(), "fits".into())].into_iter().collect());
    for (name, pattern, expected) in [("LC_ALL", "LC_*", true), ("ABC", "A?C", true), ("ANY", "*", true), ("lang", "LANG", false), ("LANGUAGE", "LANG", false)] {
        assert_eq!(!session_environment(&format!("sendenv {pattern}\n"), [(name.into(), "value".into())].into_iter().collect()).is_empty(), expected);
    }
    assert!(session_environment("sendenv -LANG\n", values.clone()).is_empty());
    let many = (0..100).map(|n| (format!("SAMPLE_{n:03}"), "x".into())).collect();
    assert_eq!(session_environment("sendenv *\n", many).len(), 64);
    let plain: std::collections::BTreeMap<String, String> = Default::default();
    assert!(send_environment(&plain).is_empty(), "No SendEnv: identical channel options");
    let channel: Vec<_> = crate::ssh::riding("master").map(String::from).into_iter().chain(send_environment(&values)).collect();
    assert_eq!(&channel[14..], ["-o", "SendEnv=LANG", "-o", "SendEnv=LC_CTYPE", "-o", "SendEnv=SAMPLE_SENT"]);
    assert!(!channel.iter().any(|word| word == "ForwardAgent=yes"), "Helper channels never request agent forwarding");
}

/// The selected values come from the original process, even while it is stopped, and its identity fences the read.
#[test]
#[cfg(feature = "local")]
fn retained_channels_use_the_verified_launchers_environment() {
    struct Owned(std::process::Child);
    impl Drop for Owned { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    // The launcher: a program whose environment can be read (process::stand_in; Darwin shows none of a platform
    // binary's, /usr/bin/ssh's included).
    let launcher = root("session launcher");
    let child = Owned(std::process::Command::new(crate::process::stand_in(&launcher, "ssh")).arg("30").env("SAMPLE_SENT", "from-the-original-terminal")
        .env("SAMPLE_NOT_SENT", "not-selected").env("DISPATCH_TEST_PRIVATE", "not-selected").spawn().unwrap());
    let process = crate::process::spawned(child.0.id());
    crate::ssh::signal(process.pid, if cfg!(target_os = "macos") { 17 } else { 19 }).unwrap();
    let values = crate::ssh::session_environment_of(&process, "sendenv SAMPLE_SENT\nsendenv DISPATCH_*\n").unwrap();
    assert_eq!(values, [("SAMPLE_SENT".into(), "from-the-original-terminal".into())].into_iter().collect());
    let mut stale = process.clone(); stale.microseconds += 1;
    assert!(crate::ssh::session_environment_of(&stale, "sendenv SAMPLE_SENT\n").is_err());

    let root = root("session environment");
    assert!(root.is_absolute());
    let script = root.join("ssh");
    crate::io::executable(&script, b"#!/bin/sh\nif [ \"$1\" = -G ]; then printf 'hostname 127.0.0.1\\nport 22\\n'; exit 0; fi\nfor word; do command=$word; done\nexec /bin/sh -c \"$command\"\n");
    let provider = crate::ssh::Provider::default().with_session(values, Some(root.clone()), None);
    let params = messages::api::SshOpenParams { destination: "fixture".into(), transport: messages::api::SshTransport::Openssh(messages::api::SshTransportOpenssh {
        command: vec![script.to_string_lossy().into_owned()] }), ..Default::default() };
    let transport = (provider.open)(&params, Default::default()).unwrap();
    let (bytes, state) = crate::bootstrap::run(&*transport, "printf '%s|%s|%s' \"$SAMPLE_SENT\" \"${PATH:+path}\" \"$PWD\"", &[], &Default::default()).unwrap();
    assert_eq!(bytes, format!("from-the-original-terminal|path|{}\n", root.display()).as_bytes());
    assert_eq!(state.exit, Some(crate::ssh::Exit::Status(0)));
    std::fs::remove_dir_all(root).unwrap();
    drop(child); std::fs::remove_dir_all(launcher).unwrap();
}

/// An authentication command gets its session values from a private file it reads first (never in any process's
/// arguments, which `ps` shows every account); the file is gone once read.
#[test]
#[cfg(feature = "local")]
fn an_authentication_commands_values_are_never_in_its_arguments() {
    let root = root("authentication environment");
    let value = "original 'quoted' value\nwith a newline";
    let environment = [("SAMPLE_SENT".into(), value.into()), ("not a name".into(), "left out".into())].into_iter().collect();
    let file = root.join("environment");
    let prefix = crate::ssh::environment_file(file.to_str().unwrap(), &environment).unwrap();
    assert_eq!(std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(&file).unwrap()) & 0o777, 0o600);
    let script = format!("{prefix}printf %s \"$SAMPLE_SENT\"");
    assert!(!script.contains("original"), "no value is in the command: {script}");
    let output = std::process::Command::new("/bin/sh").args(["-c", &script]).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, value.as_bytes(), "the explicit authentication command receives the original bytes");
    assert!(!file.exists(), "the file is gone once read");
    assert_eq!(crate::ssh::environment_file(file.to_str().unwrap(), &Default::default()).unwrap(), "");
    std::fs::remove_dir_all(root).unwrap();
}

/// The agent is one requested shell channel; helper channels never request it, and dropping its owner ends it.
#[test]
#[cfg(feature = "local")]
fn a_forwarded_agent_session_lives_only_with_its_shell_owner() {
    for (text, expected) in [("forwardagent yes\n", true), ("forwardagent /run/agent\n", true),
        ("forwardagent $SSH_AUTH_SOCK\n", true), ("forwardagent no\n", false), ("user sam\n", false)] {
        assert_eq!(crate::ssh::forwards_agent(text), expected);
    }
    let root = root("forwarded agent");
    let script = root.join("ssh");
    let pid_file = root.join("pid");
    let argv_file = root.join("argv");
    crate::io::executable(&script, format!("#!/bin/sh\nfor word; do if [ \"$word\" = -G ]; then printf 'hostname 127.0.0.1\\nport 22\\n'; exit 0; fi; done\nprintf '%s' $$ > {}\nprintf '%s\\000' \"$@\" > {}\nfor word; do command=$word; done\nprintf 'startup notice\\n'\nexec /bin/sh -c \"$command\"\n",
        quote(pid_file.to_str().unwrap()), quote(argv_file.to_str().unwrap())).as_bytes());
    let prefix = ["/usr/bin/env".into(), "SSH_AUTH_SOCK=/fixture/agent.sock".into(), script.to_string_lossy().into_owned(), "-A".into()]
        .into_iter().chain(crate::ssh::channel_arguments("/run/master", &Default::default())).collect();
    let mut agent = crate::ssh::forwarded_agent(prefix, "fixture".into(), &Default::default()).unwrap().unwrap();
    assert_eq!(agent.1, "/fixture/agent.sock");
    assert!(agent.0.lease.state().unwrap().exit.is_none(), "the forwarded socket's SSH session is still live");
    let args = std::fs::read(argv_file).unwrap();
    let args: Vec<_> = args.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8(s.to_vec()).unwrap()).collect();
    assert!(args.contains(&"-A".into()));
    assert!(args.contains(&"-T".into()), "the data PTY stays with the helper, not the agent channel");
    let pid = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
    // The socket is printed before the fixture's final exec: wait for that executable before pinning its identity.
    let start = std::time::Instant::now();
    let process = loop {
        match crate::process::identity(pid) {
            Ok(process) if std::path::Path::new(&process.executable).file_name() == Some(std::ffi::OsStr::new("cat")) => break process,
            Ok(_) => {},
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => panic!("the forwarded session's process: {error}"),
        }
        assert!(start.elapsed() < Duration::from_secs(3), "the forwarded session reaches its final executable");
        std::thread::sleep(Duration::from_millis(5));
    };
    drop(agent);
    let start = std::time::Instant::now();
    while crate::process::identity(pid).ok().as_ref() == Some(&process) {
        assert!(start.elapsed() < Duration::from_secs(3)); std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// Upstream SSHConfigurationTests/testCommandDependentMatchRulesAreCheckedOnTheGeneratedLoginAndReconnect:
/// preserve ordered options and unknown keys, and ignore only options that this actual invocation sets itself.
#[test]
#[cfg(feature = "local")]
fn a_generated_master_must_resolve_to_the_approved_connection() {
    use crate::ssh::LoginKind::{Initial, Reconnect, SilentReconnect};
    let approved = "user sam\ncontrolmaster false\nrequesttty auto\nsendenv LANG\n";
    let actual = "user sam\ncontrolmaster true\nrequesttty force\nsendenv LANG\ncontrolpath /private/master\n";
    assert!(Initial.differences(approved, actual).is_empty());
    assert_eq!(Initial.differences("user sam\nidentityfile a\nidentityfile b\n",
        "user sam\nidentityfile b\nidentityfile a\nproxyjump j\n"), ["identityfile", "proxyjump"]);
    let approved = "user sam\nsessiontype default\nforkafterauthentication no\nstdinnull no\nbatchmode no\nconnecttimeout none\n";
    let actual = "user sam\nsessiontype none\nforkafterauthentication yes\nstdinnull yes\nbatchmode yes\nconnecttimeout 10\n";
    // The current helper's initial master already sets -N, unlike upstream's old exec-session login.
    assert_eq!(Initial.differences(approved, actual), ["batchmode", "connecttimeout", "forkafterauthentication", "stdinnull"]);
    assert_eq!(Reconnect.differences(approved, actual), ["batchmode", "connecttimeout"]);
    assert!(SilentReconnect.differences(approved, actual).is_empty());
    assert!(Initial.differences("User sam\n", "user sam\r\n").is_empty());
    let reason = Initial.refusal("hostname shell\nuser sam\nport 22\n", Some("hostname transport\nuser other\nport 1\n")).unwrap();
    assert!(reason.contains("(hostname, port, user)"), "{reason}");
    assert!(Initial.refusal(approved, None).unwrap().contains("could not be read"));
    assert!(Initial.refusal(approved, Some(approved)).is_none());
    assert!(Initial.refusal("", Some("a 1\nb 2\nc 3\nd 4\ne 5\n")).unwrap().contains("(a, b, c, d, …)"));
}

#[test]
#[cfg(feature = "local")]
fn login_scope_preserves_route_account_and_configuration_order() {
    use crate::ssh::{configuration, invocation};
    use messages::api::SshDestination;
    let executable = "/usr/bin/ssh";
    let args = ["ssh", "-F", "/dev/null", "-l", "user", "-p2222", "alias"].map(String::from);
    let expected = SshDestination { executable: executable.into(), destination: "alias".into(), options: ["-F", "/dev/null", "-l", "user", "-p", "2222"].map(String::from).to_vec(), account: None, configuration_fingerprint: None };
    assert_eq!(invocation(executable, &args), Some(expected.clone()));
    for flags in [vec!["ssh", "-N", "alias"], vec!["ssh", "-G", "alias"], vec!["ssh", "-T", "alias"], vec!["ssh", "alias", "true"]] {
        assert_eq!(invocation(executable, &flags.into_iter().map(String::from).collect::<Vec<_>>()), None);
    }
    let scope = "hostname server\nuser user\nport 2222\nproxyjump jump\nproxycommand none\nhostkeyalias server\n";
    let digest = messages::sha256::hash(scope.trim_end().as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>();
    let resolved = SshDestination { account: Some("user".into()), configuration_fingerprint: Some(digest), ..expected.clone() };
    assert_eq!(configuration(expected.clone(), &format!("{scope}requesttty yes\nclearallforwardings yes\n")), resolved);
    assert_eq!(configuration(expected.clone(), "hostname server\nport 2222\n"), expected);
}

/// Where ssh connects directly (`ssh -G`, resolved without connecting): the host UDP goes to. Upstream's master reuse
/// (docs/security.md) forbids a second connection with `ProxyCommand=/usr/bin/false`: that is no hop. A real ProxyCommand
/// or a ProxyJump is one, and this side has no address of the host's.
#[test]
#[cfg(feature = "local")]
fn the_peer_is_where_ssh_connects_directly() {
    let ssh = ["/usr/bin/ssh", "-F", "/dev/null", "-p", "2222"].map(String::from);
    let with = |option: &str| [&ssh[..], &[option.to_string()]].concat();
    let direct = Ok(std::net::IpAddr::from([127, 0, 0, 1]));
    let got = ["-oBatchMode=yes", "-oProxyCommand=/usr/bin/false", "-oProxyCommand=nc %h %p", "-oProxyJump=jump"].map(|option| crate::ssh::peer(&with(option), "127.0.0.1"));
    let hop = Err(crate::relay::MULTIHOP.to_string());
    assert_eq!(got, [direct.clone(), direct, hop.clone(), hop]);
}

/// Where ssh connects that this side cannot tell is no hop: why comes back (UDP mode `udp` refuses it): ssh -G fails,
/// or the host has no address of ssh's AddressFamily.
#[test]
#[cfg(feature = "local")]
fn a_peer_ssh_cannot_tell_says_why() {
    let ssh = ["/usr/bin/ssh", "-F", "/dev/null"].map(String::from);
    let got = [vec!["/usr/bin/false".to_string()], [&ssh[..], &["-oAddressFamily=inet6".to_string()]].concat()].map(|prefix| crate::ssh::peer(&prefix, "127.0.0.1"));
    assert_eq!(got, [Err("ssh -G does not say where it connects".to_string()), Err("127.0.0.1 has no address of ssh's AddressFamily".to_string())]);
}

#[test]
#[cfg(feature = "local")]
fn configuration_is_resolved_without_connecting_and_is_owned_until_reaped() {
    use crate::ssh::Configuration;
    let args = ["ssh", "-F", "/dev/null", "-l", "user", "-p", "2222", "-o", "HostName=server", "alias"].map(String::from);
    let mut read = Configuration::new("/usr/bin/ssh", &args, 0).unwrap();
    let mut now = 0;
    let got = loop {
        if let Some(scope) = read.step(now) { break scope; }
        crate::io::wait(&read.fds(), Some(10));
        now += 10;
    };
    let stdout = std::process::Command::new("/usr/bin/ssh").arg("-G").args(&args[1..]).output().unwrap();
    assert!(stdout.status.success());
    let expected = crate::ssh::configuration(crate::ssh::invocation("/usr/bin/ssh", &args).unwrap(), &String::from_utf8(stdout.stdout).unwrap());
    assert_eq!(got, expected);
    assert!(read.reaped());
}

/// `ssh -G` that has exited while its output is still open elsewhere (a process forked meanwhile holds the pipe, here
/// one it leaves behind) is read to its end, not given up at its exit.
#[test]
#[cfg(feature = "local")]
fn configuration_is_read_to_its_end_after_the_exit() {
    use crate::ssh::Configuration;
    let args = ["ssh", "-F", "/dev/null", "-l", "user", "-p", "2222", "-o", "HostName=server", "alias"].map(String::from);
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", "(sleep 0.3) & exec /usr/bin/ssh -G -o ClearAllForwardings=no \"$@\"", "sh"]).args(&args[1..]);
    let mut read = Configuration::start(command, crate::ssh::invocation("/usr/bin/ssh", &args).unwrap(), 0).unwrap();
    let mut now = 0;
    let got = loop {
        if let Some(scope) = read.step(now) { break scope; }
        crate::io::wait(&read.fds(), Some(10));
        now += 10;
    };
    let stdout = std::process::Command::new("/usr/bin/ssh").arg("-G").args(&args[1..]).output().unwrap();
    assert_eq!(got, crate::ssh::configuration(crate::ssh::invocation("/usr/bin/ssh", &args).unwrap(), &String::from_utf8(stdout.stdout).unwrap()));
}

/// `ssh -G` that ended before its exit could be watched (a busy machine) is read like any other.
#[test]
#[cfg(feature = "local")]
fn a_configuration_that_ended_before_it_was_watched_is_read() {
    use crate::ssh::Configuration;
    use std::{os::unix::process::CommandExt, process::{Command, Stdio}};
    let args = ["ssh", "-F", "/dev/null", "-l", "user", "-p", "2222", "-o", "HostName=server", "alias"].map(String::from);
    let scope = crate::ssh::invocation("/usr/bin/ssh", &args).unwrap();
    let stdout = Command::new("/usr/bin/ssh").arg("-G").args(&args[1..]).output().unwrap().stdout;
    let child = Command::new("/usr/bin/ssh").arg("-G").args(&args[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).process_group(0).spawn().unwrap();
    let reactor = crate::reactor::Reactor::new().unwrap();
    if let Some(exit) = reactor.ours(child.id()).unwrap() { while !exit.matches(reactor.wait().unwrap()) {} }
    let mut read = Configuration::of(child, scope.clone(), 0).unwrap();
    let mut now = 0;
    let got = loop {
        if let Some(scope) = read.step(now) { break scope; }
        crate::io::wait(&read.fds(), Some(10));
        now += 10;
    };
    assert_eq!(got, crate::ssh::configuration(scope, &String::from_utf8(stdout).unwrap()));
}

/// Upstream SSHTransportTests.testMasterKeepaliveFollowsTheConnectionsOwnOptions (2dc162c9
/// DispatchTests/SSHTransportTests.swift:601-647), for the master the helper's login now starts: the keepalive comes after
/// the connection's own options, so OpenSSH (first value wins) keeps a user's own, and is left out when the connection's
/// `ssh -G` sets an interval. `ssh -G` resolves without connecting.
#[test]
#[cfg(feature = "local")]
fn master_keepalive_follows_the_connections_own_options() {
    use crate::ssh::keepalive;
    let resolved = |options: &[&str]| {
        let output = std::process::Command::new("/usr/bin/ssh").arg("-G").args(options).arg("example.invalid").output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        let fields: Vec<_> = text.lines().filter(|line| line.starts_with("serveralive")).map(String::from).collect();
        (text, fields)
    };
    let plain = ["-F", "/dev/null"];
    let (defaults, _) = resolved(&plain);
    assert_eq!(keepalive(Some(&defaults)), ["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=8"]);
    assert_eq!(resolved(&[&plain[..], keepalive(Some(&defaults))].concat()).1, ["serveralivecountmax 8", "serveraliveinterval 15"]);
    // A user's own interval wins on the command line; ssh -G of the connection shows it, and then none is added.
    let own = [&plain[..], &["-o", "ServerAliveInterval=60"]].concat();
    assert_eq!(resolved(&[&own[..], keepalive(None)].concat()).1, ["serveralivecountmax 8", "serveraliveinterval 60"], "Without a configuration the user's -o still wins");
    let (configured, _) = resolved(&own);
    assert_eq!(keepalive(Some(&configured)), [""; 0]);
    // One from ssh_config (ssh -G prints it the same way): the user's file decides.
    assert_eq!(keepalive(Some("user sam\nserveraliveinterval 30\nserveralivecountmax 3\n")), [""; 0]);
    assert_eq!(keepalive(Some("user sam\nserveraliveinterval 0\n")).len(), 4);
    // A user's own count stays with the added interval.
    let count = [&plain[..], &["-o", "ServerAliveCountMax=2"]].concat();
    let (configured, _) = resolved(&count);
    assert_eq!(resolved(&[&count[..], keepalive(Some(&configured))].concat()).1, ["serveralivecountmax 2", "serveraliveinterval 15"]);
}

#[test]
fn questions_finish_or_withdraw_once_and_close_wakes_waiters() {
    use crate::ssh::Ask;
    use messages::api::{Call, Envelope, EnvelopeCall, EnvelopeCancel, EnvelopeResult, Outcome, SshHost, commands};
    use std::task::{Context, Waker};
    let (wake, _woken) = std::os::unix::net::UnixStream::pair().unwrap();
    let ask = Ask::new(17, Some(wake));
    assert_eq!(ask.parent(), 17);
    let mut question = ask.call::<commands::SshHost>(Vec::new());
    assert!(question.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    let sent = ask.take();
    assert_eq!(sent, vec![Envelope::Call(EnvelopeCall { route: 0, call: 0, part: commands::SshHost::PART, command: commands::SshHost::ID, params: Vec::new() })]);
    let host = SshHost::default();
    let mut bytes = Vec::new();
    commands::SshHost::write_result(&host, &mut bytes);
    ask.answer(EnvelopeResult { route: 0, call: 0, outcome: Outcome::Ok(bytes) });
    assert_eq!(question.as_mut().poll(&mut Context::from_waker(Waker::noop())).map(|r| r.unwrap()), std::task::Poll::Ready(host));
    drop(question);
    assert!(ask.take().is_empty());
    let mut question = ask.call::<commands::SshHost>(Vec::new());
    assert!(question.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    assert_eq!(ask.take().len(), 1);
    drop(question);
    assert_eq!(ask.take(), vec![Envelope::Cancel(EnvelopeCancel { route: 0, call: 1 })]);
    let mut question = ask.call::<commands::SshHost>(Vec::new());
    assert!(question.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    ask.close();
    let std::task::Poll::Ready(result) = question.as_mut().poll(&mut Context::from_waker(Waker::noop())) else { panic!("closed question still pending") };
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
}

#[test]
fn openssh_owns_argv_streams_and_lifetime() {
    let root = root("quote ' space");
    let script = root.join("ssh");
    let arguments = root.join("args");
    crate::io::executable(&script, format!("#!/bin/sh\nprintf '%s\\000' \"$@\" > {}\nfor argument in \"$@\"; do command=$argument; done\nexec /bin/sh -c \"$command\"\n", quote(arguments.to_str().unwrap())).as_bytes());
    let transport = OpenSsh::new(vec![script.display().to_string(), "-F".into(), "/dev/null".into()], "host alias".into(), Duration::ZERO).unwrap();
    duplex(&transport);
    let got = std::fs::read(&arguments).unwrap();
    let got: Vec<_> = got.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| std::str::from_utf8(s).unwrap()).collect();
    assert_eq!(got, vec!["-F", "/dev/null", "-T", "--", "host alias", "exec /bin/sh -c 'exec cat'"]);
    diagnostics(&transport);
    assert!(OpenSsh::new(vec![], "host".into(), Duration::ZERO).is_err());
    assert!(wait(OpenSsh::new(vec![root.join("missing").display().to_string()], "host".into(), Duration::ZERO).unwrap().exec("exec cat".into())).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(feature = "local")]
fn observed_ssh_keeps_the_old_shell_clone_options() {
    use messages::api::SshDestination;
    // TerminalMachineTests' SSHShell cases; unlike the launcher, clones omit tty and forwarding listeners.
    let cases: &[(&[&str], Option<(&str, &[&str])>)] = &[
        (&["ssh", "alias"], Some(("alias", &[]))),
        (&["ssh", "-tt", "-p2222", "-J", "jump", "-i", "key with ' quote", "-L8080:localhost:80", "user@server", "tmux", "-CC"],
            Some(("user@server", &["-p", "2222", "-J", "jump", "-i", "key with ' quote"]))),
        (&["ssh", "-vv", "-Tt", "-D1080", "-R", "9090:localhost:90", "--", "host", "ls", "-la"], Some(("host", &["-v", "-v"]))),
        (&["ssh", "-MS", "control", "host"], Some(("host", &["-M", "-S", "control"]))),
        (&["ssh", "-i", "--", "host"], Some(("host", &["-i", "--"]))),
        (&["ssh", "-G", "host"], None), (&["ssh", "-N", "host"], None), (&["ssh", "-T", "host"], None),
        (&["ssh", "host", "ls"], None), (&["ssh", "-p"], None), (&["ssh", "-W", "host:80", "jump"], None),
        (&["ssh", "-O", "exit", "host"], None), (&["ssh", "-t", "host", "-l", "alice"], Some(("host", &["-l", "alice"]))),
    ];
    for (args, expected) in cases {
        let args = args.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let expected = expected.map(|(host, options)| SshDestination { executable: "/usr/bin/ssh".into(), destination: host.into(),
            options: options.iter().map(|s| (*s).to_string()).collect(), account: None, configuration_fingerprint: None });
        assert_eq!(crate::ssh::invocation("/usr/bin/ssh", &args), expected, "{args:?}");
    }
    assert_eq!(crate::ssh::invocation("/usr/bin/other", &["ssh".into(), "host".into()]), None);
}

/// Upstream's testSilentLoginNeverPromptsAndTellsRefusalFromUnreachable, its fake ssh verbatim: an automatic (BatchMode)
/// login's stderr tells OpenSSH refusing it (automatic reconnect stops) from a host it did not reach (tried again), in
/// ssh's last line, as the app reads a helper's error ("code: message"); nothing said is a host not reached.
#[test]
#[cfg(feature = "local")]
fn a_silent_login_tells_a_refusal_from_an_unreachable_host() {
    use std::io::ErrorKind::{HostUnreachable, PermissionDenied};
    let root = root("silent");
    let executable = root.join("ssh-fixture");
    crate::io::executable(&executable, br#"#!/bin/sh
batch=
for argument do
  case "$argument" in
    check) exit 0 ;;
    BatchMode=*) [ -n "$batch" ] || batch=$argument ;;
  esac
  destination=$argument
done
[ "$batch" = BatchMode=yes ] || { echo 'Password:' >&2; exit 3; }
case "$destination" in
  refused) echo 'Warning: Permanently added refused (ED25519) to the list of known hosts.' >&2
           echo 'test@refused: Permission denied (publickey,password).' >&2; exit 255 ;;
  unreachable) echo 'ssh: connect to host unreachable port 22: Connection refused' >&2; exit 255 ;;
esac
exit 0
"#);
    let errors = root.join("errors");
    let login = |destination: &str| {
        let status = std::process::Command::new(&executable).args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "BatchMode=no", destination])
            .stderr(std::fs::File::create(&errors).unwrap()).status().unwrap();
        if status.success() { return Ok(()) }
        let error = crate::ssh::failure(&std::fs::read(&errors).unwrap(), destination);
        Err((error.kind(), error.to_string()))
    };
    let silent = crate::ssh::failure(b"", "host");
    assert_eq!((["ready", "refused", "unreachable"].map(login), (silent.kind(), silent.to_string())), ([
        Ok(()),
        Err((PermissionDenied, "refused: test@refused: Permission denied (publickey,password).".into())),
        Err((HostUnreachable, "unreachable: ssh: connect to host unreachable port 22: Connection refused".into())),
    ], (HostUnreachable, "unreachable: SSH could not reach host.".into())));
    std::fs::remove_dir_all(root).unwrap();
}

/// A command riding an authenticated master never dials a connection of its own (upstream SSHTransportTests
/// testBootstrapUsesAuthenticatedMasterAndNeverRedialsAfterLoss): with the master gone, ssh fails without running the
/// command, and the host's port never sees a connection.
#[test]
fn a_command_riding_a_lost_master_never_dials() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let master = std::env::temp_dir().join(format!("riding-{}-gone", std::process::id()));
    let output = std::process::Command::new("ssh").args(crate::ssh::riding(master.to_str().unwrap()))
        .args(["-p", &port, "127.0.0.1", "printf SHOULD_NOT_RUN"]).output().unwrap();
    let dialed = listener.accept().map(|_| true).unwrap_or_else(|error| { assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock); false });
    assert_eq!((output.status.success(), output.stdout, dialed), (false, Vec::new(), false));
}

/// SSHConfigurationIntegration's reconnect carries an alias in its original -F file; the private channel cannot
/// resolve that alias through its -F /dev/null. The original login locates UDP without changing channel options.
#[test]
#[cfg(feature = "local")]
fn a_reconnect_locates_udp_with_the_original_login_configuration() {
    let root = root("reconnect peer");
    std::fs::write(root.join("config"), "Host fixture-alias\n  HostName 127.0.0.1\n  User user\n").unwrap();
    let login = ["/usr/bin/ssh", "-F", "./config"].map(String::from).to_vec();
    let channel = ["/bin/sh", "-c", "printf channel", "ssh"].map(String::from).into_iter()
        .chain(crate::ssh::riding("/run/fixture-master").map(String::from)).collect();
    let provider = crate::ssh::Provider::default().with_session(Default::default(), Some(root.clone()), Some(login));
    let params = messages::api::SshOpenParams { destination: "fixture-alias".into(),
        transport: messages::api::SshTransport::Openssh(messages::api::SshTransportOpenssh { command: channel }), ..Default::default() };
    let transport = (provider.open)(&params, Default::default()).unwrap();
    let channel = crate::ssh::Stop::default().run(transport.exec("true".into())).unwrap();
    assert_eq!(channel.peer.as_ref().unwrap(), &"127.0.0.1".parse::<std::net::IpAddr>().unwrap());
    drop(channel);
    std::fs::remove_dir_all(root).unwrap();
}

/// Upstream SSHShellParseTests: a typed login is read as OpenSSH reads it, options after the destination too
/// (unless `--` came first), and a destination's `user@` wins over a later `-l`.
#[test]
#[cfg(feature = "local")]
fn observed_ssh_reads_options_after_the_destination() {
    let parse = |line: &str| crate::ssh::invocation("/usr/bin/ssh", &line.split(' ').map(String::from).collect::<Vec<_>>());
    let options = |line: &str| parse(line).map(|d| d.options);
    let strings = |values: &[&str]| Some(values.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
    assert_eq!(options("ssh -l alice nightly"), strings(&["-l", "alice"]));
    assert_eq!(options("ssh -p 2222 -lalice nightly"), strings(&["-p", "2222", "-l", "alice"]));
    assert_eq!(parse("ssh nightly").map(|d| d.destination), Some("nightly".into()));
    let shell = parse("ssh nightly -l alice").unwrap();
    assert_eq!((shell.destination.as_str(), shell.options.clone()), ("nightly", vec!["-l".to_string(), "alice".into()]));
    assert_eq!(options("ssh -4 nightly -p 2222 -luser -A"), strings(&["-4", "-p", "2222", "-l", "user", "-A"]));
    assert_eq!(options("ssh nightly -L 8080:localhost:80"), strings(&[]), "Forwarding is not carried to clones");
    assert_eq!(options("ssh -t nightly -l alice top"), strings(&["-l", "alice"]), "-t: a login running a command");
    // OpenSSH keeps the first user it reads; Dispatch's command puts the options first, so a later -l is dropped.
    assert_eq!(options("ssh alice@nightly -l bob"), strings(&[]));
    assert_eq!(options("ssh -l bob alice@nightly"), strings(&["-l", "bob"]), "Before it, -l wins and stays");
    assert_eq!(options("ssh alice@nightly -l bob -p 2222"), strings(&["-p", "2222"]));
    for line in ["ssh nightly ls", "ssh nightly -l alice ls", "ssh nightly -- -l alice", "ssh -- nightly -l alice", "ssh nightly -N",
                 "ssh nightly -G", "ssh nightly -O exit", "ssh nightly -l", "ssh -T nightly"] {
        assert_eq!(parse(line), None, "{line}");
    }
}

/// The enhanced interactive channel keeps OpenSSH's close reporting, including -q / LogLevel suppression.
#[test]
fn a_closed_interactive_channel_reports_the_resolved_host_unless_quiet() {
    for level in ["QUIET", "FATAL", "ERROR", "quiet"] {
        assert_eq!(crate::ssh::closed_notice(&format!("hostname actual.example\nloglevel {level}\n")), None);
    }
    for level in ["INFO", "VERBOSE", "DEBUG", "DEBUG3"] {
        assert_eq!(crate::ssh::closed_notice(&format!("hostname actual.example\nuser someone\nloglevel {level}\n")),
            Some("Shared connection to actual.example closed.\r\n".into()));
    }
    assert_eq!(crate::ssh::closed_notice("hostname 2001:db8::2\nloglevel INFO\n"), Some("Shared connection to 2001:db8::2 closed.\r\n".into()));
    assert_eq!(crate::ssh::closed_notice("loglevel INFO\n"), None);
}
