//! A multiplexer's own command (mux.command: a tmux prefix binding's server command, upstream PrefixAction.tmux) run on
//! the node's server as the helper's control client. mux.local.test.rs's harness; needs tmux.
use super::*;

#[test]
fn steady_tmux_sizing_preserves_the_windows_the_app_does_not_size() {
    if isolation::isolated() { return; }
    let mut tmux=Tmux::start("new-session -s edge -x 120 -y 40 \\; new-window -d");
    tmux.until(&|t|t.trees.get(&3).is_some_and(|tree|tree.sessions.first().is_some_and(|s|s.windows.len()==2)));
    assert!(Tmux::command(&tmux.child.root,"tmux").args(["set-window-option","-g","window-size","latest"]).status().unwrap().success());
    tmux.send(40,commands::MuxOpen::ID,api::MuxOpenParams{object:40,key:MuxKey::Backends,features:Some(vec!["sizes.steady".into()])}.encoded());
    tmux.until(&|t|t.results.contains_key(&40));
    let session=&tmux.trees[&3].sessions[0];
    let active=session.active.unwrap();
    let sibling=session.windows.iter().find(|w|w.id!=active).unwrap().id;
    let grid=|t:&Tmux,id|{let window=t.trees[&3].sessions[0].windows.iter().find(|w|w.id==id).unwrap();let layout=window.layout.as_ref().unwrap();(layout.cols,layout.rows)};
    assert_eq!(grid(&tmux,active),(120,40));
    for (call,cols) in [(41,50),(42,60)] {
        tmux.send(call,commands::MuxResize::ID,api::MuxResizeParams{node:sibling,cols,rows:30}.encoded());
        tmux.until(&|t|t.results.contains_key(&call));
        assert_eq!(tmux.results[&call],Outcome::Ok(Vec::new()));
        assert_eq!(grid(&tmux,sibling),(cols,30));
        assert_eq!(grid(&tmux,active),(120,40),"an unsized sibling retains its original grid");
    }
}

/// A shell pane attached to `edge` (tree object 5) whose one window is split in two: the window and its active pane.
fn split() -> (Tmux, u16, u16) {
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.attach(8, pane, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
    assert!(Tmux::command(&tmux.child.root, "tmux").args(["split-window", "-h", "-t", "edge"]).status().unwrap().success());
    tmux.until(&|t| t.trees[&5].sessions[0].windows[0].panes.len() == 2 && t.trees[&5].sessions[0].windows[0].active.is_some());
    let window = &tmux.trees[&5].sessions[0].windows[0];
    let (id, active) = (window.id, window.active.unwrap());
    (tmux, id, active)
}

fn active(tmux: &Tmux) -> Option<u16> { tmux.trees[&5].sessions[0].windows[0].active }

/// A pane command runs on the window's server and its effect shows in the next tree: select-pane -L leaves the split's
/// new (right) pane, -R comes back to it, each answered ok.
#[test]
fn a_tmux_command_runs_on_its_server_and_the_tree_shows_it() {
    if isolation::isolated() { return; }
    let (mut tmux, window, right) = split();
    tmux.send(10, commands::MuxCommand::ID, api::MuxCommandParams { node: window, text: "select-pane -L".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&10) && active(t) != Some(right));
    let left = active(&tmux);
    tmux.send(11, commands::MuxCommand::ID, api::MuxCommandParams { node: window, text: "select-pane -R".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&11) && active(t) == Some(right));
    assert_eq!((&tmux.results[&10], &tmux.results[&11], left.is_some()), (&Outcome::Ok(Vec::new()), &Outcome::Ok(Vec::new()), true));
    // A send-prefix binding has one reply too; the following command must stay in step on the same control client.
    tmux.send(12, commands::MuxCommand::ID, api::MuxCommandParams { node: window, text: "send-prefix".into() }.encoded());
    tmux.send(13, commands::MuxCommand::ID, api::MuxCommandParams { node: window, text: "select-pane -L".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&13) && active(t) == left);
    assert_eq!((&tmux.results[&12], &tmux.results[&13]), (&Outcome::Ok(Vec::new()), &Outcome::Ok(Vec::new())));
}

/// Only one command with exactly one control reply goes to the control channel (the reply count keeps the client in
/// step): another command, a list (`;`), a block, or a control character (a newline would be a second line, any command)
/// is refused and nothing of it runs; tmux's own refusal comes back as the answer.
#[test]
fn only_one_single_reply_tmux_command_runs_and_tmux_errors_come_back() {
    if isolation::isolated() { return; }
    let (mut tmux, window, _) = split();
    let marker = tmux.child.root.join("ran");
    let touch = format!("run-shell 'touch {}'", marker.display());
    let refused = [
        touch.clone(),
        format!("select-pane -R; {touch}"),
        format!("select-pane -R \\; {touch}"),
        format!("select-pane -R\n{touch}"),
        format!("select-pane -R\r{touch}"),
        "select-pane -R {".into(),
    ];
    for (call, text) in (20..).zip(&refused) {
        tmux.send(call, commands::MuxCommand::ID, api::MuxCommandParams { node: window, text: text.clone() }.encoded());
    }
    tmux.send(30, commands::MuxCommand::ID, api::MuxCommandParams { node: window, text: "select-pane -t %999".into() }.encoded());
    tmux.send(31, commands::MuxCommand::ID, api::MuxCommandParams { node: window, text: "select-pane -R".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&31));
    let answers: Vec<_> = (20..20 + refused.len() as u64).chain([30, 31]).map(|call| tmux.results.get(&call).cloned()).collect();
    let unsupported = Some(Outcome::Error("unsupported: this tmux command cannot run from Dispatch".into()));
    let expected: Vec<_> = refused.iter().map(|_| unsupported.clone()).chain([Some(Outcome::Error("can't find pane: %999".into())), Some(Outcome::Ok(Vec::new()))]).collect();
    assert_eq!((answers, marker.exists()), (expected, false));
}

/// A native pane has no multiplexer to run a command on (Settings' prefix keys for all spaces use tmux's table there).
#[test]
fn a_native_pane_has_no_multiplexer_command() {
    if isolation::isolated() { return; }
    let (mut tmux, pane) = Tmux::shell(1, None);
    tmux.send(10, commands::MuxCommand::ID, api::MuxCommandParams { node: pane, text: "select-pane -R".into() }.encoded());
    tmux.until(&|t| t.results.contains_key(&10));
    assert_eq!(tmux.results[&10], Outcome::Error("unsupported: a native space has no multiplexer".into()));
}

/// Upstream T1/T4: session overrides (not just global options), prefix2, repeat flags and fresh reads reach the typed caller.
#[test]
fn a_tmux_prefix_table_reads_session_options_and_changes() {
    if isolation::isolated() { return; }
    let (mut tmux, window, _) = split();
    for args in [
        vec!["set-option", "-g", "prefix", "C-b"],
        vec!["set-option", "-t", "edge", "prefix", "C-a"],
        vec!["set-option", "-g", "prefix2", "F12"],
        vec!["set-option", "-t", "edge", "repeat-time", "1234"],
        vec!["bind-key", "c", "split-window", "-h"],
        vec!["bind-key", "-r", "Up", "select-pane", "-U"],
    ] { assert!(Tmux::command(&tmux.child.root, "tmux").args(args).status().unwrap().success()); }
    let read = |tmux: &mut Tmux, call| {
        tmux.send(call, commands::MuxPrefix::ID, api::MuxPrefixParams { node: window }.encoded());
        tmux.until(&|t| t.results.contains_key(&call));
        let Outcome::Ok(bytes) = &tmux.results[&call] else { panic!("{:?}", tmux.results[&call]); };
        commands::MuxPrefix::read_result(bytes).unwrap()
    };
    let table = read(&mut tmux, 20);
    assert_eq!((table.key.as_deref(), table.prefix2.as_deref(), table.repeat_ms), (Some("C-a"), Some("F12"), Some(1234)));
    assert!(table.bindings.contains(&api::MuxPrefixBinding { key: "c".into(), command: "split-window -h".into(), repeat: false }));
    assert!(table.bindings.contains(&api::MuxPrefixBinding { key: "Up".into(), command: "select-pane -U".into(), repeat: true }));
    for args in [["set-option", "-t", "edge", "prefix", "C-q"], ["set-option", "-t", "edge", "prefix2", "None"]] {
        assert!(Tmux::command(&tmux.child.root, "tmux").args(args).status().unwrap().success());
    }
    let table = read(&mut tmux, 21);
    assert_eq!((table.key.as_deref(), table.prefix2), (Some("C-q"), None));
    assert!(Tmux::command(&tmux.child.root, "tmux").args(["set-option", "-u", "-t", "edge", "prefix"]).status().unwrap().success());
    assert_eq!(read(&mut tmux, 22).key.as_deref(), Some("C-b"));
}
