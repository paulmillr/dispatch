use super::*;

/// A terminal answer is dropped only when its asker is known to be no longer the foreground; when the foreground cannot
/// be read it is written, as a program still waiting for it would otherwise wait forever.
#[test]
fn answers_are_dropped_only_for_an_asker_known_gone() {
    let unreadable = || Some(Err(io::ErrorKind::NotConnected.into()));
    assert!(stale(Some(7), Some(Ok(8))), "asker no longer the foreground: dropped");
    assert!(!stale(Some(7), Some(Ok(7))), "asker still the foreground: written");
    assert!(!stale(Some(7), unreadable()), "foreground unreadable: written");
    assert!(!stale(Some(7), None), "no terminal of ours: written");
    assert!(!stale(None, Some(Ok(8))), "typed input: written");
}

/// A pane's text screen is read once per terminal version: readers get the same one (and parse it once) until the
/// terminal changes, then the new text.
#[test]
fn a_pane_reads_its_screen_again_only_once_the_terminal_changed() {
    let mut pane = Pane::showing(term::Term::new(term::Config { cols: 10, rows: 2, ..Default::default() }));
    let _ = pane.term.feed(b"hello");
    let first = pane.screen();
    assert!(std::rc::Rc::ptr_eq(&first, &pane.screen()), "an unchanged terminal: the same screen");
    assert_eq!(first.text, "hello     \n          ");
    let _ = pane.term.feed(b"!");
    let second = pane.screen();
    assert!(!std::rc::Rc::ptr_eq(&first, &second));
    assert_eq!((second.text.as_str(), second.cursor), ("hello!    \n          ", (6, 0)));
}

/// Grok offers a next message in its empty prompt after each turn: read as typed text, it held every message of Chat's back.
#[test]
fn words_a_program_offers_in_its_box_are_no_typed_text() {
    // `before` is typed, `offered` italic from the cursor on.
    let row = |before: &str, offered: &str, after: &str| {
        let mut term = term::Term::new(term::Config { cols: 40, rows: 1, ..Default::default() });
        let _ = term.feed(format!("{before}\x1b7\x1b[3m\x1b[38;2;88;88;88m{offered}\x1b[0m{after}\x1b8").as_bytes());
        shown(&term).text.trim_end().to_owned()
    };
    let blank = |text: &str| " ".repeat(text.len());
    assert_eq!(row("│ ❯ ", "run the tests", "   │"), format!("│ ❯ {}   │", blank("run the tests")));
    assert_eq!(row("│ ❯ run", " the tests", "   │"), format!("│ ❯ run{}   │", blank(" the tests")), "the rest of what is typed");
    assert_eq!(row("│ ❯ ", "", "run the tests   │"), "│ ❯ run the tests   │", "typed, the cursor at its start");
    assert_eq!(row("│ ❯ ", "run the tests", " now   │"), "│ ❯ run the tests now   │", "not all of it offered");
    assert_eq!(row("❯ ", "run the tests", ""), "❯", "a bare prompt");
    assert_eq!(row("❯ run", " the tests", ""), "❯ run");
    assert_eq!(row("> ", "run the tests", ""), "> run the tests", "neither");
}

/// A typed launch in a terminal a multiplexer started (a tmux pane: not this helper's child) reaches this helper on the
/// hook endpoint of the terminal its server was started from, and belongs to the pane whose verified shell it descends
/// from on that shell's terminal: without it the launch could not configure its agent's hooks, and a Claude Code that
/// waited on a dialog was never found.
#[test]
fn a_multiplexer_terminals_launch_reaches_its_origins_hook_endpoint() {
    use messages::api::{self,Call,Outcome,commands};
    use std::time::{Duration,Instant};
    let mut native = Native::new(false, &crate::tape::Tape::default()).unwrap();
    let reservation = native.hooks.reserve().expect("a hook endpoint");
    // The pane's shell, which is the launch here: this test binary again on a terminal of its own, given what the
    // pane is given.
    let (master, path) = interop::sys::pty().unwrap();
    // Its output read as a terminal's would be: Darwin reaps a session leader only once its terminal's output is read.
    let mut master = std::fs::File::from(master);
    std::thread::spawn(move || { let mut sink = [0; 4096]; while matches!(std::io::Read::read(&mut master, &mut sink), Ok(n) if n > 0) {} });
    let side = || std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "native::tests::a_launch_asks_its_terminals_hook_endpoint", "--ignored"])
        .stdin(side()).stdout(side()).stderr(side());
    reservation.environment(&mut command);
    // The terminal the multiplexer's server was started from: this process stands for its shell.
    native.hooks.insert(3, crate::process::identity(std::process::id()).unwrap(), reservation).unwrap();
    let mut child = interop::sys::controlled(&mut command).spawn().unwrap();
    // As process::spawned, for a child of this very image: its new arguments say its exec finished.
    let launched = Instant::now() + Duration::from_secs(5);
    let shell = loop {
        if let Ok(process) = crate::process::identity(child.id()) && crate::process::arguments(&process).is_ok_and(|a| a.iter().any(|a| a == "--ignored")) { break process }
        assert!(Instant::now() < launched, "the launch finishes its exec");
        std::thread::sleep(Duration::from_millis(1));
    };
    let owners = [(5, shell.clone())];
    let deadline = Instant::now() + Duration::from_secs(10);
    let request = loop {
        native.hooks.step(&owners).unwrap();
        if let Some(request) = native.hooks.take(commands::ChatSetup::PART).pop() { break request }
        if Instant::now() >= deadline || child.try_wait().unwrap().is_some() { let _ = child.kill(); panic!("the launch never reached the endpoint") }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!((request.pane, &request.owner, &request.source), (5, &shell, &shell), "the launch belongs to the pane whose shell it descends from");
    native.hooks.reply(request.connection, Outcome::Ok(api::ChatSetup::default().encoded())).unwrap();
    let status = loop {
        native.hooks.step(&owners).unwrap();
        if let Some(status) = child.try_wait().unwrap() { break status }
        if Instant::now() >= deadline { let _ = child.kill(); panic!("the launch got no answer") }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "the launch read its answer");
}

/// The launch of the test above, which runs it: asks the endpoint its terminal's environment names.
#[test]
#[ignore]
fn a_launch_asks_its_terminals_hook_endpoint() {
    use messages::api::{self,Call,EnvelopeCall,Outcome,commands};
    let endpoint = std::env::var_os(crate::hooks::ENDPOINT).expect("run by a_multiplexer_terminals_launch_reaches_its_origins_hook_endpoint");
    let params = api::ChatSetupParams { harness: "claude".into(), ..Default::default() };
    let call = EnvelopeCall { route: 0, call: 1, part: commands::ChatSetup::PART, command: commands::ChatSetup::ID, params: params.encoded() };
    let outcome = crate::hooks::exchange(std::path::Path::new(&endpoint), call, std::time::Duration::from_secs(10));
    assert!(matches!(outcome, Ok(Outcome::Ok(_))), "{outcome:?}");
}

/// A pane whose program wrote what nobody read ends when the helper ends it: Darwin reaps a session leader only once its
/// terminal's output is read or its master closed, so ending (kill, then wait) with the master still open waited
/// forever, and a helper dropping such a pane (its own end, a failed creation) froze. Bounded here so that the old
/// hang fails instead of stalling the suite.
#[test]
fn a_pane_with_unread_output_ends_when_dropped() {
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut native = Native::new(false, &crate::tape::Tape::default()).unwrap();
        let parent = native.backend;
        let created = native.create(&api::MuxCreateParams { parent, command: Some("/bin/sh -c 'printf unread; exec /bin/cat'".into()), ..Default::default() },
            1, &crate::startup::Integration::default()).unwrap();
        let pid = native.panes[&created.pane].pid().unwrap();
        // Its output is written (and unread) before it is ended.
        let written = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::process::identity(pid).map_or(true, |p| !p.executable.ends_with("/cat")) && std::time::Instant::now() < written {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(native);
        done.send(pid).unwrap();
    });
    let pid = ended.recv_timeout(std::time::Duration::from_secs(20)).expect("dropping the pane ends and reaps its program");
    assert!(crate::process::identity(pid).is_err(), "its program is gone");
}

fn periodic_idle_fixture() -> (Native, u16, crate::process::Snapshot) {
    let tape = crate::tape::Tape::default();
    let mut native = Native::new(false, &tape).unwrap();
    native.idle = Some(crate::process::idle::Worker::new(tape, "test/idle".into()));
    let id = native.model.create("test/idle-pane", Body::Pane(mux::Pane::default()));
    let process = api::SshProcess { pid: 7, ..Default::default() };
    let mut pane = Pane::external(String::new(), 80, 24);
    pane.identity = Some(process.clone());
    native.panes.insert(id, pane);
    let sample = crate::process::Snapshot { process, tty: 1, group: 7, foreground: 7, parent: 1, uid: 501 };
    native.inspect(id, sample.process.clone()).unwrap();
    (native, id, sample)
}

/// The shell remains on the same screen and at the same process identity: a transient lost read is not a cache hit.
#[test]
fn a_lost_periodic_idle_observation_retries_next_sample() {
    let (mut native, id, sample) = periodic_idle_fixture();
    let first = native.panes[&id].checking.unwrap();
    let idle = native.idle.as_mut().unwrap();
    idle.fixture_reply(first, Err(io::ErrorKind::NotFound.into()));
    native.panes.get_mut(&id).unwrap().finish_idle(idle);
    assert_eq!(native.panes[&id].busy, None, "no answer until the process was checked");
    native.inspect(id, sample.process.clone()).unwrap();
    assert!(native.panes[&id].checking.is_none(), "do not resample during the same round");
    native.sample += 350;
    native.inspect(id, sample.process.clone()).unwrap();
    let fresh = native.panes[&id].checking.expect("the next round asks for a fresh observation");
    assert_ne!(fresh, first);
    let idle = native.idle.as_mut().unwrap();
    idle.fixture_reply(fresh, Ok((sample, true)));
    native.panes.get_mut(&id).unwrap().finish_idle(idle);
    assert_eq!(native.panes[&id].busy, Some(false));
}

/// Trust a successful periodic result, idle or busy, for the unchanged snapshot, not for new output.
#[test]
fn a_successful_periodic_idle_observation_is_cached_until_change() {
    for idle_result in [false, true] {
        let (mut native, id, sample) = periodic_idle_fixture();
        let first = native.panes[&id].checking.unwrap();
        let idle = native.idle.as_mut().unwrap();
        idle.fixture_reply(first, Ok((sample.clone(), idle_result)));
        native.panes.get_mut(&id).unwrap().finish_idle(idle);
        native.sample += 350;
        native.inspect(id, sample.process.clone()).unwrap();
        assert!(native.panes[&id].checking.is_none(), "unchanged snapshots use the successful result");
        assert_eq!(native.panes[&id].busy, Some(!idle_result));
        let _ = native.panes.get_mut(&id).unwrap().term.feed(b"new output");
        native.inspect(id, sample.process.clone()).unwrap();
        assert!(native.panes[&id].checking.is_some(), "new output admits a new observation");
    }
}

/// An asynchronous idle result cannot certify terminal output added after that result was requested.
#[test]
fn a_periodic_idle_observation_does_not_certify_new_output() {
    let (mut native, id, sample) = periodic_idle_fixture();
    let old = native.panes[&id].checking.unwrap();
    let _ = native.panes.get_mut(&id).unwrap().term.feed(b"new output");
    let idle = native.idle.as_mut().unwrap();
    idle.fixture_reply(old, Ok((sample.clone(), true)));
    native.panes.get_mut(&id).unwrap().finish_idle(idle);
    assert_eq!(native.panes[&id].busy, None, "no idle status from the old screen");

    native.sample += 350;
    native.inspect(id, sample.process.clone()).unwrap();
    let new = native.panes[&id].checking.unwrap();
    assert_ne!(old, new);
    let idle = native.idle.as_mut().unwrap();
    idle.fixture_reply(new, Ok((sample, true)));
    native.panes.get_mut(&id).unwrap().finish_idle(idle);
    assert_eq!(native.panes[&id].busy, Some(false));
}

/// If discovery already noticed the new screen while a check was pending, dropping that check must let discovery run again.
#[test]
fn a_superseded_periodic_idle_observation_reopens_discovery_once() {
    let (mut native, id, sample) = periodic_idle_fixture();
    native.tmux.initialize(&crate::tape::Tape::default(), Some(std::ffi::OsStr::new("/nonexistent"))).unwrap();
    native.model.commit();
    let old = native.panes[&id].checking.unwrap();
    let _ = native.panes.get_mut(&id).unwrap().term.feed(b"new output");
    // The sample for that output has already advanced and its caller saw the pending check.
    native.seen = native.changes();
    native.sample = 350;
    native.inspect(id, sample.process.clone()).unwrap();
    assert_eq!(native.panes[&id].checking, Some(old));
    let observed = native.observation();
    native.idle.as_mut().unwrap().fixture_reply(old, Ok((sample, true)));
    native.begin();
    native.step(200).unwrap();
    assert_eq!(native.observation(), observed, "the next normal sample admits the retry");
    native.begin();
    native.step(350).unwrap();
    assert_ne!(native.observation(), observed, "the expired check reopens discovery even without more output");
    let retried = native.observation();
    native.begin();
    native.step(700).unwrap();
    assert_eq!(native.observation(), retried, "no new observation for the unchanged terminal");
}

#[cfg(target_os = "linux")]
#[test]
fn a_silent_job_exit_refreshes_a_cached_busy_display() {
    if isolation::isolated() { return; }
    use crate::value;
    struct Job(std::process::Child);
    impl Drop for Job {
        fn drop(&mut self) {
            drop(self.0.stdin.take());
            let _ = self.0.wait();
        }
    }
    let mut job = Job(Command::new("/bin/cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap());
    let child = job.0.id();
    let (mut native, id, mut shell) = periodic_idle_fixture();
    native.tmux.initialize(&crate::tape::Tape::default(), Some(std::ffi::OsStr::new("/nonexistent"))).unwrap();
    native.model.commit();
    shell.process.executable = "/bin/bash".into();
    let make_observation = |child: Option<u32>| {
        let facts = || value::bytes(&crate::process::encode(&shell));
        let pids = |pids: Vec<u32>| value::list(pids.into_iter().map(|pid| value::unsigned(pid.into())).collect());
        let jobs = value::map(vec![
            ("state", value::text("S")), ("running", value::null()),
            ("children", pids(child.into_iter().collect())),
            ("terminal", pids(std::iter::once(shell.process.pid).chain(child).collect())),
        ]);
        value::map(vec![("uid", value::unsigned(shell.uid.into())), ("before", facts()), ("after", facts()),
            ("arguments", value::list(vec![value::text("-bash"), value::text("-il")])),
            ("jobs", value::bytes(&jobs.encoded()))]).encoded()
    };
    // Replace the initial fake owner's ask with the same pane's interactive Bash; its observation uses the real worker decoder.
    let initial = native.panes[&id].checking.unwrap();
    native.idle.as_mut().unwrap().fixture_reply(initial, Err(io::ErrorKind::NotFound.into()));
    native.begin();
    native.step(0).unwrap();
    native.sample = 350;
    native.inspect(id, shell.process.clone()).unwrap();
    let token = native.panes[&id].checking.unwrap();
    native.idle.as_mut().unwrap().fixture_observation(token, shell.process.clone(), make_observation(Some(child)));
    native.begin();
    native.step(350).unwrap();
    assert_eq!(native.panes[&id].busy, Some(true), "a real job keeps the shell busy");
    let dismiss = api::command::Mux::Dismiss(api::MuxDismissParams { node: id, force: false, check: false });
    let reply = native.action(dismiss, Some(false)).unwrap();
    assert_eq!(api::MuxDismissed::decode(&reply), Some(api::MuxDismissed { closed: false, confirmation: true, detached: false }),
        "an explicit close still refuses verified busy work");
    let version = native.panes[&id].term.version();
    let epoch = native.observation();
    native.begin();
    native.step(700).unwrap();
    assert_eq!(native.observation(), epoch, "a still-running job does not reopen discovery");

    drop(job.0.stdin.take());
    assert!(job.0.wait().unwrap().success());
    native.begin();
    native.step(1050).unwrap();
    assert_eq!(native.panes[&id].term.version(), version, "the job produced no PTY output");
    assert_ne!(native.observation(), epoch, "the child exit alone reopens native discovery");
    native.inspect(id, shell.process.clone()).unwrap();
    let token = native.panes[&id].checking.expect("discovery asks whether the unchanged screen is now idle");
    native.idle.as_mut().unwrap().fixture_observation(token, shell.process.clone(), make_observation(None));
    native.begin();
    native.step(1400).unwrap();
    assert_eq!(native.panes[&id].busy, Some(false), "the refresh publishes idle");
    let stable = native.observation();
    native.begin();
    native.step(1750).unwrap();
    assert_eq!(native.observation(), stable, "an unchanged idle pane does not reopen discovery");
}

/// A Mac's own new terminal runs login(1) first, but not one a test's helper starts (its startup's test root), nor a
/// command, a remote host's or another system's.
#[test]
fn only_an_untested_macs_own_new_shell_logs_in() {
    assert!(logs_in(Some("macos"), false, false, false));
    assert!(!logs_in(Some("macos"), false, false, true), "a test's terminal leaves the account's login records alone");
    assert!(!logs_in(Some("macos"), false, true, false));
    assert!(!logs_in(Some("macos"), true, false, false));
    assert!(!logs_in(Some("linux"), false, false, false));
    assert!(!logs_in(None, false, false, false));
}
