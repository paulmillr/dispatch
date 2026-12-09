use super::*;

fn state(envelope: &Envelope, object: u32) -> Option<api::PtyUpdate> {
    let Envelope::Notify(n) = envelope else { return None };
    match Notify::read(n.part, n.notify, &n.data) { Some(Notify::Pty(notify::Pty::State(s))) if s.object == object => Some(s), _ => None }
}

fn shows(s: &api::PtyUpdate, text: &[u8]) -> bool { s.state.as_ref().is_some_and(|s| s.lines.iter().any(|l| l.text.windows(text.len()).any(|w| w == text))) }

/// An app that says what it took (its first heartbeat opts in) opens a view of a pane whose program runs `flood` once
/// the app took the view's first state (`go`: a short flood could otherwise end before the view opens, its end already
/// in that first state), then touches `done` (seen on disk, not on the link), then runs `then`. The app reads nothing
/// (so it says nothing) until the program is done.
fn flooded(flood: &str, then: &str) -> (App, u16) {
    let mut app = App::new();
    app.heartbeat(0);
    let (go, done) = (app.root.join("go"), app.root.join("done"));
    let command = format!("while [ ! -e '{}' ]; do sleep 0.01; done; {flood}; : > '{}'; {then}", go.display(), done.display());
    app.call(1, commands::MuxCreate::PART, commands::MuxCreate::ID, api::MuxCreateParams { parent: 0, login: Some(true), command: Some(script(&command)), ..Default::default() }.encoded());
    let pane = commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2, commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 2, pane, grid: None, above: None }.encoded());
    app.result(2);
    app.take(|e| state(e, 2).is_some());
    std::fs::write(&go, b"").unwrap();
    let start = Instant::now();
    for _ in 0.. {
        if done.exists() { break }
        assert!(start.elapsed() < Duration::from_secs(120), "the flood did not finish");
        io::wait(&[], Some(20));
    }
    (app, pane)
}

/// Spec mosh.md:9-16, :399 and the user's "no screen N+1 while N isn't processed": while the app takes nothing, at
/// most the one state already sent waits for it; reading again it gets that one, then the newest, nothing between.
#[test]
fn a_paused_reader_gets_the_state_it_was_sent_then_the_newest() {
    let (mut app, _) = flooded("seq 1 600000", "read x");
    let mut states = Vec::new();
    for _ in 0.. {
        let s = state(&app.take(|e| state(e, 2).is_some()), 2).unwrap();
        let last = shows(&s, b"600000");
        states.push(last);
        if last { break }
    }
    assert_eq!(states, if states[0] { vec![true] } else { vec![false, true] });
    app.end();
}

/// Spec mosh.md:348 and the user's "stop is a command and must not wait behind pty state": a close and a kill sent
/// while the pane floods and the app took nothing answer behind at most the one state already sent.
#[test]
fn a_close_and_a_kill_answer_behind_at_most_the_state_already_sent() {
    let (mut app, pane) = flooded("seq 1 600000", "exec /usr/bin/yes");
    app.call(3, commands::PtyClose::PART, commands::PtyClose::ID, api::PtyCloseParams { object: 2 }.encoded());
    app.call(4, commands::MuxKill::PART, commands::MuxKill::ID, api::MuxKillParams { node: pane }.encoded());
    let (mut before, mut answered) = (0, Vec::new());
    for _ in 0.. {
        let envelope = app.take(|_| true);
        if let Envelope::Result(r) = &envelope && [3, 4].contains(&r.call) {
            answered.push((r.call, r.outcome.clone(), before));
            if answered.len() == 2 { break }
        }
        before += usize::from(state(&envelope, 2).is_some());
    }
    assert_eq!(answered, vec![(3, Outcome::Ok(Vec::new()), 1), (4, Outcome::Ok(Vec::new()), 1)]);
    app.end();
}

fn noted(envelope: &Envelope, object: u32) -> Option<String> {
    let Envelope::Notify(n) = envelope else { return None };
    match Notify::read(n.part, n.notify, &n.data) {
        Some(Notify::Pty(notify::Pty::Event(api::PtyEvent { object: Some(o), what: api::PtyHappened::Notify(n), .. }))) if o == object => Some(n.body),
        _ => None,
    }
}

/// Spec mosh.md:38-40 (no point sending an older notification than one the receiver gets) and the flood the link no
/// longer queues: a pane writes 3000 desktop notifications while the app takes nothing; reading again, the app gets
/// what was already on its way, then the newest, never all of them.
#[test]
fn a_notification_flood_while_the_app_reads_nothing_ends_in_the_newest() {
    let (mut app, _) = flooded("i=0; while [ $i -lt 3000 ]; do printf '\\033]9;n%d\\007' $i; i=$((i+1)); done", "echo over; read x");
    let mut bodies = Vec::new();
    for _ in 0.. {
        let envelope = app.take(|e| noted(e, 2).is_some() || state(e, 2).is_some_and(|s| shows(&s, b"over")));
        match noted(&envelope, 2) { Some(body) => bodies.push(body), None => break }
    }
    assert_eq!((bodies.last().map(String::as_str), bodies.len() < 3000), (Some("n2999"), true), "{} notifications", bodies.len());
    app.end();
}

fn rung(envelope: &Envelope, pane: u16) -> Option<bool> {
    let Envelope::Notify(n) = envelope else { return None };
    let Some(Notify::Mux(notify::Mux::Tree(t))) = Notify::read(n.part, n.notify, &n.data) else { return None };
    t.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find(|p| p.id == pane).map(|p| p.alerts.bell)
}

/// Spec mosh.md:32: the bell is the pane's state, cleared by the visit; once the helper knows of a visit after the bell,
/// no tree after it shows the bell again (at most the one already on its way).
#[test]
fn a_bell_cleared_by_a_visit_is_never_sent_again() {
    let mut app = App::new();
    app.heartbeat(0);
    app.call(1, commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 1, key: api::MuxKey::Backends }.encoded());
    let backends = |e: &Envelope| match e { Envelope::Notify(n) => match Notify::read(n.part, n.notify, &n.data) {
        Some(Notify::Mux(notify::Mux::Backends(b))) => b.backends.backends.iter().find(|b| b.default).map(|b| b.id), _ => None }, _ => None };
    let backend = backends(&app.take(|e| backends(e).is_some())).unwrap();
    app.call(2, commands::MuxOpen::PART, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 2, key: api::MuxKey::Backend(api::MuxKeyBackend { id: backend }) }.encoded());
    app.result(2);
    let ring = app.root.join("ring");
    let command = format!("while [ ! -e '{0}' ]; do sleep 0.01; done; printf '\\a'; read x", ring.display());
    app.call(3, commands::MuxCreate::PART, commands::MuxCreate::ID, api::MuxCreateParams { parent: 0, login: Some(true), command: Some(script(&command)), ..Default::default() }.encoded());
    let pane = commands::MuxCreate::read_result(&app.result(3)).unwrap().pane;
    app.call(4, commands::MuxShow::PART, commands::MuxShow::ID, api::MuxShowParams { pane, shown: false, at: 0 }.encoded());
    app.result(4);
    app.take(|e| rung(e, pane) == Some(false));
    std::fs::write(&ring, b"").unwrap();
    // The helper saw the bell (a tree shows it): the visit comes after it.
    app.take(|e| rung(e, pane) == Some(true));
    // What the app read before the visit is behind it.
    app.records.clear();
    app.call(5, commands::MuxShow::PART, commands::MuxShow::ID, api::MuxShowParams { pane, shown: true, at: 1 }.encoded());
    // Every tree from here, in order, until the visit's answer came and a tree without the bell did: at most the one
    // already on its way shows the bell, then none does (consecutive equal trees collapsed).
    let (mut visited, mut after, start) = (false, Vec::<bool>::new(), Instant::now());
    for _ in 0.. {
        if visited && after.last() == Some(&false) { break }
        assert!(start.elapsed() < Duration::from_secs(30), "the visit answered: {visited}; trees after it: {after:?}");
        let envelope = app.take(|_| true);
        visited |= matches!(&envelope, Envelope::Result(r) if r.call == 5);
        if let Some(bell) = rung(&envelope, pane) && after.last() != Some(&bell) { after.push(bell) }
    }
    assert!(matches!(after.as_slice(), [false] | [true, false]), "trees after the visit: {after:?}");
    app.end();
}

/// A program's terminal queries are answered to it alone. Herdr's startup asks for its colours (OSC 10, 11 and the 256
/// palette entries: more answers than the terminal's input queue holds) and can end before it read them; what the helper
/// had not written by then is not written to whoever reads the terminal next (the shell's next job), so they never arrive
/// there as typed input (SSHCompatibilityTests toggles, HerdrTests retained launcher: "zsh: no such file or directory: rgb:…").
#[test]
fn answers_to_a_program_that_ended_never_reach_the_next_reader() {
    let mut app = App::new();
    let (asker, received) = (app.root.join("asker.py"), app.root.join("received"));
    // Asks from a raw terminal (as herdr's client), stays the foreground job a while without reading (the helper answers
    // into a full queue), then ends.
    std::fs::write(&asker, concat!(
        "import os,time,tty\n",
        "tty.setraw(0)\n",
        "q=(b'\\x1b]10;?\\x1b\\\\\\x1b]11;?\\x1b\\\\'+b''.join(b'\\x1b]4;%d;?\\x1b\\\\'%i for i in range(256)))*20+b'\\x1b[c'\n",
        "os.write(1,q)\n",
        "time.sleep(0.5)\n")).unwrap();
    let go = app.root.join("go");
    let command = format!("set -m; while [ ! -e '{}' ]; do sleep 0.01; done; python3 '{}'; stty raw -echo; exec cat > '{}'",
        go.display(), asker.display(), received.display());
    app.call(1, commands::MuxCreate::PART, commands::MuxCreate::ID, api::MuxCreateParams { parent: 0, login: Some(true), command: Some(script(&command)), ..Default::default() }.encoded());
    let pane = commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    // A view's settings give the terminal its colours: colour queries are answered from then on.
    app.call(2, commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 2, pane, grid: None, above: None }.encoded());
    app.result(2);
    app.call(3, commands::PtyOpen::PART, commands::PtySettings::ID, api::PtySettingsParams { object: 2, ..Default::default() }.encoded());
    app.result(3);
    std::fs::write(&go, b"").unwrap();
    // The next job reads what the terminal holds for it: whatever was written while the asker ran, and what came after.
    let (start, mut last, mut since) = (Instant::now(), 0, Instant::now());
    for _ in 0.. {
        let size = std::fs::metadata(&received).map_or(0, |m| m.len());
        if size != last { (last, since) = (size, Instant::now()); }
        if last > 0 && since.elapsed() > Duration::from_secs(1) || start.elapsed() > Duration::from_secs(10) { break }
        io::wait(&[], Some(50));
    }
    let got = std::fs::read(&received).unwrap_or_default();
    let has = |needle: &[u8]| got.windows(needle.len()).any(|w| w == needle);
    assert!(!has(b"[?62;"), "answers written after the asker ended reached the next reader: {} bytes", got.len());
    app.end();
}
