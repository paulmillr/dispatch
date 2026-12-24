//! A pane killed while its screen capture runs (mux.local.test.rs's harness; needs tmux).
use super::*;

/// A pane the server splits off and then kills while the helper still captures its screen (each capture is a queued
/// control command): the failed capture is that pane's, not the control client's. The tree drops the pane and the
/// client goes on (a rename answers). Before, "can't find pane" ended the whole client: its queued refresh was
/// dropped and the tree kept the dead pane.
#[test]
fn a_pane_killed_during_its_capture_leaves_the_client_running() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    let targets = |t: &Tmux| t.trees[&5].sessions[0].windows[0].panes.iter().map(|p| p.target.clone().unwrap_or_default()).collect::<Vec<_>>();
    let first = targets(&tmux);
    let split = Tmux::command(&tmux.child.root, "tmux").args(["split-window", "-d", "-h", "-t", "edge", "-P", "-F", "#{pane_id}"]).output().unwrap();
    let key = String::from_utf8(split.stdout).unwrap().trim().to_owned();
    tmux.until(&|t| targets(t).len() == 2);
    assert!(Tmux::command(&tmux.child.root, "tmux").args(["kill-pane", "-t", &key]).status().unwrap().success());
    tmux.until(&|t| targets(t).len() == 1);
    let window = tmux.trees[&5].sessions[0].windows[0].id;
    tmux.send(10, commands::MuxRename::ID, api::MuxRenameParams { node: window, name: "after".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && t.trees[&5].sessions[0].windows[0].name == "after");
    assert_eq!((targets(&tmux), tmux.results.get(&10).cloned(), tmux.trees[&5].sessions[0].windows[0].name.clone()),
               (first, Some(Outcome::Ok(Vec::new())), "after".to_string()));
}
