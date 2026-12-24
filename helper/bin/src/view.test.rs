use super::*;

#[allow(dead_code)]
#[path = "../../term/src/fixture.rs"]
mod fixture;


#[test]
fn interactive_ssh_arguments() {
    // SSHTransportTests' launch cases: connection options, OpenSSH's joining, and native passthrough.
    let cases: &[(&[&str], Option<(&str, &[&str], Option<&str>)>)] = &[
        (&["host"], Some(("host", &[], None))),
        (&["-vp2222", "user@host"], Some(("user@host", &["-v", "-p", "2222"], None))),
        (&["-F", "settings", "-o", "ProxyJump=jump", "--", "host"], Some(("host", &["-F", "settings", "-o", "ProxyJump=jump"], None))),
        (&["-tt", "-iidentity", "host"], Some(("host", &["-i", "identity"], None))),
        (&["-i", "--", "host"], Some(("host", &["-i", "--"], None))),
        (&["-vv", "-p2222", "-i", "key with spaces", "-J", "jump", "-tt", "--", "user@host", "printf", "'%s'", "hello"],
            Some(("user@host", &["-v", "-v", "-p", "2222", "-i", "key with spaces", "-J", "jump"], Some("printf '%s' hello")))),
        (&["-tt", "host", "tmux", "-CC"], Some(("host", &[], Some("tmux -CC")))),
        (&["-tt", "host", "printf PROFILE_SHELL_READY; exec /bin/zsh -l"], Some(("host", &[], Some("printf PROFILE_SHELL_READY; exec /bin/zsh -l")))),
        (&["-t", "host", "ls", "-la"], Some(("host", &[], Some("ls -la")))),
        (&["-tt", "host", ""], Some(("host", &[], Some("")))),
        (&["-L8080:localhost:80", "-R", "9090:localhost:90", "-D1080", "host"],
            Some(("host", &["-L", "8080:localhost:80", "-R", "9090:localhost:90", "-D", "1080"], None))),
        (&["-o", "RemoteCommand=none", "host"], Some(("host", &["-o", "RemoteCommand=none"], None))),
        (&[], None), (&["-p"], None), (&["--"], None), (&["-V"], None), (&["-Q", "cipher"], None),
        (&["-NT", "host"], None), (&["-Wtarget:22", "host"], None), (&["-f", "host"], None),
        (&["-n", "host"], None), (&["-s", "host", "sftp"], None), (&["-G", "host"], None),
        (&["-M", "host"], None), (&["-O", "check", "host"], None), (&["-S", "control", "host"], None),
        (&["-T", "host"], None), (&["host", "echo", "hello"], None), (&["-Z", "host"], None),
        (&["-t", "host", "-l", "alice"], Some(("host", &["-l", "alice"], None))), (&["-t", "host", "--", "top"], Some(("host", &[], Some("top")))),
        (&["-oRemoteCommand=uptime", "host"], None), (&["-o", "RemoteCommand=none uptime", "host"], None),
        (&["-o", "SessionType=none", "host"], None), (&["-oControlMaster=auto", "host"], None),
        (&["-o", "controlpath socket", "host"], None),
    ];
    for (args, expected) in cases {
        let args: Vec<String> = args.iter().map(|s| (*s).into()).collect();
        let expected = expected.map(|(host, options, command)| (host.to_string(), options.iter().map(|s| (*s).into()).collect::<Vec<_>>(), command.map(String::from)));
        assert_eq!(typed(&args), expected, "{args:?}");
    }
}

#[test]
fn raw_terminal_modes_follow_the_pty() {
    let mut state = messages::api::PtyState { cols: 80, rows: 24, kitty: 31, ..Default::default() };
    state.cursor_keys = true;
    state.keypad = true;
    state.backarrow = true;
    state.bracketed_paste = true;
    state.focus = true;
    state.modify_other_keys = true;
    state.mouse.0 = 4;
    state.mouse_format.0 = 4;
    state.alt_esc = true;
    state.paste_events = true;
    state.numlock = true;
    state.flags.alternate_scroll = true;
    let actual = snapshot(&state).unwrap().frame.display.modes;
    assert_eq!(actual, term::Modes {
        cursor_keys: true, keypad: true, backarrow: true, bracketed_paste: true, focus: true,
        modify_other_keys: true, kitty: 31, alternate_scroll: true, alt_esc: true,
        mouse: term::MouseEvents::Any, mouse_format: term::MouseFormat::SgrPixels,
        paste_events: true, numlock: true, ..term::Modes::default()
    });
}

#[test]
fn history_rejection_keeps_the_requested_catalog_version() {
    let range = messages::api::PtyHistoryRange { start: 10, end: 20 };
    let mut history = History { waiting: Some((7, range.clone(), 1)), ..Default::default() };
    assert!(!history.reject(8));
    assert_eq!(history, History { waiting: Some((7, range, 1)), ..Default::default() });
    assert!(history.reject(7));
    assert_eq!(history, History { failed: Some(1), ..Default::default() });
}

#[test]
fn history_catalogs_skip_reflow_and_advance_past_pruned_rows() {
    use std::os::fd::OwnedFd;
    for (next, blocks, reflow, end, waiting, gaps) in [
        (Some(0), vec![], vec![], 10, None, 1),
        (Some(0), vec![(10, 25)], vec![(10, 20)], 25, Some((7, messages::api::PtyHistoryRange { start: 20, end: 25 }, 1)), 1),
        (None, vec![(10, 20), (20, 30)], vec![(10, 30)], 30, Some((7, messages::api::PtyHistoryRange { start: 10, end: 20 }, 1)), 0),
    ] {
        let (stream, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let pipe = crate::surface::Pipe::new(File::from(OwnedFd::from(stream.try_clone().unwrap())), File::from(OwnedFd::from(stream)), None, false).unwrap();
        let mut client = Client { remote: crate::relay::Remote::Attached(pipe), start: Instant::now(), serial: 7, pty: None, mux: None, journal: Default::default(), owed: Default::default(), door: Default::default() };
        // A nonempty prior cursor here represents a viewer that already received history.
        let mut history = History { next, holds: next.is_some(), ..Default::default() };
        let state = messages::api::PtyState { cols: 80, history_start: 10, history_end: end,
            history_blocks: blocks.into_iter().map(|(start, end)| messages::api::PtyHistoryRange { start, end }).collect(),
            history_reflow: reflow.into_iter().map(|(start, end)| messages::api::PtyHistoryRange { start, end }).collect(), ..Default::default() };
        history.view(&state);
        history.open(&mut client, 1, 1, 80).unwrap();
        assert_eq!((history.next, &history.waiting, history.lines.len()), (Some(waiting.as_ref().map_or(end, |(_, range, _)| range.start)), &waiting, gaps));
        if next.is_none() {
            let shown = term::Term::new(term::Config::default()).snapshot();
            for start in [10, 20] {
                let block = messages::api::PtyHistoryUpdate { object: SECOND, version: 1, history: messages::api::PtyHistory {
                    range: messages::api::PtyHistoryRange { start, end: start + 10 },
                    lines: vec![messages::api::PtyLine { cols: 80, ..Default::default() }; 10],
                } };
                history.heard(&block, &mut client).unwrap();
                assert!(!history.draw(&shown, &term::Target::FULL, false).is_empty());
                history.view(&state);
                history.open(&mut client, 1, 1, 80).unwrap();
                assert_eq!(history.waiting, (start == 10).then_some((9, messages::api::PtyHistoryRange { start: 20, end: 30 }, 1)));
            }
            history.view(&messages::api::PtyState { history_start: 30, history_end: 50,
                history_blocks: vec![messages::api::PtyHistoryRange { start: 30, end: 50 }],
                history_reflow: vec![messages::api::PtyHistoryRange { start: 30, end: 40 }], ..Default::default() });
            history.open(&mut client, 1, 2, 80).unwrap();
            assert_eq!(history.waiting, Some((11, messages::api::PtyHistoryRange { start: 40, end: 50 }, 2)));
        }
    }
}

#[test]
fn history_rendering_keeps_captured_rows_and_the_live_view() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../term/fixtures/json.stream");
    let mut source = term::Term::new(term::Config::default());
    for record in fixture::file(path.to_str().unwrap()) {
        match record.kind.as_str() {
            "size" => { source.resize(record.number(0) as u16, record.number(1) as u16); }
            "out" => { source.feed(&record.bytes); }
            _ => {}
        }
    }
    let cols = source.frame().display.cols;
    let lines = source.scrollback(0).take(2 * usize::from(source.frame().display.rows)).map(|unit| match unit {
        term::Unit::Scrollback { line, .. } => line,
        _ => unreachable!(),
    }).collect::<Vec<_>>();
    assert!(!lines.is_empty() && lines.iter().any(|line| line.wrapped), "the captured JSON has wrapped history");
    for rows in [1, 2, source.frame().display.rows] {
        let mut terminal = term::Term::new(term::Config { cols, rows, ..Default::default() });
        let shown = terminal.snapshot();
        let mut history = History { next: Some(lines.len() as u64), end: lines.len() as u64, lines: lines.clone().into(), ..Default::default() };
        for _ in 0..=lines.len() {
            if history.lines.is_empty() { break; }
            terminal.feed(&history.draw(&shown, &term::Target::FULL, false));
        }
        assert!(history.lines.is_empty());
        let got = terminal.scrollback(0).map(|unit| match unit { term::Unit::Scrollback { line, .. } => line, _ => unreachable!() }).collect::<Vec<_>>();
        assert_eq!((got, terminal.snapshot().view()), (lines.clone(), shown.view()), "{rows} rows");
    }
}

#[test]
fn mosh_uses_stock_arguments() {
    let cases: &[(&[&str], Option<(&str, &[&str], &[(&str, &str)])>)] = &[
        (&["user@host"], Some(("user@host", &[], &[]))),
        (&["--ssh=ssh -p 2222", "-p", "60000:60100", "-n", "-4", "host"], Some(("host", &[], &[("ssh", "ssh -p 2222"), ("port", "60000:60100"), ("predict", "never"), ("family", "inet")]))),
        (&["--", "host", "printf", "a b ' $c"], Some(("host", &["printf", "a b ' $c"], &[]))),
        (&["--family=inet6", "-6", "--bind-server=::1", "--port=61000", "--no-ssh-pty", "host"], Some(("host", &[], &[("family", "inet6"), ("bind-server", "::1"), ("port", "61000"), ("no-ssh-pty", "")]))),
        (&["--server", "custom mosh-server", "host"], None), (&["--client=/custom/client", "host"], None),
        (&["--local", "host"], None), (&["--experimental-remote-ip=remote", "host"], None), (&["--no-init", "host"], None),
        (&["-a", "host"], None), (&["-o", "host"], None), (&["--predict-overwrite", "host"], None),
        (&["--predict=always", "host"], None), (&["--predict=adaptive", "host"], None), (&["--predict=experimental", "host"], None),
        (&["--family=auto", "host"], None), (&["--family=all", "host"], None),
        (&["--family=prefer-inet", "host"], None), (&["--family=prefer-inet6", "host"], None),
        (&[], None), (&["--help"], None), (&["--version"], None), (&["--ssh"], None),
        (&["-n4", "host"], None), (&["-p61000", "host"], None), (&["--port=0", "host"], None), (&["--port=61001:61000", "host"], None),
        (&["--family=invalid", "host"], None), (&["--predict=invalid", "host"], None),
    ];
    for (args, expected) in cases {
        let args = args.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let expected = expected.map(|(host, command, options)| (host.to_string(), command.iter().map(|s| (*s).to_string()).collect::<Vec<_>>(), options.iter().map(|(k,v)| (k.to_string(),v.to_string())).collect::<std::collections::BTreeMap<_,_>>()));
        assert_eq!(mosh(&args).map(|p| (p.host, p.command, p.options)), expected, "{args:?}");
    }
}

/// The terminal frontend must consume local drawings without waiting for a host echo.
#[test]
fn queued_prediction_reaches_the_cli_without_host_output() {
    use messages::api::{self as a, Call, Envelope, EnvelopeCall, EnvelopeNotify, commands as c};
    use std::os::fd::OwnedFd;
    #[allow(dead_code)]
    #[path = "../../predict/src/session.rs"]
    mod session;
    let (stream, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    let pipe = crate::surface::Pipe::new(File::from(OwnedFd::from(stream.try_clone().unwrap())), File::from(OwnedFd::from(stream)), None, false).unwrap();
    let mut receivers = [crate::parts::pty::Receiver::default(), crate::parts::pty::Receiver::default()];
    let call = |id, command, params| Envelope::Call(EnvelopeCall { route: 0, call: id, part: c::PtyOpen::PART, command, params });
    for receiver in &mut receivers { receiver.relay(call(1, c::PtyOpen::ID, a::PtyOpenParams { object: 1, pane: 1, grid: None, above: None }.encoded()), 0); }
    let records = session::file(&format!("{}/../predict/fixtures/bash-edit.session", env!("CARGO_MANIFEST_DIR")));
    let mut term = term::Term::new(term::Config { cols: records[0].size.0, rows: records[0].size.1, scrollback: 0, ..Default::default() });
    let mut keys = 0;
    for r in records {
        if r.kind == "out" { term.feed(&r.bytes); }
        if r.kind != "key" { continue; }
        let s = term.snapshot(); let d = &s.frame.display;
        let state = a::PtyState { cols: d.cols, rows: d.rows,
            cursor: Some(a::PtyCursor { x: d.x, y: d.y, ..Default::default() }),
            lines: s.buffers[0].iter().map(|r| term::frames::drawing(&r.line)).collect(),
            prediction: Some(a::PtyPrediction { source: 1, written: (keys > 0).then_some(keys + 1), program: Some(1), column: d.x, row: d.y, ids: s.buffers[0].iter().map(|r| r.id).collect() }),
            ..Default::default() };
        let n = a::Notify::Pty(a::notify::Pty::State(a::PtyUpdate { object: 1, version: keys + 1, state: Some(state), final_state: None, status: None }));
        let (part, notify) = n.id();
        for receiver in &mut receivers { receiver.heard(0, Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: n.encoded() }), keys); }
        keys += 1;
        for receiver in &mut receivers { receiver.relay(call(keys + 1, c::PtySend::ID, a::PtySendParams { object: 1, bytes: r.bytes.clone() }.encoded()), keys); }
        if keys == 3 { break; }
        for receiver in &mut receivers { receiver.draw(keys); }
    }
    let [mut reference, receiver] = receivers;
    let expected = reference.draw(3);
    assert_eq!(expected.len(), 1);
    let mut client = Client { remote: crate::relay::Remote::Attached(pipe), start: Instant::now(), serial: 7, pty: Some(receiver), mux: None, journal: Default::default(), owed: Default::default(), door: Default::default() };
    let got = client.poll(&[], Some(0)).unwrap().unwrap().0;
    assert_eq!(got, expected, "queued drawing must not need host output");
}

/// Real UDP startup: a catalog arrives as state pieces, before there is any pty to receive.

/// An attached viewer shares its host's route with its parent local (the app's): the results of its own calls and
/// what is about its own objects are its; the rest goes to the parent on the host's route of the door's link (never on
/// route 0, the viewer's own word there), and the parent's go to the host. Its parent gone, the route is the viewer's alone.
#[test]
fn an_attached_viewer_shares_its_host_route_with_its_parent() {
    use messages::api::{self as a, Envelope, EnvelopeCall, EnvelopeNotify, EnvelopeResult, commands as c, notify};
    use std::os::unix::net::UnixStream;
    let (host, mut far) = UnixStream::pair().unwrap();
    let (parent, mut app) = UnixStream::pair().unwrap();
    let pipe = |stream| crate::surface::pipe(stream).unwrap();
    let mut client = Client { remote: crate::relay::Remote::Attached(pipe(host)), start: Instant::now(), serial: CALLS, pty: None, mux: None, journal: Default::default(), owed: Default::default(), door: Door { parent: Some(pipe(parent)), ..Default::default() } };
    let wrap = |n: a::Notify| Envelope::Notify(EnvelopeNotify { route: 0, part: n.id().0, notify: n.id().1, data: n.encoded() });
    let state = |object| wrap(a::Notify::Pty(notify::Pty::State(a::PtyUpdate { object, version: 1, state: Some(Default::default()), final_state: None, status: None })));
    let chunk = |object| wrap(a::Notify::Mux(notify::Mux::Chunk(a::StateChunk { object, index: 0, data: vec![1] })));
    let event = |object| wrap(a::Notify::Pty(notify::Pty::Event(a::PtyEvent { object, position: 0, what: a::PtyHappened::Step(a::PtyStep::Input) })));
    let result = |call| Envelope::Result(EnvelopeResult { route: 0, call, outcome: a::Outcome::Ok(Vec::new()) });
    let send = |stream: &mut UnixStream, envelopes: &[Envelope]| {
        let mut bytes = Vec::new();
        for e in envelopes { messages::wire::sized(&mut bytes, |out| e.write(out)); }
        stream.write_all(&bytes).unwrap();
    };
    let take = |stream: &mut UnixStream| {
        stream.set_nonblocking(true).unwrap();
        let mut bytes = Vec::new();
        assert_eq!(stream.read_to_end(&mut bytes).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        crate::surface::exchange(&mut bytes).unwrap()
    };
    let (mine, theirs) = (vec![result(CALLS), state(FIRST), chunk(SECOND), event(Some(FIRST))],
        vec![result(1), result(crate::relay::RESERVED), result(crate::relay::OWN), state(1), chunk(2), event(None), event(Some(3))]);
    send(&mut far, &[mine.clone(), theirs.clone()].concat());
    // The parent's link sends by class (spec "Protocols"): a pty's events are notifications, before its state.
    // On the host's route of the door's link: route 0 there is the viewer's own word.
    let theirs: Vec<_> = [result(1), result(crate::relay::RESERVED), result(crate::relay::OWN), event(None), event(Some(3)), state(1), chunk(2)].into_iter().map(door::hosted).collect();
    let asked = Envelope::Call(EnvelopeCall { route: 0, call: 5, part: c::MuxOpen::PART, command: c::MuxOpen::ID, params: a::MuxOpenParams { features: None, object: 3, key: a::MuxKey::Backends }.encoded() });
    send(&mut app, std::slice::from_ref(&asked));
    let got = client.poll(&[], Some(0)).unwrap().unwrap().0;
    assert_eq!((got, take(&mut app), take(&mut far)), (mine, theirs, vec![asked]));
    drop(app);
    far.set_nonblocking(false).unwrap();
    send(&mut far, &[result(1)]);
    let got = client.poll(&[], Some(0)).unwrap().unwrap().0;
    assert_eq!((got, client.door.parent.is_none()), (vec![result(1)], true));
}

/// The parent's calls wait for the viewer's login terminal: while the host makes it (`Door::held`, the shell exists
/// before any integration call reaches the host, as the old login shell ran before its helper), what the app asks is
/// held in its order, not sent; a grant it withdraws then cannot refuse the login's own shell.
#[test]
fn a_viewer_holds_its_parents_calls_until_its_login_terminal_exists() {
    use messages::api::{self as a, Envelope, EnvelopeCall, commands as c};
    use std::os::unix::net::UnixStream;
    let (host, mut far) = UnixStream::pair().unwrap();
    let (parent, mut app) = UnixStream::pair().unwrap();
    let pipe = |stream| crate::surface::pipe(stream).unwrap();
    let queued = Envelope::Call(EnvelopeCall { route: 0, call: 4, part: c::StatsGet::PART, command: c::StatsGet::ID, params: a::StatsGetParams {}.encoded() });
    let mut client = Client { remote: crate::relay::Remote::Attached(pipe(host)), start: Instant::now(), serial: CALLS, pty: None, mux: None, journal: Default::default(),
        owed: Default::default(), door: Door { parent: Some(pipe(parent)), held: Some(vec![queued.clone()]), ..Default::default() } };
    let asked = Envelope::Call(EnvelopeCall { route: 0, call: 5, part: c::PermissionSet::PART, command: c::PermissionSet::ID, params: a::PermissionGrant { capabilities: Vec::new() }.encoded() });
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| asked.write(out));
    app.write_all(&bytes).unwrap();
    client.poll(&[], Some(0)).unwrap();
    far.set_nonblocking(true).unwrap();
    let mut sent = Vec::new();
    assert_eq!(far.read_to_end(&mut sent).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!((sent, client.door.held), (Vec::new(), Some(vec![queued, asked])));
}

/// The viewer closes only what it holds (the host refuses a close of another's object): each object its own open made,
/// once, while the open was not refused, and nothing once its door has closed.
#[test]
fn a_viewer_closes_only_the_objects_it_holds() {
    use messages::api::{self as a, Envelope, EnvelopeCall, EnvelopeResult, commands as c};
    use std::os::unix::net::UnixStream;
    let (host, mut far) = UnixStream::pair().unwrap();
    let mut client = Client { remote: crate::relay::Remote::Attached(crate::surface::pipe(host).unwrap()), start: Instant::now(), serial: CALLS, pty: None, mux: None,
        journal: Default::default(), owed: Default::default(), door: Default::default() };
    let wrap = |call, command: a::Command| Envelope::Call(EnvelopeCall { route: 0, call, part: command.id().0, command: command.id().1, params: command.encoded() });
    let tree = (c::MuxOpen::command(a::MuxOpenParams { features: None, object: SECOND, key: a::MuxKey::Pane(a::MuxKeyPane { id: 1 }) }), c::MuxClose::command(a::MuxCloseParams { object: SECOND }));
    let view = (c::PtyOpen::command(a::PtyOpenParams { object: FIRST, pane: 1, grid: None, above: None }), c::PtyClose::command(a::PtyCloseParams { object: FIRST }));
    let range = |start| (c::PtyHistory::command(a::PtyHistoryParams { object: SECOND, pane: 1, range: a::PtyHistoryRange { start, end: start + 10 } }), c::PtyClose::command(a::PtyCloseParams { object: SECOND }));
    let mut sent = Vec::new();
    let open = |client: &mut Client, sent: &mut Vec<Envelope>, (open, close): (a::Command, a::Command)| {
        sent.push(wrap(client.serial, open.clone()));
        client.open(open, close).unwrap()
    };
    let (mux, _, refused, held) = (open(&mut client, &mut sent, tree.clone()), open(&mut client, &mut sent, view.clone()), open(&mut client, &mut sent, range(0)), open(&mut client, &mut sent, range(10)));
    let answer = |call, outcome| Envelope::Result(EnvelopeResult { route: 0, call, outcome });
    let mut bytes = Vec::new();
    for e in [answer(mux, a::Outcome::Ok(Vec::new())), answer(refused, a::Outcome::Error("the history range was pruned".into())), answer(held, a::Outcome::Ok(Vec::new()))] {
        messages::wire::sized(&mut bytes, |out| e.write(out));
    }
    far.write_all(&bytes).unwrap();
    client.poll(&[], Some(0)).unwrap().unwrap();
    // The view's result is still on its way: it is held.
    let mut serial = client.serial;
    client.close(held).unwrap();
    client.close(held).unwrap();
    client.close(refused).unwrap();
    client.release().unwrap();
    for close in [range(10).1, tree.1, view.1] { sent.push(wrap(serial, close)); serial += 1; }
    let again = open(&mut client, &mut sent, range(20));
    client.door.closed = true;
    client.close(again).unwrap();
    client.release().unwrap();
    far.set_nonblocking(true).unwrap();
    let mut got = Vec::new();
    assert_eq!(far.read_to_end(&mut got).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!((crate::surface::exchange(&mut got).unwrap(), client.owed.len()), (sent, 0));
}

/// A lingering login (its terminal gone, its UDP route on) lets its route go without a bye only to a local that took it
/// over: its udp.open through the login answered. A local that lets go otherwise (it asked nothing, or its take-over was
/// refused) leaves the route to the login, which closes it.
#[test]
fn a_lingering_login_is_taken_over_only_by_an_answered_udp_open() {
    use messages::api::{self as a, Envelope, EnvelopeCall, EnvelopeResult, commands as c};
    use std::os::unix::net::UnixStream;
    let send = |stream: &mut UnixStream, e: Envelope| { let mut bytes = Vec::new(); messages::wire::sized(&mut bytes, |out| e.write(out)); stream.write_all(&bytes).unwrap(); };
    let open = Envelope::Call(EnvelopeCall { route: 0, call: crate::relay::OWN, part: c::UdpOpen::PART, command: c::UdpOpen::ID, params: a::UdpOpenParams::default().encoded() });
    let got = [Some(a::Outcome::Ok(a::UdpServer::default().encoded())), Some(a::Outcome::Error("permission_denied: This SSH feature is disabled".into())), None].map(|answer| {
        let (host, mut far) = UnixStream::pair().unwrap();
        let (parent, mut app) = UnixStream::pair().unwrap();
        let (notes, _signals) = UnixStream::pair().unwrap();
        notes.set_nonblocking(true).unwrap();
        let pipe = |stream| crate::surface::pipe(stream).unwrap();
        let mut client = Client { remote: crate::relay::Remote::Attached(pipe(host)), start: Instant::now(), serial: CALLS, pty: None, mux: None, journal: Default::default(), owed: Default::default(), door: Door { parent: Some(pipe(parent)), ..Default::default() } };
        if let Some(outcome) = answer {
            send(&mut app, open.clone());
            send(&mut far, Envelope::Result(EnvelopeResult { route: 0, call: crate::relay::OWN, outcome }));
            client.poll(&[], Some(0)).unwrap().unwrap();
        }
        drop(app);
        linger(&mut client, &std::os::fd::OwnedFd::from(notes)).unwrap()
    });
    assert_eq!(got, [true, false, false]);
}

/// Its local's own udp.open and udp.close through the login (relay.rs OWN: taking the route over) name the login's
/// UDP namespace when they name none, and keep the one they name: a Reconnect's route this login took over is on the
/// Reconnect's server, where the app's objects are. Named the login's, the host gave a fresh server that owned none of
/// them, and the app's closes there were refused ("this connection does not own that object", HostTint).
#[test]
fn a_locals_own_udp_calls_keep_the_namespace_they_name() {
    use messages::api::{self as a, Envelope, EnvelopeCall, commands as c};
    use std::os::unix::net::UnixStream;
    let (host, mut far) = UnixStream::pair().unwrap();
    let (parent, mut app) = UnixStream::pair().unwrap();
    let pipe = |stream| crate::surface::pipe(stream).unwrap();
    let mut client = Client { remote: crate::relay::Remote::Attached(pipe(host)), start: Instant::now(), serial: CALLS, pty: None, mux: None,
        journal: Default::default(), owed: Default::default(), door: Door { parent: Some(pipe(parent)), ..Default::default() } };
    client.journal.client = Some("login".into());
    let own = |command: a::Command| Envelope::Call(EnvelopeCall { route: 0, call: crate::relay::OWN, part: command.id().0, command: command.id().1, params: command.encoded() });
    let open = |client: Option<&str>| own(c::UdpOpen::command(a::UdpOpenParams { client: client.map(Into::into), ..Default::default() }));
    let close = |client: Option<&str>| own(c::UdpClose::command(a::UdpCloseParams { port: 7, client: client.map(Into::into), ..Default::default() }));
    let mut bytes = Vec::new();
    for e in [open(None), open(Some("route")), close(None), close(Some("route"))] { messages::wire::sized(&mut bytes, |out| e.write(out)); }
    app.write_all(&bytes).unwrap();
    client.poll(&[], Some(0)).unwrap();
    far.set_nonblocking(true).unwrap();
    let mut sent = Vec::new();
    assert_eq!(far.read_to_end(&mut sent).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(crate::surface::exchange(&mut sent).unwrap(), vec![open(Some("login")), open(Some("route")), close(Some("login")), close(Some("route"))]);
}

/// Upstream SSHShellParseTests (SSHInvocation): the launcher reads options after the host, as OpenSSH does,
/// and leaves commands and control uses to ssh.
#[test]
fn the_launcher_reads_options_after_the_host() {
    let typed_line = |line: &str| typed(&line.split(' ').map(String::from).collect::<Vec<_>>());
    let strings = |values: &[&str]| values.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    assert_eq!(typed_line("nightly -l alice"), Some(("nightly".into(), strings(&["-l", "alice"]), None)));
    assert_eq!(typed_line("-4 nightly -p 2222 -luser").map(|t| t.1), Some(strings(&["-4", "-p", "2222", "-l", "user"])));
    assert_eq!(typed_line("alice@nightly -l bob").map(|t| t.1), Some(strings(&[])), "The destination's user wins, as in OpenSSH");
    assert_eq!(typed_line("-l bob alice@nightly").map(|t| t.1), Some(strings(&["-l", "bob"])));
    assert_eq!(typed_line("nightly -t -l alice top"), Some(("nightly".into(), strings(&["-l", "alice"]), Some("top".into()))));
    for line in ["nightly -l alice ls", "nightly -- -l alice", "-- nightly -l alice", "nightly -N", "nightly -O exit",
                 "nightly -o ControlMaster=yes", "nightly -l"] {
        assert_eq!(typed_line(line), None, "{line}");
    }
}

/// A shared app view kept the launching screen in place while the viewer was silent. Its first
/// handback frame must replace every cell, not draw a blank-model diff over old local output.
#[test]
fn a_shared_terminal_handback_leaves_no_local_suffix() {
    assert_clean_handback("head % printf 'LOCAL_ROW\\n'; ssh user@host", "REMOTE_ROW");
}

#[test]
fn a_shared_terminal_handback_leaves_no_trailing_character() {
    // The old local row happens to have an 8 just beyond the new row's end. This is stale
    // content, not an injected key or an assertion about which byte caused the GUI observation.
    assert_clean_handback("user@host:~$ printf 'REMOTE_ROW\\n'; exit8", "user@host:~$ printf 'REMOTE_ROW\\n'; exit");
}

/// ssh typed in a local tab: the host's pane starts with blank rows where the tab showed this Mac's lines (pty.open's
/// above: the host never gets them). On handback the launching terminal keeps those lines and takes the host's rows
/// below them, as one local terminal would show the whole session.
#[test]
fn a_shared_handback_keeps_the_local_rows_the_host_holds_as_blanks() {
    let config = term::Config { cols: 40, rows: 8, ..Default::default() };
    let mut receiving = term::Term::new(config.clone());
    receiving.feed(b"LOCAL_ROW\r\nlocal% ssh host\r\n");
    let mut remote = term::Term::new(config.clone());
    remote.feed(b"\r\n\r\nremote% printf 'REMOTE_ROW\\n'\r\nREMOTE_ROW\r\nremote% exit");
    let state = remote.snapshot();
    assert_eq!(kept(&state), 2);
    let mut bytes = terminal_takeover(config.rows, true, kept(&state));
    bytes.extend(term::render(None, &state, &term::Target::FULL, &config));
    receiving.feed(&bytes);
    let lines = receiving.snapshot().buffers[0].iter().map(|row| row.line.cells.iter().map(|cell| row.line.text(*cell)).collect::<String>().trim_end().to_owned()).collect::<Vec<_>>();
    assert_eq!(&lines[..5], ["LOCAL_ROW", "local% ssh host", "remote% printf 'REMOTE_ROW\\n'", "REMOTE_ROW", "remote% exit"], "{lines:?}");
    assert_eq!(receiving.snapshot().frame.scrollback.1, 0, "a short shared transcript is not scrolled");
    // A host screen written from its top row keeps nothing of the launching terminal's.
    let mut remote = term::Term::new(config.clone());
    remote.feed(b"remote% exit");
    assert_eq!(kept(&remote.snapshot()), 0);
}

fn assert_clean_handback(old: &str, row: &str) {
    let config = term::Config { cols: 100, rows: 12, ..Default::default() };
    let mut receiving = term::Term::new(config.clone());
    receiving.feed(old.as_bytes());
    receiving.feed(b"\x1b[H");
    let mut remote = term::Term::new(config.clone());
    remote.feed(row.as_bytes());
    let state = remote.snapshot();
    let mut bytes = terminal_takeover(config.rows, true, kept(&state));
    bytes.extend(term::render(None, &state, &term::Target::FULL, &config));
    receiving.feed(&bytes);
    let lines = receiving.snapshot().buffers[0].iter().map(|row| row.line.cells.iter().map(|cell| row.line.text(*cell)).collect::<String>()).collect::<Vec<_>>();
    assert_eq!(lines[0].trim_end(), row, "handback left old local text: {lines:?}");
    assert_eq!(receiving.snapshot().frame.display.x, state.frame.display.x);
    assert_eq!(receiving.snapshot().frame.display.y, state.frame.display.y);
    assert_eq!(receiving.snapshot().frame.scrollback.1, 0, "short shared transcript must not be scrolled");
}

/// A host's notification and clipboard events are told to this terminal without any control of the host's: text that
/// spells another sequence (an ESC, a BEL, a C1) stays text, and the selection is one xterm knows.
#[test]
fn a_hosts_event_text_never_starts_a_sequence_here() {
    use messages::api::{PtyData, PtyHappened, PtyHappenedCopy, PtyHappenedNotify};
    let forged = "a\x1b]52;c;ZXZpbA==\x07b\u{9d}2;x\u{9c}c\r\n";
    let notify = told(&PtyHappened::Notify(PtyHappenedNotify { title: forged.into(), body: forged.into() }));
    assert_eq!(notify, b"\x1b]777;notify;a]52;c;ZXZpbA==b2;xc;a]52;c;ZXZpbA==b2;xc\x1b\\");
    let copy = |location| told(&PtyHappened::Copy(PtyHappenedCopy { location, contents: vec![PtyData { mime: "text/plain".into(), data: b"x".to_vec() }] }));
    assert_eq!(copy(b';'), b"\x1b]52;c;eA==\x1b\\");
    assert_eq!(copy(b'p'), b"\x1b]52;p;eA==\x1b\\");
}

/// In the viewer: a host's state larger than any terminal a helper makes builds none here (65535 a side was
/// gigabytes), and its versions go through the shared receiver (parts/pty/prediction.rs, saturating).
#[test]
fn a_hosts_state_past_the_grid_builds_no_terminal_here() {
    let state = |cols: u16, rows: u16| messages::api::PtyState { cols, rows, lines: vec![messages::api::PtyLine { cols, ..Default::default() }; usize::from(rows)], ..Default::default() };
    assert!(snapshot(&state(80, 2)).is_ok());
    assert!(snapshot(&state(4096, 65)).is_err());
    assert!(snapshot(&state(65535, 1)).is_err());
    assert!(snapshot(&state(1, 65535)).is_err());
}
