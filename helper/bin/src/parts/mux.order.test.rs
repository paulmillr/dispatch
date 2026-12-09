//! Order on a pane a control client reads: what the app sends to that pane after a command that changes who reads it
//! (a detach ends tmux's control client, the shell reads again) reaches whoever reads after that command, never the
//! one before it. Upstream wrote the detach at once, in order with the pane's input (SSHBootstrapFallback
//! FALLBACK_AFTER_DETACH: typed text after detachSpace reached tmux as a command and was eaten).
use super::Tmux;
use messages::api::{self, Call, MuxKey, Outcome, commands};

/// The whole space detached and a command typed into the attach's pane at once, without waiting for the detach's
/// outcome (as the app types once its terminal shows again): the shell runs it. Needs tmux.
#[test]
fn input_after_a_detach_reaches_the_shell_not_the_control_client() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 1)));
    let space = tmux.trees[&5].sessions[0].id;
    let mark = tmux.child.root.join("ordered");
    tmux.send(10, commands::MuxDetach::ID, api::MuxDetachParams { node: space, detached: true }.encoded());
    tmux.pty(11, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: format!("touch {}\n", mark.display()).into_bytes() }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && t.client(pane).is_none() && mark.exists());
    assert_eq!((tmux.results.get(&10).cloned(), tmux.client(pane), tmux.controls(), mark.exists()),
        (Some(Outcome::Ok(Vec::new())), None, 0, true));
}

/// A client that ends flushes the input it did not read (tmux client.c: ST, then tcsetattr TCSAFLUSH), so what is typed
/// as it ends waits until it has exited, as upstream's input waits for the end of the control session (HelperWorkspace
/// `controlInput`: "Its input still belongs to the shell, never to the multiplexer's protocol"). strace holds each of
/// the client's ioctls back, so its flush comes well after its %exit and ST are read. Needs tmux and strace (Linux).
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "needs strace, which is Linux's")]
fn input_typed_as_a_client_ends_is_not_flushed_by_it() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    let attach = b"strace -f -qq -o /dev/null -e trace=ioctl -e inject=ioctl:delay_enter=200000 tmux -f /dev/null -CC attach -t edge\n";
    tmux.pty(8, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: attach.to_vec() }.encoded());
    tmux.until(&|t| t.client(pane).is_some());
    let backend = tmux.client(pane).expect("the pane's client");
    tmux.send(9, commands::MuxOpen::ID, api::MuxOpenParams { features: None, object: 5, key: MuxKey::Backend(api::MuxKeyBackend { id: backend }) }.encoded());
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 1)));
    let space = tmux.trees[&5].sessions[0].id;
    let mark = tmux.child.root.join("ordered");
    tmux.send(10, commands::MuxDetach::ID, api::MuxDetachParams { node: space, detached: true }.encoded());
    tmux.pty(11, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: format!("touch {}\n", mark.display()).into_bytes() }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && mark.exists());
    assert_eq!((tmux.results.get(&10).cloned(), tmux.client(pane), tmux.controls(), mark.exists()),
        (Some(Outcome::Ok(Vec::new())), None, 0, true));
}

/// A detached space restored after its client ended runs on a client of the helper's own (no terminal carries it): the
/// attach's pane is its shell's again, and what is typed there runs, as upstream released that pane's input with the
/// control session's end. Needs tmux.
#[test]
fn input_to_the_pane_reaches_the_shell_while_a_restore_shows_its_session() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| t.sessions.first().is_some_and(|s| s.windows.len() == 1)));
    let space = tmux.trees[&5].sessions[0].id;
    tmux.send(10, commands::MuxDetach::ID, api::MuxDetachParams { node: space, detached: true }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && t.client(pane).is_none() && t.controls() == 0);
    let retained = tmux.trees[&5].sessions.iter().find(|s| s.detached).map(|s| s.id).expect("the detached session");
    tmux.send(11, commands::MuxDetach::ID, api::MuxDetachParams { node: retained, detached: false }.encoded());
    let shown = |t: &Tmux| t.trees.get(&5).is_some_and(|t| t.sessions.iter().any(|s| !s.detached));
    tmux.until(&|t| t.results.contains_key(&11) && shown(t));
    let mark = tmux.child.root.join("typed");
    tmux.pty(12, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: format!("touch {}\n", mark.display()).into_bytes() }.encoded());
    tmux.until(&|t| mark.exists());
    assert_eq!((tmux.results.get(&11).cloned(), shown(&tmux), tmux.controls(), mark.exists()), (Some(Outcome::Ok(Vec::new())), true, 1, true));
}
