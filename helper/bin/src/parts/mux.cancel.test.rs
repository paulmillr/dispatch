//! What waits on a tmux that stops answering (its server stopped, SIGSTOP: the client still runs and takes the command)
//! without a timer, as upstream 2dc162c9: a cancelled call is answered at once (helper client.rs `cancel`), and an app
//! that leaves ends the clients its terminals carry, so every call they hold is answered and the helper ends (stdio EOF:
//! control.rs `leave`, then client.rs `finish`). mux.local.test.rs's harness; needs tmux.
use super::*;

/// A shell pane attached to `edge`, its tree shown as object 5, its server stopped: the window and the server's pid.
fn stopped() -> (Tmux, u16, String) {
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    let window = tmux.trees[&5].sessions[0].windows[0].id;
    let server = Tmux::command(&tmux.child.root, "tmux").args(["display-message", "-p", "#{pid}"]).output().unwrap();
    let server = String::from_utf8(server.stdout).unwrap().trim().to_owned();
    assert!(Command::new("kill").args(["-STOP", &server]).status().unwrap().success());
    (tmux, window, server)
}

fn signal(name: &str, pid: &str) { assert!(Command::new("kill").args([name, pid]).status().unwrap().success()); }

impl Tmux {
    fn cancel(&mut self, call: u64) {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Cancel(api::EnvelopeCancel { route: 0, call }).write(out));
        self.to.write_all(&bytes).unwrap();
    }
    /// The app leaves: its input ends (its pipe's write end is replaced by /dev/null) and the helper's exit is awaited.
    fn leave(&mut self) -> Option<std::process::ExitStatus> {
        unsafe extern "C" { fn dup2(old: i32, new: i32) -> i32; }
        let null = std::fs::File::open("/dev/null").unwrap();
        assert!(unsafe { dup2(null.as_raw_fd(), self.to.as_raw_fd()) } >= 0);
        let start = Instant::now();
        for _ in 0.. {
            if let Some(status) = self.child.try_wait().unwrap() { return Some(status); }
            if start.elapsed() > Duration::from_secs(30) { return None; }
            if dispatch_helper::io::wait(&[(self.from.as_raw_fd(), false)], Some(100))[0].0 {
                let mut chunk = vec![0; 1 << 16];
                let n = self.from.read(&mut chunk).unwrap();
                self.buffer.extend_from_slice(&chunk[..n]);
                for envelope in envelopes(&mut self.buffer).unwrap() { if let Envelope::Result(r) = envelope { self.results.insert(r.call, r.outcome); } }
            }
        }
        unreachable!()
    }
}

/// A call cancelled while its tmux does not answer is answered at once; its command stays in the client's order, so
/// once the server runs again the client is the same and the next call is answered as usual.
#[test]
fn a_cancelled_tmux_call_is_answered_at_once_and_the_client_goes_on() {
    if isolation::isolated() { return; }
    let (mut tmux, window, server) = stopped();
    tmux.send(10, commands::MuxRename::ID, api::MuxRenameParams { node: window, name: "held".into() }.encoded());
    tmux.cancel(10);
    tmux.until(&|t| t.results.contains_key(&10));
    signal("-CONT", &server);
    tmux.send(11, commands::MuxRename::ID, api::MuxRenameParams { node: window, name: "next".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&11));
    let name = tmux.trees[&5].sessions[0].windows[0].name.clone();
    let status = tmux.leave();
    assert_eq!((tmux.results.get(&10).cloned(), tmux.results.get(&11).cloned(), name, tmux.gone.contains_key(&5), status.map(|s| s.success())),
        (Some(Outcome::Error("cancelled".into())), Some(Outcome::Ok(Vec::new())), "next".into(), false, Some(true)));
}

/// An app that leaves while its tmux does not answer ends the client its terminal carries: the call it waits on is
/// answered with that end and the helper ends; a call it cancelled holds nothing either.
#[test]
fn an_app_that_leaves_ends_its_tmux_client_and_every_call_is_answered() {
    if isolation::isolated() { return; }
    let (mut tmux, window, server) = stopped();
    tmux.send(10, commands::MuxRename::ID, api::MuxRenameParams { node: window, name: "held".into() }.encoded());
    tmux.send(11, commands::MuxRename::ID, api::MuxRenameParams { node: window, name: "cancelled".into() }.encoded());
    tmux.cancel(11);
    tmux.until(&|t| t.results.contains_key(&11));
    let status = tmux.leave();
    signal("-CONT", &server);
    // Whether the held command reached its client before the app left is timing: either answer is its end, read as one.
    let reason = |outcome: Option<Outcome>| outcome.map(|o| match o { Outcome::Error(e) => Outcome::Error(e.replace("ended; the written command's outcome is uncertain", "ended before the command was written")), o => o });
    assert_eq!((reason(tmux.results.get(&10).cloned()), tmux.results.get(&11).cloned(), status.map(|s| s.success())), (
        Some(Outcome::Error("the tmux controller ended before the command was written: the app left".into())),
        Some(Outcome::Error("cancelled".into())), Some(true),
    ));
}

/// A tmux that stops answering holds its command, as upstream 2dc162c9's tmux client has no reply timer: the call stays
/// unanswered however long its server is stopped (here past the 3 s bound this helper had for a while), the helper serving
/// everything else meanwhile, until its cancel answers it. Once the server runs again it is the same client: the cancelled
/// command ran in its place, the next call is answered as usual, the backend never ended and the app's close completes.
#[test]
fn a_tmux_that_stops_answering_holds_its_command_until_it_is_cancelled() {
    if isolation::isolated() { return; }
    let (mut tmux, window, server) = stopped();
    tmux.send(10, commands::MuxRename::ID, api::MuxRenameParams { node: window, name: "held".into() }.encoded());
    let start = Instant::now();
    tmux.until(&|_| start.elapsed() > Duration::from_secs(4));
    tmux.pty(11, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: Vec::new() }.encoded());
    tmux.until(&|t| t.results.contains_key(&11));
    let held = (tmux.results.get(&10).cloned(), tmux.results.get(&11).cloned());
    tmux.cancel(10);
    tmux.until(&|t| t.results.contains_key(&10));
    signal("-CONT", &server);
    let named = |name: &'static str| move |t: &Tmux| t.trees[&5].sessions[0].windows[0].name == name;
    tmux.until(&named("held"));
    let ran = named("held")(&tmux);
    tmux.send(12, commands::MuxRename::ID, api::MuxRenameParams { node: window, name: "next".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&12) && named("next")(t));
    let next = (tmux.results.get(&12).cloned(), named("next")(&tmux), tmux.gone.contains_key(&5));
    let status = tmux.leave();
    assert_eq!((held, tmux.results.get(&10).cloned(), ran, next, status.map(|s| s.success())), (
        (None, Some(Outcome::Ok(Vec::new()))), Some(Outcome::Error("cancelled".into())), true,
        (Some(Outcome::Ok(Vec::new())), true, false), Some(true),
    ));
}
