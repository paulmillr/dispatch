//! The stats part end to end: `dispatch-helper local` as its own process (its parts, parts.rs `all`: the instance they
//! share reads this host's stats in workers it runs as its own executable), the app here on its standard streams.
use dispatch_helper::surface::envelopes;
use messages::api::{self, Call, Envelope, EnvelopeCall, EnvelopeResult, Outcome, StatsGetParams, commands, notify};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PART: u16 = commands::StatsGet::PART;

/// The app's stats.get: its empty result, then one send of this host's three reads (the instance has every grant), in
/// the order of the part's notifications, whole (the app's link loses nothing), the processes what the app shows.
#[test]
fn a_get_sends_the_three_reads() {
    if isolation::isolated() { return; }
    let root = std::env::temp_dir().join(format!("dispatch-helper-stats-{}", std::process::id()));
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut to, mut from) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let get = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: PART, command: commands::StatsGet::ID, params: StatsGetParams::default().encoded() });
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| get.write(out));
    to.write_all(&bytes).unwrap();
    // Its envelopes about the call and the part (the other parts' are theirs).
    let (start, mut buffer, mut got) = (Instant::now(), Vec::new(), Vec::new());
    let mine = |e: &Envelope| matches!(e, Envelope::Result(r) if r.call == 1) || matches!(e, Envelope::Notify(n) if n.part == PART);
    for _ in 0.. {
        if got.len() == 4 || start.elapsed() > Duration::from_secs(30) {
            break;
        }
        if !dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 {
            continue;
        }
        let mut chunk = vec![0; 1 << 16];
        let n = from.read(&mut chunk).unwrap();
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..n]);
        got.extend(envelopes(&mut buffer).unwrap().into_iter().filter(mine));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(got.first(), Some(&Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(Vec::new()) })));
    let sent: Vec<(u64, u16, u16, Option<notify::Stats>)> = got[1..].iter().map(|e| match e {
        Envelope::Notify(n) => (n.route, n.part, n.notify, match api::Notify::read(n.part, n.notify, &n.data) {
            Some(api::Notify::Stats(value)) => Some(value),
            _ => None,
        }),
        other => panic!("a second result: {other:?}"),
    }).collect();
    let shape: Vec<(u64, u16, u16, bool)> = sent.iter().map(|(route, part, id, value)| (*route, *part, *id, value.is_some())).collect();
    assert_eq!(shape, [(0, PART, 0, true), (0, PART, 1, true), (0, PART, 2, true)]);
    // The processes are what the app shows: as many as `shown` keeps of them (at most 3 by CPU and 3 by memory).
    for value in sent.into_iter().filter_map(|(_, _, _, value)| value) {
        if let notify::Stats::Processes(processes) = value {
            assert_eq!(statistics::shown(processes.clone()), processes);
        }
    }
}

/// A helper of the home `root/home`, asked for its host's history; ended when dropped.
struct Asked { child: std::process::Child, buffer: Vec<u8>, call: u64 }
impl Drop for Asked { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); } }
impl Asked {
    fn command(root: &std::path::Path, argument: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"));
        // DISPATCH_STATS_RECORDER: a helper whose home is not the account's own leaves no recorder behind otherwise.
        command.arg(argument).current_dir(root).env_clear().env("HOME", root.join("home")).env("DISPATCH_STATS_RECORDER", "1")
            .env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/bash").env("TERM", "xterm-256color");
        command
    }
    fn start(root: &std::path::Path) -> Self {
        Self { child: Self::command(root, "local").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap(), buffer: Vec::new(), call: 0 }
    }
    fn history(&mut self) -> Vec<api::StatsPoint> {
        self.call += 1;
        let call = self.call;
        let mut bytes = Vec::new();
        let ask = Envelope::Call(EnvelopeCall { route: 0, call, part: PART, command: commands::StatsHistory::ID, params: api::StatsHistoryParams::default().encoded() });
        messages::wire::sized(&mut bytes, |out| ask.write(out));
        self.child.stdin.as_mut().unwrap().write_all(&bytes).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            let from = self.child.stdout.as_mut().unwrap();
            if !dispatch_helper::io::wait(&[(from.as_raw_fd(), false)], Some(100))[0].0 { continue }
            let mut chunk = vec![0; 1 << 16];
            let count = from.read(&mut chunk).unwrap();
            assert!(count > 0, "the helper ended");
            self.buffer.extend_from_slice(&chunk[..count]);
            for envelope in envelopes(&mut self.buffer).unwrap() {
                match envelope {
                    Envelope::Result(EnvelopeResult { call: of, outcome: Outcome::Ok(bytes), .. }) if of == call => return api::StatsHistory::decode(&bytes).unwrap().points,
                    Envelope::Result(result) if result.call == call => panic!("{result:?}"),
                    _ => {}
                }
            }
        }
        panic!("no answer to stats.history");
    }
}

/// The recorders running this test's build, by pid.
fn recorders() -> Vec<String> {
    let output = Command::new("/bin/ps").args(["-axo", "pid=,command="]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).lines().filter(|line| line.contains(env!("CARGO_BIN_EXE_dispatch-helper")) && line.ends_with("stats-record"))
        .map(|line| line.split_whitespace().next().unwrap().to_owned()).collect()
}

/// A host's history goes on without a helper: the next one, a new connection's, has at once what was recorded before it
/// and since the last one ended. Uninstalling ends the recorder.
#[test]
fn the_history_outlives_the_helper_that_started_it() {
    if isolation::isolated() { return; }
    // Short: a socket's path has room for about 100 bytes on a Mac.
    let root = std::path::PathBuf::from(format!("/tmp/dispatch-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    let others = recorders();
    let start = Instant::now();
    let mut first = Asked::start(&root);
    while first.history().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(20), "nothing was recorded");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(first);
    std::thread::sleep(Duration::from_millis(500));
    let points = Asked::start(&root).history();
    let oldest = points.first().expect("the points from before this helper");
    assert!(oldest.age >= 500, "{oldest:?}");
    assert!([oldest.cpu, oldest.memory].iter().all(|n| n.is_some_and(|n| (0.0..=100.0).contains(&n))), "{oldest:?}");

    let output = Asked::command(&root, "uninstall").output().unwrap();
    let left = root.join("home/.dispatch");
    assert!(output.status.success() && !left.exists(), "{output:?}");
    // The recorder ends, also one the last helper was just starting, and nothing makes the folder again.
    let start = Instant::now();
    while recorders().iter().any(|pid| !others.contains(pid)) {
        assert!(start.elapsed() < Duration::from_secs(5), "a recorder is left");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!left.exists());
    let _ = std::fs::remove_dir_all(&root);
}
