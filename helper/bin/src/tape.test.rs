//! The tape as a replay serves it.
use super::*;

fn row(section: &str, op: &str) -> Record {
    Record { section: section.into(), clock: 0, op: op.into(), args: Vec::new(), sequence: 0, output: crate::value::null().encoded(), error: None }
}

/// Captures from helpers before a mux sample looked up its pane's foreground leader (parts/mux.rs `observed.identity`:
/// `process`, `uid`, `process` of the leader, in the sample's pass) sampled the pane with no look after it. A replay
/// answers that look as not known where its row is not next; a recording that has the look serves it, and a look it
/// lacks there is still refused.
#[test]
fn an_old_mux_samples_unrecorded_leader_look_is_not_known() {
    let section = "mux/1/physical/9";
    let fact = |op: &str, args: Vec<u8>| Record { section: section.into(), clock: 0, op: op.into(), args, sequence: 0, output: crate::value::null().encoded(), error: None };
    let (uid, process) = (|| fact("uid", crate::value::null().encoded()), |pid: u64| fact("process", crate::value::unsigned(pid).encoded()));
    let ask = |tape: &Tape, ops: &[(&str, u64)]| ops.iter().map(|(op, pid)| {
        let args = if *op == "uid" { crate::value::null().encoded() } else { crate::value::unsigned(*pid).encoded() };
        tape.fact(section, op, args, || unreachable!("replayed"), |_| Ok(())).map_err(|error| error.to_string())
    }).collect::<Vec<_>>();
    let sample = [("uid", 0), ("process", 2025), ("process", 2026)];
    let old = Tape::replay(vec![(1, uid()), (1, process(2025)), (1, process(2026)), (2, uid()), (2, process(2025)), (2, process(2026))]);
    let never = Err(format!("capture's helper never asked {section}:process"));
    let served = [Ok(()), Ok(()), Ok(())];
    assert_eq!((ask(&old, &sample), ask(&old, &[("process", 2026)]), ask(&old, &sample), ask(&old, &[("process", 2026)])),
        (served.to_vec(), vec![never.clone()], served.to_vec(), vec![never]), "the old sample's leader is not known");
    let look = [("process", 2026), ("uid", 0), ("process", 2026)];
    let new = Tape::replay(vec![(1, uid()), (1, process(2025)), (1, process(2026)), (1, process(2026)), (1, uid()), (1, process(2026)), (2, uid()), (2, process(2025))]);
    assert_eq!((ask(&new, &sample), ask(&new, &look)), (served.to_vec(), served.to_vec()), "a recorded look is served");
    let lacking = ask(&new, &[("process", 2025)]);
    assert!(lacking[0].as_ref().is_err_and(|error| error.contains("expected uid, got process")), "{lacking:?}");
}

/// Captures from helpers before a Herdr opening carried this helper's hook endpoint (hooks.rs `shared`, from
/// native.rs `herdr`) prepared that opening's environment with no `reserve` on `native/hooks`. A replay answers the
/// shared endpoint's `reserve` there as not known where its row is not next, so the agent runs without hooks, as it did;
/// a recording that reserved it serves it, and a pane's own `reserve`, where its row is next, is served as before.
#[test]
fn an_old_herdr_openings_unrecorded_hook_endpoint_is_not_known() {
    let at = |section: &str, op: &str| (1, Record { args: crate::value::null().encoded(), ..row(section, op) });
    let (prepare, lock, reserve, clock) = (|| at("native/startup", "prepare"), || at("native/herdr/restore/3/lock", "lock"), || at("native/hooks", "reserve"), || at("native/hooks", "clock"));
    let ask = |tape: &Tape, ops: &[&str]| ops.iter().map(|op| tape.call("native/hooks", op, crate::value::null().encoded(), || unreachable!("replayed")).map(|_| ()).map_err(|error| error.to_string())).collect::<Vec<_>>();
    let old = Tape::replay(vec![reserve(), prepare(), lock(), clock(), reserve()]);
    let never = Err("capture's helper never asked native/hooks:reserve".to_owned());
    assert_eq!(ask(&old, &["reserve", "reserve", "clock", "reserve"]), vec![Ok(()), never, Ok(()), Ok(())], "the old opening's endpoint is not known");
    let new = Tape::replay(vec![prepare(), reserve(), lock(), clock()]);
    assert_eq!(ask(&new, &["reserve", "clock"]), vec![Ok(()), Ok(())], "a recorded endpoint is served");
    let lacking = ask(&new, &["reserve"]);
    assert!(lacking[0].as_ref().is_err_and(|error| error.contains("expected nothing, got reserve") || error.contains("record end")), "{lacking:?}");
}

/// Captures from helpers before the SSH discovery split walked the panes at every sample (one fused `processes` row on
/// `mux/<n>/ssh`: the panes' terminals and the processes on them). The helper now asks `terminals` whenever its scan
/// changed and `processes` only when what could change them did, so a replay leaves an old walk it does not ask (a
/// repeated sample of no panes, a walk of the same terminals with other processes) where the helper asks another thing.
#[test]
fn an_old_ssh_discoverys_walks_the_helper_does_not_ask_are_left() {
    use crate::value::{bytes, list, text, unsigned};
    let section = "mux/1/ssh";
    let panes = |ids: &[u64]| list(ids.iter().map(|id| list(vec![unsigned(*id), text(&format!("/dev/ttys{id:03}"))])).collect()).encoded();
    let fused = |ids: &[u64], found: &[u8]| Record { section: section.into(), clock: 0, op: "processes".into(), args: panes(ids), sequence: 0,
        output: list(vec![list(ids.iter().map(|id| list(vec![unsigned(*id), unsigned(100 + id)])).collect()), list(found.iter().map(|p| bytes(&[*p])).collect())]).encoded(), error: None };
    let tape = Tape::replay(vec![(0, fused(&[], b"")), (1, fused(&[], b"")), (2, fused(&[4], b"ab")), (3, fused(&[4], b"a")), (4, fused(&[4, 6], b"ac"))]);
    let ttys = |ids: &[u64]| list(ids.iter().map(|id| unsigned(100 + id)).collect()).encoded();
    let ask = |op: &str, args: Vec<u8>| tape.call(section, op, args, || unreachable!("replayed")).map(drop).map_err(|error| error.to_string());
    let asked = vec![ask("terminals", panes(&[])), ask("processes", ttys(&[])), ask("terminals", panes(&[4])), ask("processes", ttys(&[4])),
        ask("terminals", panes(&[4])), ask("terminals", panes(&[4, 6])), ask("processes", ttys(&[4, 6]))];
    assert_eq!((asked, tape.finish().map_err(|error| error.to_string())), (vec![Ok(()); 7], Ok(())));
}

/// A recorded stream is readable once its next read has come: from the pass it was recorded in, whatever the same
/// section's other direction holds before it (a write the same pass makes first) or another section holds.
#[test]
fn a_streams_next_read_is_due_from_its_own_pass() {
    let tape = Tape::replay(vec![(0, row("link", "send")), (0, row("link", "receive")), (1, row("other", "receive")), (2, row("link", "receive"))]);
    let due = |tape: &Tape| (tape.due("link", "receive"), tape.due("other", "receive"), tape.due("none", "receive"));
    tape.pass(0);
    let first = due(&tape);
    tape.call("link", "send", Vec::new(), || unreachable!("replayed")).unwrap();
    tape.call("link", "receive", Vec::new(), || unreachable!("replayed")).unwrap();
    let read = due(&tape);
    tape.pass(1);
    let later = due(&tape);
    tape.pass(2);
    assert_eq!((first, read, later, due(&tape)), ((true, false, false), (false, false, false), (false, true, false), (true, true, false)));
}

/// A reader's asynchronous results of one kind on its several streams come within their pass in the order they were
/// recorded: one that looked at its streams in turn and found `b`'s before `a`'s (it found `a`'s when it looked again)
/// takes them so in the replay too, whatever order it looks in. Another kind, another reader's stream, a stream no
/// reader shares, or another pass does not wait for them.
#[test]
fn a_readers_results_come_within_their_pass_in_recorded_order() {
    let tape = Tape::replay(vec![(1, row("r/b", "io")), (1, row("r/x", "complete")), (1, row("s/d", "io")), (1, row("e", "io")), (1, row("r/a", "io")), (2, row("r/c", "io"))]);
    let ready = |reader: Option<&str>, section: &str, op: &str| tape.ready_among(reader, section, op, || unreachable!("replayed")).unwrap().is_some();
    tape.pass(1);
    let first = (ready(Some("r"), "r/a", "io"), ready(Some("r"), "r/c", "io"), ready(Some("r"), "r/x", "complete"), ready(Some("s"), "s/d", "io"), ready(None, "e", "io"));
    let (b, a) = (ready(Some("r"), "r/b", "io"), ready(Some("r"), "r/a", "io"));
    tape.pass(2);
    assert_eq!((first, b, a, ready(Some("r"), "r/c", "io")), ((false, false, true, true, true), true, true, true));
}

/// A pass may look for a stream's asynchronous result more than once (a part stepped again within it: a permission
/// change steps the chat backend once more). Recording, a result that came after the pass's first look is not taken by
/// a later look in that pass but at the next pass's first look, which is where its replay gives it. A worker thread's
/// own waiting looks are not the reactor's passes and take a result as it comes, as do looks before any pass ended.
#[test]
fn a_result_that_came_within_a_pass_is_recorded_for_the_next_one() {
    let tape = Tape::record();
    // A pass ended before this one (the serve loop says so after each).
    tape.passed();
    let came = std::cell::Cell::new(false);
    let look = |tape: &Tape| tape.ready("worker", "complete", || came.get().then(|| (Vec::new(), Ok(Vec::new())))).unwrap().is_some();
    let first = look(&tape);
    came.set(true);
    let again = look(&tape);
    let pass = tape.take();
    tape.passed();
    let next = look(&tape);
    assert_eq!((first, again, pass.len(), next), (false, false, 0, true), "taken at the next pass's first look");
    // Another result of the same section is looked for on its own: a worker's join after its completion was not there.
    tape.passed();
    let nothing = tape.ready("files", "complete", || None).unwrap().is_none();
    let joined = tape.ready("files", "joined", || Some((Vec::new(), Ok(Vec::new())))).unwrap().is_some();
    assert!(nothing && joined, "a section's other result is not held by its completion's look");
    let rows: Vec<(usize, Record)> = tape.take().into_iter().map(|row| (1, row)).collect();
    let replayed = Tape::replay(rows);
    let look = |tape: &Tape| tape.ready("worker", "complete", || unreachable!("replayed")).unwrap().is_some();
    let in_first = (look(&replayed), look(&replayed));
    replayed.pass(1);
    assert_eq!((in_first, look(&replayed)), ((false, false), true), "the replay gives it at that look too");
    let other = Tape::record();
    other.passed();
    let thread = std::thread::scope(|scope| scope.spawn(|| {
        let came = std::cell::Cell::new(false);
        let look = || other.ready("bootstrap", "io", || came.get().then(|| (Vec::new(), Ok(Vec::new())))).unwrap().is_some();
        let first = look();
        came.set(true);
        (first, look())
    }).join().unwrap());
    assert_eq!(thread, (false, true), "a worker thread's own look takes what came");
}

/// Captures from helpers before a tmux pane was checked once while the same names stand (parts/mux.rs `verified`, the
/// leader look's commit 851bad726) checked the pane in full at every sample. A replay serves the helper's sample of a
/// verified shell alone as the last recorded sample of that pid in the full check's pass, which it leaves; a capture
/// from a helper that has the look does not.
#[test]
fn an_old_mux_samples_full_check_serves_a_verified_shell_alone() {
    let section = "mux/1/physical/9";
    let fact = |op: &str, args: Vec<u8>| Record { section: section.into(), clock: 0, op: op.into(), args, sequence: 0, output: crate::value::null().encoded(), error: None };
    let (uid, process) = (|| fact("uid", crate::value::null().encoded()), |pid: u64| fact("process", crate::value::unsigned(pid).encoded()));
    let ask = |tape: &Tape, ops: &[(&str, u64)]| ops.iter().map(|(op, pid)| {
        let args = if *op == "uid" { crate::value::null().encoded() } else { crate::value::unsigned(*pid).encoded() };
        tape.fact(section, op, args, || unreachable!("replayed"), |_| Ok(())).map_err(|error| error.to_string())
    }).collect::<Vec<_>>();
    let full = [("uid", 0), ("process", 2025), ("process", 2026), ("process", 2030), ("process", 2025), ("process", 2026)];
    let check = |pass: usize| full.iter().map(|(op, pid)| (pass, if *op == "uid" { uid() } else { process(*pid) })).collect::<Vec<_>>();
    let shell = [("uid", 0), ("process", 2026)];
    let old = Tape::replay([check(1), check(2), check(3)].concat());
    assert_eq!((ask(&old, &full), ask(&old, &shell), ask(&old, &shell)), (vec![Ok(()); 6], vec![Ok(()); 2], vec![Ok(()); 2]), "the old full checks serve the verified shell");
    let mut new = check(1);
    new.extend([(1, process(2034)), (1, uid()), (1, process(2034))]);
    new.extend(check(2));
    let new = Tape::replay(new);
    ask(&new, &full);
    ask(&new, &[("process", 2034), ("uid", 0), ("process", 2034)]);
    let refused = ask(&new, &shell);
    assert!(refused[1].as_ref().is_err_and(|error| error.contains("expected process, got process; arguments match: false")), "{refused:?}");
}

/// Captures from helpers before a busy answer was asked again (native.rs BUSY_AGAIN) kept it until the
/// terminal changed. Where the helper now asks again about an owner it was answered for and no ask of it is next, a
/// replay answers it as that owner's last recorded answer, consuming nothing, so the pane stays as it was; an owner
/// never answered is still refused there, and the recorded asks after it are served in their order.
#[test]
fn an_old_helpers_unrecorded_busy_reask_repeats_its_last_answer() {
    use crate::value::{text, unsigned};
    let at = |pass: usize, op: &str, owner: &str, output: Vec<u8>| (pass, Record { section: "native/idle".into(), clock: 0, op: op.into(), args: text(owner).encoded(), sequence: 0, output, error: None });
    let tape = Tape::replay(vec![at(1, "request", "x", Vec::new()), at(1, "complete", "x", unsigned(1).encoded()), at(3, "request", "y", Vec::new()), at(3, "complete", "y", unsigned(2).encoded())]);
    let ask = |owner: &str| tape.call("native/idle", "request", text(owner).encoded(), || unreachable!("replayed")).map_err(|error| error.to_string());
    let done = || tape.ready("native/idle", "complete", || unreachable!("replayed")).unwrap().map(|(args, answer)| (args, answer.unwrap()));
    tape.pass(1);
    let first = (ask("x"), done());
    tape.pass(2);
    let again = (ask("x"), done(), done());
    tape.pass(3);
    let next = (ask("y"), done());
    assert_eq!((first, again, next, tape.finish().map_err(|error| error.to_string())),
        ((Ok(Vec::new()), Some((text("x").encoded(), unsigned(1).encoded()))), (Ok(Vec::new()), Some((text("x").encoded(), unsigned(1).encoded())), None),
         (Ok(Vec::new()), Some((text("y").encoded(), unsigned(2).encoded()))), Ok(())));
    let fresh = Tape::replay(vec![at(1, "request", "x", Vec::new()), at(1, "complete", "x", unsigned(1).encoded()), at(3, "request", "y", Vec::new())]);
    let never = fresh.call("native/idle", "request", text("z").encoded(), || unreachable!("replayed")).map_err(|error| error.to_string());
    assert!(never.as_ref().is_err_and(|error| error.contains("arguments match: false")), "{never:?}");
}

/// Those helpers did not read a busy pane's child again (native.rs `current`) either: where its `process` on
/// `native/pty/<n>/process` is not the next recorded row due by now, it is not known (the pane keeps its identity) and
/// nothing is consumed; a recorded read due by now is served.
#[test]
fn an_old_helpers_unrecorded_child_reread_is_not_known() {
    use crate::value::unsigned;
    let section = "native/pty/8/process";
    let at = |pass: usize, pid: u64| (pass, Record { section: section.into(), clock: 0, op: "process".into(), args: unsigned(pid).encoded(), sequence: 0, output: crate::value::null().encoded(), error: None });
    let ask = |tape: &Tape, pid: u64| tape.fact(section, "process", unsigned(pid).encoded(), || unreachable!("replayed"), |_| Ok(())).map_err(|error| error.to_string());
    let never = Err(format!("capture's helper never asked {section}:process"));
    let none = Tape::replay(vec![(1, row("other", "op"))]);
    assert_eq!(ask(&none, 7), never, "no read recorded");
    let tape = Tape::replay(vec![at(3, 7), at(4, 9)]);
    tape.pass(1);
    let early = (ask(&tape, 7), ask(&tape, 9));
    tape.pass(3);
    let due = (ask(&tape, 9), ask(&tape, 7));
    tape.pass(4);
    assert_eq!((early, due, ask(&tape, 9), tape.finish().map_err(|error| error.to_string())), ((never.clone(), never.clone()), (never, Ok(())), Ok(()), Ok(())));
}

/// Caching a known nonbinary Herdr peer preserves authority when its client ends; a new account,
/// birth, command, socket, path or connected peer still needs its recorded verification.
#[test]
fn an_old_authenticated_herdr_can_detach_on_each_nonbinary_request() {
    use crate::value::{self, bytes, unsigned};
    let authority = messages::api::SshProcess { pid: 7, executable: "/herdr".into(), seconds: 1, microseconds: 0 };
    let peer_bytes = authority.encoded();
    let adopt = "native/herdr/adopt/1";
    let fact = |section: &str, op: &str, args: Vec<u8>, output: Vec<u8>| Record {
        section: section.into(), op: op.into(), args, output, ..row(section, op)
    };
    let checks = |section: &str, detach: bool, change: usize| {
        let mut process = authority.clone();
        if change == 2 { process.seconds += 1; }
        let sample = crate::process::encode(&crate::process::Snapshot { process, uid: if change == 1 { 502 } else { 501 }, parent: if detach { 1 } else { 42 }, foreground: if detach { 3 } else { 1 }, tty: if detach { 4294967295 } else { 99 }, group: if detach { 8 } else { 7 } });
        let socket = value::map(vec![("socket", value::boolean(true)), ("device", unsigned(1)), ("inode", unsigned(if change == 4 { 10 } else { 9 })), ("uid", unsigned(501))]).encoded();
        let path = bytes(if change == 5 { b"/other" } else { b"/socket" }).encoded();
        vec![
            fact(section, "socket", path.clone(), socket.clone()),
            fact(section, "process", unsigned(7).encoded(), sample.clone()),
            fact(section, "arguments", peer_bytes.clone(), value::list(vec![value::text("/herdr"), value::text(if change == 3 { "client" } else { "server" })]).encoded()),
            fact(section, "process", unsigned(7).encoded(), sample),
            fact(section, "uid", value::null().encoded(), unsigned(501).encoded()),
            fact(section, "socket", path, socket),
        ]
    };
    let run = |kind: &str, change: usize| {
        let auth = format!("native/herdr/1/auth/{kind}");
        let channel = format!("native/herdr/1/channel/{kind}");
        let proof = checks(adopt, false, 0);
        let redundant = checks(&auth, true, change);
        let initial = fact(&auth, "socket", redundant[0].args.clone(), redundant[0].output.clone());
        let mut connected = authority.clone();
        if change == 6 { connected.pid += 1; }
        let peer = fact(&channel, "peer", value::null().encoded(), connected.encoded());
        let tape = Tape::replay(proof.iter().cloned().chain([initial.clone(), peer.clone()]).chain(redundant).map(|r| (0, r)).collect());
        for r in proof.iter().chain([&initial, &peer]) { tape.call(&r.section, &r.op, r.args.clone(), || unreachable!("replayed")).unwrap(); }
        tape.finish().map_err(|error|error.to_string())
    };
    for kind in ["api/4", "query/1", "input/1", "process/7/1", "read/5/1"] {
        assert_eq!(run(kind, 0), Ok(()), "detaching preserves authenticated authority on {kind}");
        for (change, authority) in [(1, "account"), (2, "birth"), (3, "command"), (4, "socket"), (5, "path"), (6, "peer")] {
            assert!(run(kind, change).is_err(), "changed {authority} stays exact on {kind}");
        }
    }
    assert!(run("stream/5/1", 0).is_err(), "binary observer authentication stays exact");
}

/// A command's recording made before a field was appended to its params replays: that field is not the recording's to
/// compare. Every field it has still is.
#[test]
fn a_command_recorded_before_a_field_was_appended_replays() {
    use messages::api::{self, Command, command::Files};
    let open = |target: &str, strip_executable| Command::Files(Files::UnpackOpen(api::FilesUnpackOpenParams {
        transfer: "copy".into(), target: target.into(), strip_executable, ..Default::default()
    }));
    let mut before = open("/tmp/target", false).encoded();
    assert_eq!(before.pop(), Some(0), "strip_executable is the last field");
    let replay = |command: &Command| {
        let row = Record { args: before.clone(), output: b"opened".to_vec(), ..row("files", &command.id().1.to_string()) };
        Tape::replay(vec![(0, row)]).command("files", command, || unreachable!("replayed")).map_err(|error| error.to_string())
    };
    assert_eq!(replay(&open("/tmp/target", false)), Ok(b"opened".to_vec()));
    assert_eq!(replay(&open("/tmp/target", true)), Ok(b"opened".to_vec()));
    assert!(replay(&open("/tmp/other", false)).is_err_and(|error| error.contains("arguments match: false")));
}
