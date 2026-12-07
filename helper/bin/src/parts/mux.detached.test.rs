//! A tmux client detached on purpose (mux.local.test.rs's harness; needs tmux).
use super::*;

/// A tmux control client detached on purpose (a typed `tmux detach`: its %exit) takes its sessions with it, as
/// upstream's control route ended with its client: its backend's last tree shows none and the backend is gone, while the
/// server keeps the session for the next attach and the terminal it ran in goes on. Only a client cut off (a lost
/// connection: a_tmux_client_cut_off_ends_its_backend_with_the_tree_it_showed) keeps what it showed.
#[test]
fn a_tmux_client_detached_on_purpose_shows_no_session() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    Tmux::command(&tmux.child.root, "tmux").args(["detach-client"]).output().unwrap();
    tmux.until(&|t| t.gone.contains_key(&5));
    let last = tmux.gone.get(&5).cloned().flatten().map(|t| t.sessions.len());
    let kept = String::from_utf8(Tmux::command(&tmux.child.root, "tmux").args(["list-sessions", "-F", "#{session_name}"]).output().unwrap().stdout).unwrap();
    assert_eq!((last, kept.trim()), (Some(0), "edge"), "(sessions its last tree shows, the server's sessions)");
}
