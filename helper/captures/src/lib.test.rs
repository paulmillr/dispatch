use super::*;
use messages::api::{Envelope, EnvelopeCancel};


fn read(bytes: &[u8]) -> io::Result<Vec<Entry>> {
    let mut reader = Reader::new(bytes, 64 << 20)?;
    let mut entries = Vec::new();
    for _ in 0.. {
        let Some(entry) = reader.next()? else { break };
        entries.push(entry);
    }
    Ok(entries)
}

fn write(entries: &[Entry]) -> Vec<u8> {
    let mut writer = Writer::new(Vec::new()).unwrap();
    entries.iter().for_each(|entry| writer.push(entry).unwrap());
    writer.finish().unwrap()
}

fn entry(stream: &str, clock: u64, event: Event) -> Entry {
    Entry { stream: stream.into(), clock, event, error: None }
}

/// The live helper's link, recorded independently of its hook: one whole sized envelope per record, preserving the
/// entire record and each envelope's original bytes. Runs split only between whole envelopes; cuts are refused.
#[test]
fn surface_frames_are_one_record_each() {
    let bytes = crate::test_capture::surface();
    let (header, rows) = trace::read(&bytes[..], 64 << 20).unwrap();
    assert_eq!(header, Header { layer: Layer::Native, wire: 0 });
    let mut expected = Vec::new();
    let mut writer = Writer::new(Vec::new()).unwrap();
    for row in rows {
        let event = match row.op.as_str() {
            "open" => {
                let mut c = Cursor::new(&row.args);
                Event::Open(Open { kind: Kind(c.byte().unwrap()), name: c.bytes().unwrap().to_vec(), ..Default::default() })
            }
            "read" | "write" => {
                let found = frames(&row.output).unwrap();
                assert_eq!(found, [&row.output[..]]);
                assert!(frames(&row.output[..row.output.len() - 1]).is_none());
                writer.frames(&row.section, row.clock, row.op == "read", &row.output).unwrap();
                if row.op == "read" { Event::Read(row.output, None) } else { Event::Write(row.output, None) }
            }
            "close" => Event::Close,
            op => panic!("unexpected {op}"),
        };
        let e = entry(&row.section, row.clock, event);
        if matches!(e.event, Event::Open(_) | Event::Close) { writer.push(&e).unwrap(); }
        expected.push(e);
    }
    assert_eq!(read(&writer.finish().unwrap()).unwrap(), expected);
    assert_eq!(read(&bytes).unwrap(), expected);
}

/// The same envelopes the generated caller sends, including an unknown kind: size comes first, with no old frame
/// type byte outside it. A malformed envelope body is not a frame even when its length reads.
#[test]
fn sized_envelopes_are_the_frames() {
    let envelopes = [Envelope::Cancel(EnvelopeCancel { route: 7, call: 129 }), Envelope::Unknown(127, vec![1, 2, 3])];
    let encoded: Vec<Vec<u8>> = envelopes.iter().map(|e| { let mut bytes = Vec::new(); wire::sized(&mut bytes, |out| e.write(out)); bytes }).collect();
    let run = encoded.concat();
    assert_eq!(frames(&run), Some(encoded.iter().map(Vec::as_slice).collect()));
    assert!(frames(&[0]).is_none(), "an empty envelope body is invalid");
}

/// A recorded frame compares on the fields its own definitions had (spec: append-only versions): the same frame with a
/// field appended to its value (a newer helper's) still matches it; a changed
/// value it has does not. Every value frame of a real capture.
#[test]
fn a_field_appended_since_the_recording_is_not_compared() {
    let source = crate::test_capture::surface();
    let mut reader = Reader::new(&source[..], 64 << 20).unwrap();
    let (mut checked, mut changed) = (0, 0);
    for _ in 0.. {
        let Some(expected) = reader.expected().unwrap() else { break };
        let (Event::Read(bytes, None) | Event::Write(bytes, None)) = &expected.entry.event else { continue };
        let mut c = Cursor::new(bytes);
        let size = usize::try_from(c.varint().unwrap()).unwrap();
        let envelope = Envelope::decode(c.take(size).unwrap()).unwrap();
        let payload = |envelope: &Envelope| match envelope { Envelope::Call(e) => Some(e.params.clone()), Envelope::Notify(e) => Some(e.data.clone()), _ => None };
        let Some(value) = payload(&envelope).filter(|v| !v.is_empty()) else { continue };
        let with = |value: Vec<u8>| {
            let mut envelope = envelope.clone();
            match &mut envelope { Envelope::Call(e) => e.params = value, Envelope::Notify(e) => e.data = value, _ => unreachable!() }
            let mut bytes = Vec::new();
            wire::sized(&mut bytes, |out| envelope.write(out));
            Entry { event: match &expected.entry.event { Event::Read(..) => Event::Read(bytes, None), _ => Event::Write(bytes, None) }, ..expected.entry.clone() }
        };
        // A field appended: an optional one, present (newer helpers say more).
        assert!(expected.matches(&with([value.clone(), vec![1, 7]].concat())), "record {}", expected.record);
        assert!(expected.matches(&with(value.clone())));
        let mut other = value.clone();
        *other.last_mut().unwrap() ^= 0x55;
        changed += usize::from(!expected.matches(&with(other)));
        checked += 1;
    }
    assert!(checked > 0 && changed > 0, "{checked} frames, {changed} changed values seen as changed");
}

/// A record its stream does not allow is refused, naming why: use before open, a second open, use after close, two
/// frames in one record, a datagram without its peer, records out of order, a cut
/// capture.
#[test]
fn invalid_captures_are_refused() {
    let frames = entry("app", 0, Event::Open(Open { kind: Kind::FRAMES, name: Vec::new(), ..Default::default() }));
    let udp = entry("udp", 0, Event::Open(Open { kind: Kind::DATAGRAMS, name: b"192.0.2.2:60001".to_vec(), ..Default::default() }));
    let mut two = Vec::new();
    wire::sized(&mut two, |out| Envelope::Cancel(EnvelopeCancel { route: 0, call: 1 }).write(out));
    two.extend_from_within(..);
    let cases = [
        (vec![entry("app", 0, Event::Close)], "close on unopened app"),
        (vec![frames.clone(), frames.clone()], "open on open app"),
        (vec![frames.clone(), entry("app", 0, Event::Close), entry("app", 0, Event::Read(Vec::new(), None))], "read on unopened app"),
        (vec![frames.clone(), entry("app", 0, Event::Write(two, None))], "a frames record that is not one whole frame"),
        (vec![udp, entry("udp", 0, Event::Write(vec![1], None))], "peer"),
        (vec![frames.clone(), entry("app", 0, Event::Close)].into_iter().rev().collect(), "close on unopened app"),
        (vec![entry("app", 2, Event::Open(Open::default())), entry("app", 1, Event::Close)], "records out of order"),
    ];
    for (entries, why) in cases {
        assert_eq!(read(&write(&entries)).unwrap_err().to_string(), format!("invalid capture: {why}"));
    }
    let bytes = write(&[frames]);
    assert_eq!(read(&bytes[..bytes.len() - 4]).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// A part's own records (a records stream, the helper's tape): each operation with its arguments and answer reads back
/// as written, a failure with its error; a records stream carries no reads or writes, and only it carries records. The
/// rows are a helper's tape from a recorded test run (with failures; fixtures/tape, see PROVENANCE.md), each
/// section its own stream.

/// An appended process id shares the open record with the companion locator; the genuine pre-PID fixture still
/// reads, with no guessed process id. Only the input clock is removed for the plain reader's complete output check.
#[test]
fn open_retains_its_pid_and_older_open_has_none() {
    let mut entries = read(&crate::test_capture::surface()).unwrap();
    let Event::Open(open) = &mut entries[0].event else { panic!("opens first") };
    assert_eq!(open.pid, None);
    open.pid = Some(std::process::id());
    assert_eq!(read(&write(&entries)).unwrap(), entries);
}

#[test]
fn plain_reader_prints_the_whole_generated_exchange() {
    let mut entries = read(&crate::test_capture::surface()).unwrap();
    entries.iter_mut().for_each(|e| e.clock = 0);
    let mut output = Vec::new();
    inspect(&write(&entries)[..], 64 << 20, &mut output).unwrap();
    let printed = String::from_utf8(output).unwrap();
    assert_eq!(printed.lines().count(), entries.len(), "every record is visible");
    assert!(printed.contains("mux.open") && printed.contains("notify mux.backends"));
    assert!(printed.contains("reader older than capture"), "unknown commands stay visible");
    assert!(printed.contains("cancel mux.open") && printed.contains("close link"));
}

#[test]
fn capture_file_is_locked_until_its_writer_finishes() {
    use std::{fs::File,process::Command};
    if let Some(path)=std::env::var_os("DISPATCH_CAPTURE_LOCK_READER") {
        let expected=std::env::var("DISPATCH_CAPTURE_LOCKED").unwrap()=="1";
        assert_eq!(File::open(&path).unwrap().try_lock_shared().is_err(),expected);
        if !expected {
            let expected=Entry{stream:"fixture".into(),clock:0,event:Event::Open(Open{kind:Kind::BYTES,name:b"fixture".to_vec(),pid:None}),error:None};
            assert_eq!(read(&std::fs::read(path).unwrap()).unwrap(),vec![expected]);
        }
        return
    }
    let path=std::path::PathBuf::from(std::env::var_os("TMPDIR").expect("test scratch directory")).join(format!("capture-lock-{}.rpl.zst",std::process::id()));
    let mut writer=Writer::new(file(&path).unwrap()).unwrap();
    writer.push(&Entry{stream:"fixture".into(),clock:0,event:Event::Open(Open{kind:Kind::BYTES,name:b"fixture".to_vec(),pid:None}),error:None}).unwrap();
    assert!(Command::new(std::env::current_exe().unwrap()).args(["--exact","tests::capture_file_is_locked_until_its_writer_finishes","--nocapture"]).env("DISPATCH_CAPTURE_LOCK_READER",&path).env("DISPATCH_CAPTURE_LOCKED","1").status().unwrap().success());
    drop(writer.finish().unwrap());
    assert!(Command::new(std::env::current_exe().unwrap()).args(["--exact","tests::capture_file_is_locked_until_its_writer_finishes","--nocapture"]).env("DISPATCH_CAPTURE_LOCK_READER",&path).env("DISPATCH_CAPTURE_LOCKED","0").status().unwrap().success());
    std::fs::remove_file(path).unwrap();
}

/// Native records as the helper writes them read back as recorded: an SSH pane attach's verified launcher (an
/// SshProcess) or none (helper/bin/src/parts/ssh.rs, `connect`), a Claude side conversation's new session id (16
/// random bytes, helper/bin/src/parts/chat/claude.rs, `session`), and the facts read about a process (an SshProcess):
/// its arguments wherever they are observed (process/observed.rs `arguments`, a Codex side's spawn among them), a Codex
/// spawn's directory and declared names, its restarts' as well (codex/connection.rs `directory`, `declared`), a
/// reconnect launcher's directory and session environment (ssh/replace.rs `directory`, `environment`), a Pi transcript's
/// head, and the stats recorder's history.
#[test]
fn records_as_the_helper_writes_them_read_back() {
    let owner = messages::api::SshProcess { pid: 7, executable: "/usr/bin/ssh".into(), seconds: 1, microseconds: 2 }.encoded();
    let list = messages::value::list(vec![messages::value::text("a")]).encoded();
    let path = messages::value::bytes(b"/work").encoded();
    let environment = messages::value::map(vec![("LANG", messages::value::text("C"))]).encoded();
    let history = messages::api::StatsHistory::default().encoded();
    for (section, op, args, output) in [("ssh/pane.7", "connect", owner.clone(), Vec::new()), ("stats/history/33", "read", Vec::new(), history), ("ssh/pane.7", "connect", Vec::new(), Vec::new()),
        ("chat/claude/5/side", "session", Vec::new(), vec![7; 16]),
        ("chat/codex/6/owned/spawn", "arguments", owner.clone(), list.clone()), ("chat/codex/2/catalog/owned/spawn", "arguments", owner.clone(), list.clone()),
        ("native/pty/3/identity", "arguments", owner.clone(), list.clone()), ("chat/codex/6/owned/spawn", "declared", owner.clone(), list.clone()),
        // A restarted connection's spawn is numbered by its generation (codex/connection.rs `spawn.{generation}`).
        ("chat/codex/5/owned/spawn", "directory", owner.clone(), path.clone()), ("chat/codex/5/owned/spawn.1", "directory", owner.clone(), path.clone()),
        ("chat/codex/5/owned/spawn.12", "declared", owner.clone(), list.clone()),
        ("ssh/reconnect.4/configuration", "directory", owner.clone(), path.clone()), ("ssh/reconnect.4/configuration/master", "environment", owner.clone(), environment.clone()),
        // The conversation an Antigravity process has open, and none before its first (chat/backend.rs `write`).
        ("chat/agy/1", "presence", owner.clone(), b"5f0c1d3e-session".to_vec()), ("chat/agy/1", "presence", owner.clone(), Vec::new()),
        // An unnamed Pi session's transcript head is raw file bytes, not UTF-8 or a value (chat/pi.rs `first`).
        // A Codex TUI on a shared app server: when its process started (codex/connection.rs `shown`).
        ("chat/codex/1", "started", owner.clone(), environment.clone()),
        ("chat/pi/first", "read", path, b"{\"type\":\"session\"\n\xff".to_vec())] {
        records::validate(section, op, &args, &output, false).unwrap_or_else(|error| panic!("{section} {op}: {error}"));
    }
}

/// A native record the writer cannot read back as its schema names is refused when written, not when a replay or a
/// privacy review meets it.
#[test]
fn a_record_that_does_not_match_its_schema_is_refused_when_written() {
    let mut writer = Writer::new(Vec::new()).unwrap();
    writer.push(&entry("ssh/pane.7", 0, Event::Open(Open { kind: Kind::RECORDS, name: Vec::new(), ..Default::default() }))).unwrap();
    let refused = writer.push(&entry("ssh/pane.7", 0, Event::Record("connect".into(), b"not a process".to_vec(), Vec::new())));
    assert_eq!(refused.map_err(|e| e.to_string()), Err("native record ssh/pane.7:connect arguments does not match Named(\"ssh_process\")".into()));
}

/// chat.projects records its generated result (including an empty project list), not a SystemValue.
#[test]
fn recent_projects_results_survive_recording_and_readback() {
    for projects in [Vec::new(), vec![messages::api::ChatProject {
        path: b"/work/project".to_vec(), time_ms: 123, exists: true, agents: vec!["claude".into()],
    }]] {
        let result = messages::api::ChatProjects { projects }.encoded();
        let section = "chat/4/projects/623";
        let entries = [
            entry(section, 0, Event::Open(Open { kind: Kind::RECORDS, ..Default::default() })),
            entry(section, 0, Event::Record("recent".into(), messages::value::unsigned(30).encoded(), result.clone())),
            entry(section, 0, Event::Close),
        ];
        let rows = read(&write(&entries)).unwrap();
        let Event::Record(_, _, answer) = &rows[1].event else { panic!("missing project result") };
        assert_eq!(messages::api::ChatProjects::decode(answer).unwrap(), messages::api::ChatProjects::decode(&result).unwrap());
    }
}
