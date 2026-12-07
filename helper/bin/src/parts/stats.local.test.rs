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
