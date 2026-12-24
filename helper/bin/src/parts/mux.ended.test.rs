//! How a borrowed tmux control client's source ends (mux.local.test.rs's harness; that file is at its size limit).
use super::*;

/// A source ended by the helper (here: its stream is malformed) gives its terminal back, as upstream refuses the stream and
/// reads its bytes as plain output (core control.rs `terminal_unavailable`, app `Surface.plain`): what the client that
/// still runs prints shows in its pane, and once it ends without tmux's own end (killed: no ST) an attach typed there
/// claims afresh. Needs tmux.
#[test]
fn a_tmux_source_that_ended_gives_its_terminal_back() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    let clients = Tmux::command(&tmux.child.root, "tmux").args(["list-clients", "-F", "#{client_control_mode} #{client_pid} #{client_tty}"]).output().unwrap();
    let (client, tty) = String::from_utf8(clients.stdout).unwrap().lines().find_map(|l| l.strip_prefix("1 ")?.split_once(' ').map(|(p, t)| (p.to_owned(), t.to_owned()))).expect("the control client");
    // A line no tmux writes, as if its client did (pane output without its pane): the stream is malformed.
    std::fs::OpenOptions::new().write(true).open(&tty).unwrap().write_all(b"\r\n%output broken\r\n").unwrap();
    tmux.until(&|t| t.gone.contains_key(&5));
    tmux.pty(11, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"display-message -p ALIVE-42\n".to_vec() }.encoded());
    let shown = |t: &Tmux| t.views.get(&4).cloned().flatten().is_some_and(|s| s.lines.iter().any(|l| l.text.trim_ascii_end() == b"ALIVE-42"));
    tmux.until(&shown);
    let alive = shown(&tmux);
    assert!(Command::new("kill").args(["-KILL", &client]).status().unwrap().success());
    // Typed once it is gone (a line typed before reaches the dying client).
    tmux.until(&|t| t.controls() == 0);
    tmux.trees.remove(&5);
    tmux.pty(12, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"tmux -f /dev/null -CC attach -t edge\n".to_vec() }.encoded());
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    assert_eq!((alive, tmux.trees.get(&5).is_some_and(|t| !t.sessions.is_empty())), (true, true), "views {:?}", tmux.views.get(&4));
}

/// A restore opens a session of a known server that no client shows yet with a control client of the helper's own (no
/// terminal carries it, so no terminal's end is its end): the restore completes with that session shown, as upstream's
/// restore attaches every listed session (HelperWorkspace restore -> mux.find). Needs tmux.
#[test]
fn a_tmux_restore_opens_a_session_no_client_shows() {
    if isolation::isolated() { return; }
    // As on an SSH exec channel, only the interactive login's profile puts tmux on PATH.
    let (mut tmux, pane) = Tmux::launch(&[("PATH", "/nonexistent")]).serve(1);
    assert!(!tmux.backends.as_ref().unwrap().multiplexers.iter().any(|m| m.kind == api::MuxKind::TMUX));
    let other = Tmux::command(&tmux.child.root, "tmux").args(["new-session", "-d", "-s", "other"]).output().unwrap();
    assert!(other.status.success());
    let backend = tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty() && t.key.is_some()));
    tmux.until(&|t| t.backends.as_ref().unwrap().backends.iter().any(|b| b.id == backend && b.target.is_some()));
    let catalog = tmux.backends.as_ref().unwrap();
    let kind = catalog.multiplexers.iter().find(|m| m.kind == api::MuxKind::TMUX).expect("the login's tmux client");
    assert!(kind.external && kind.program.is_none());
    assert_eq!(tmux.trees[&5].sessions.len(), 1, "the typed attach shows only its own session");
    let key = tmux.trees[&5].key.clone().expect("the server key");
    tmux.send(10, commands::MuxFind::ID, api::MuxFindParams { kind: api::MuxKind::TMUX, key }.encoded());
    let sessions = |t: &Tmux| t.trees.get(&5).map_or(0, |t| t.sessions.iter().filter(|s| !s.detached).count());
    tmux.until(&|t| t.results.contains_key(&10));
    assert_eq!(tmux.results.get(&10), Some(&Outcome::Ok(api::MuxFound { id: backend }.encoded())));
    tmux.until(&|t| sessions(t) == 2);
    assert_eq!(sessions(&tmux), 2, "trees {:?}", tmux.trees.get(&5));
}

/// Closing what holds a tmux server's last windows (mux.dismiss forced of its only session) ends the
/// server and with it the control client (%exit) before the close's own check can be read: the windows are gone, which
/// is what was asked, so the close succeeds (upstream close.rs `kill`: an exited client means its targets are gone, a
/// clean end; TmuxEdgeCase testExternalWindowsJoinTheActiveGroupAndClosingAGroupClosesAllItsTabs). Needs tmux.
#[test]
fn tmux_closing_a_servers_last_windows_succeeds_as_its_client_ends() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(2, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 2)));
    let session = tmux.trees[&5].sessions[0].id;
    tmux.send(10, commands::MuxDismiss::ID, api::MuxDismissParams { node: session, force: true, check: false }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && t.gone.contains_key(&5));
    let server = Tmux::command(&tmux.child.root, "tmux").args(["list-sessions"]).output().unwrap().status.success();
    assert_eq!((tmux.results.get(&10).cloned(), server, tmux.client(pane)),
        (Some(Outcome::Ok(api::MuxDismissed { closed: true, confirmation: false, detached: false }.encoded())), false, None));
}

/// A restore (mux.detach, detached false) the app sends while the pane's control client is already gone, before the
/// helper saw it go, reaches that client's source before its end: never written to the ended client, it is a restore
/// arriving after that end, and reopens the server with a client of the helper's own, as upstream reopens a server whose
/// restore lost its control client (mux.rs topology; TmuxEdgeCase testRestoreAllKeepsOtherServersPendingEntryWithSamePaneNumber).
/// The helper and the attach's shell are held so the call is taken before the client's end is seen. Needs tmux.
#[test]
fn a_restore_queued_on_a_client_that_ended_reopens_its_server() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(2, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 2)));
    let window = tmux.trees[&5].sessions[0].windows[0].id;
    tmux.send(10, commands::MuxDetach::ID, api::MuxDetachParams { node: window, detached: true }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && t.trees.get(&5).is_some_and(|t| !t.detached.is_empty()));
    let detached = tmux.trees[&5].detached[0].id;
    let clients = Tmux::command(&tmux.child.root, "tmux").args(["list-clients", "-F", "#{client_control_mode} #{client_pid}"]).output().unwrap();
    let client = String::from_utf8(clients.stdout).unwrap().lines().find_map(|l| l.strip_prefix("1 ").map(String::from)).expect("the control client");
    // The client's parent: the attach's shell.
    let shell = if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string(format!("/proc/{client}/stat")).unwrap();
        stat.rsplit_once(") ").unwrap().1.split_whitespace().nth(1).unwrap().to_owned()
    } else {
        String::from_utf8(Command::new("/bin/ps").args(["-o", "ppid=", "-p", &client]).output().unwrap().stdout).unwrap().trim().to_owned()
    };
    let helper = tmux.child.id().to_string();
    let signal = |signal: &str, pid: &str| assert!(Command::new("kill").args([signal, pid]).status().unwrap().success());
    signal("-STOP", &helper);
    signal("-STOP", &shell);
    signal("-KILL", &client);
    tmux.send(11, commands::MuxDetach::ID, api::MuxDetachParams { node: detached, detached: false }.encoded());
    signal("-CONT", &helper);
    let shown = |t: &Tmux| t.trees.get(&5).and_then(|t| t.sessions.iter().find(|s| !s.detached)).map_or(0, |s| s.windows.iter().filter(|w| !w.detached).count());
    tmux.until(&|t| t.results.contains_key(&11) && shown(t) == 2);
    signal("-CONT", &shell);
    assert_eq!((tmux.results.get(&11).cloned(), shown(&tmux), tmux.controls()), (Some(Outcome::Ok(Vec::new())), 2, 1), "trees {:?}", tmux.trees.get(&5));
}

/// A resize the app sends with a detach, in one batch (TmuxEdgeCase testRestoreAllKeepsOtherServersPendingEntryWithSamePaneNumber:
/// the remaining window takes the space the detached one left), goes to tmux at once, in order, without waiting for the
/// detach's answer, as upstream 2dc162c9 writes every mutation (actions.rs `mutate`): once the detach is answered and the
/// client is killed, the resize already had its reply and is answered by it, never "ended before the command was
/// written". Needs tmux.
#[test]
fn a_resize_sent_with_a_detach_is_answered_by_its_own_reply_when_the_client_is_killed() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(2, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 2 && s.windows.iter().all(|w| !w.panes.is_empty()))));
    let windows = tmux.trees[&5].sessions[0].windows.clone();
    let (gone, kept) = (windows[0].id, windows[1].panes[0].id);
    let clients = Tmux::command(&tmux.child.root, "tmux").args(["list-clients", "-F", "#{client_control_mode} #{client_pid}"]).output().unwrap();
    let client = String::from_utf8(clients.stdout).unwrap().lines().find_map(|l| l.strip_prefix("1 ").map(String::from)).expect("the control client");
    let mut bytes = Vec::new();
    for (call, command, params) in [
        (10, commands::MuxDetach::ID, api::MuxDetachParams { node: gone, detached: true }.encoded()),
        (11, commands::MuxResize::ID, api::MuxResizeParams { node: kept, cols: 98, rows: 38 }.encoded()),
    ] {
        messages::wire::sized(&mut bytes, |out| Envelope::Call(EnvelopeCall { route: 0, call, part: commands::MuxOpen::PART, command, params }).write(out));
    }
    tmux.to.write_all(&bytes).unwrap();
    tmux.until(&|t| t.results.contains_key(&10));
    assert!(Command::new("kill").args(["-KILL", &client]).status().unwrap().success());
    tmux.until(&|t| t.results.contains_key(&11));
    assert_eq!((tmux.results.get(&10).cloned(), tmux.results.get(&11).cloned()), (Some(Outcome::Ok(Vec::new())), Some(Outcome::Ok(Vec::new()))));
}
