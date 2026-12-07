//! The link test: the app's surface in Swift (`LinkTestee`, over DispatchLink's `Helper`) against a helper written
//! here, over the testee's standard input and output: envelopes (`messages::api`), each after its size, both ways.
//! Each envelope the testee writes must be the script's next, byte for byte; the host answers it: results on two
//! routes (the second the one ssh.open gave back), an error, unsupported, notifications on both routes and one this
//! version does not know, an envelope variant it does not know, a call of the host's own (the app answers
//! unsupported), a call the testee cancels (its late result ignored). The testee's report is what the host sent,
//! read and written again in Swift.

use messages::api::{Call, Envelope, EnvelopeCall, EnvelopeCancel, EnvelopeNotify, EnvelopeResult, Notify, Outcome};
use messages::api::{SshEnded, SshOpenParams, SshRoute, StatsGetParams, StatsProcess, StatsProcesses, UdpCloseParams, UdpOpenParams, commands, notify};
use std::io::{Read as _, Write as _};
use std::path::Path;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn call<C: Call>(route: u64, call: u64, params: C::Params) -> Envelope {
    let command = C::command(params);
    let (part, id) = command.id();
    Envelope::Call(EnvelopeCall { route, call, part, command: id, params: command.encoded() })
}

fn result(route: u64, call: u64, outcome: Outcome) -> Envelope {
    Envelope::Result(EnvelopeResult { route, call, outcome })
}

/// What `write` writes.
fn encoded(write: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::new();
    write(&mut out);
    out
}

/// Each envelope the testee writes, in order, with the host's answer; and the report the testee must write.
fn script() -> (Vec<(Envelope, Vec<Envelope>)>, Vec<String>) {
    let open = SshOpenParams { destination: "user@host".into(), ..Default::default() };
    let first = SshRoute { route: 7, host: None, ..Default::default() };
    let opened = [7, 8].map(|route| encoded(|o| commands::SshOpen::write_result(&SshRoute { route, host: None, ..Default::default() }, o)));
    let none = encoded(|o| commands::StatsGet::write_result(&(), o));
    let failed = [Outcome::Error("no udp".into()), Outcome::Unsupported];
    let notes = [
        (0, Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 9, why: "gone".into(), refused: false }))),
        // Over 127 bytes: its size takes two bytes.
        (7, Notify::Stats(notify::Stats::Processes(StatsProcesses { rows: vec![StatsProcess { pid: 1, name: "p".repeat(300), cpu: Some(0.5), rss: None }], truncated: false }))),
        (0, Notify::Ssh(notify::Ssh::Ended(SshEnded { route: 7, why: "closing".into(), refused: false }))),
    ];
    let note = |i: usize| {
        let (route, n) = &notes[i];
        let (part, id) = n.id();
        Envelope::Notify(EnvelopeNotify { route: *route, part, notify: id, data: n.encoded() })
    };
    let steps = vec![
        (call::<commands::SshOpen>(0, 1, open.clone()), vec![note(0), result(0, 1, Outcome::Ok(opened[0].clone()))]),
        (call::<commands::StatsGet>(7, 2, StatsGetParams::default()), vec![
            note(1),
            Envelope::Notify(EnvelopeNotify { route: 7, part: 99, notify: 0, data: vec![1] }),
            Envelope::Unknown(9, vec![1, 2]),
            call::<commands::StatsGet>(0, 1, StatsGetParams::default()),
            result(7, 2, Outcome::Ok(none.clone())),
        ]),
        (result(0, 1, Outcome::Unsupported), vec![]),
        (call::<commands::UdpOpen>(0, 3, UdpOpenParams::default()), vec![result(0, 3, failed[0].clone())]),
        (call::<commands::UdpClose>(0, 4, UdpCloseParams { port: 60001, ..Default::default() }), vec![result(0, 4, failed[1].clone())]),
        (call::<commands::SshClose>(0, 5, first), vec![note(2)]),
        (Envelope::Cancel(EnvelopeCancel { route: 0, call: 5 }), vec![result(0, 5, Outcome::Error("cancelled".into()))]),
        (call::<commands::SshOpen>(0, 6, open), vec![result(0, 6, Outcome::Ok(opened[1].clone()))]),
    ];
    let mut report = vec![
        format!("ssh.open 0 result {}", hex(&opened[0])),
        format!("stats.get 7 result {}", hex(&none)),
        format!("udp.open 0 outcome {}", hex(&encoded(|o| failed[0].write(o)))),
        format!("udp.close 0 outcome {}", hex(&encoded(|o| failed[1].write(o)))),
        "ssh.close 0 cancelled".into(),
        format!("ssh.open 0 result {}", hex(&opened[1])),
    ];
    report.extend(notes.iter().map(|(route, n)| format!("notify {route} {} {} {}", n.id().0, n.id().1, hex(&n.encoded()))));
    (steps, report)
}

/// The testee spawned, each envelope it writes checked and answered, until it exits; its report.
fn session(testee: &Path, work: &Path, steps: Vec<(Envelope, Vec<Envelope>)>) -> Result<Vec<String>, String> {
    let report = work.join("link.txt");
    let mut child = std::process::Command::new(testee)
        .arg(&report)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", testee.display()))?;
    let (mut input, mut output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (mut buffer, mut chunk, mut steps) = (Vec::new(), [0u8; 4096], steps.into_iter());
    for _ in 0.. {
        let n = output.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        buffer.extend(&chunk[..n]);
        let mut cursor = messages::wire::Cursor::new(&buffer);
        let (mut answers, mut end) = (Vec::new(), 0);
        // A size or an envelope not complete yet waits for more; at the end, what is left does not read.
        for _ in 0.. {
            let Some(envelope) = cursor.bytes().and_then(Envelope::decode) else { break };
            end = buffer.len() - cursor.left();
            // The link's heartbeat (what the testee took, ssh.received) is link control, not the script's.
            if matches!(&envelope, Envelope::Notify(n) if (n.route, n.part, n.notify) == (0, messages::api::commands::SshOpen::PART, 1)) { continue }
            let (want, answer) = steps.next().ok_or_else(|| format!("the testee wrote {envelope:?} past the script"))?;
            if envelope != want {
                return Err(format!("the testee wrote {envelope:?}, the script has {want:?}"));
            }
            for a in answer {
                messages::wire::sized(&mut answers, |out| a.write(out));
            }
        }
        buffer.drain(..end);
        input.write_all(&answers).map_err(|e| e.to_string())?;
    }
    drop(input);
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() || !buffer.is_empty() {
        return Err(format!("the testee ended {status}, {} bytes left that do not read", buffer.len()));
    }
    if let Some((want, _)) = steps.next() {
        return Err(format!("the testee ended before writing {want:?}"));
    }
    Ok(std::fs::read_to_string(&report).map_err(|e| e.to_string())?.lines().map(String::from).collect())
}

/// The session; the report and whether the testee's report was the expected one.
pub fn run(testee: &Path, work: &Path) -> Result<(String, bool), String> {
    let (steps, expect) = script();
    let got = session(testee, work, steps)?;
    let same = got == expect;
    let text = if same { "link: as sent\n".to_string() } else { format!("link differs:\n  got    {got:?}\n  wanted {expect:?}\n") };
    Ok((text, same))
}
