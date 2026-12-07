//! A command on a node that ended (mux.local.test.rs's harness; needs tmux).
use super::*;

/// A node no tree shows any more (a pane the server closed while the app still showed it: its view resizes as it goes)
/// answers gone to every command that names it (the app's "expired", never shown), as a focus on an ended pane does;
/// never another backend's refusal. TmuxIntegrationTests ControlMode: a mux.resize of a killed tmux pane, sent after the
/// tree without it, answered "the native node is not known" and showed as the helper's error.
#[test]
fn a_command_on_a_node_that_ended_answers_gone() {
    if isolation::isolated() { return; }
    let (mut tmux, _) = Tmux::shell(1, None);
    let ended = u16::MAX;
    let calls = [
        (10, commands::MuxResize::ID, api::MuxResizeParams { node: ended, cols: 20, rows: 10 }.encoded()),
        (11, commands::MuxRename::ID, api::MuxRenameParams { node: ended, name: "gone".into() }.encoded()),
        (12, commands::MuxCommand::ID, api::MuxCommandParams { node: ended, text: "select-pane -R".into() }.encoded()),
        (13, commands::MuxZoom::ID, api::MuxZoomParams { window: ended, ..Default::default() }.encoded()),
    ];
    for (call, command, params) in calls { tmux.send(call, command, params); }
    tmux.until(&|t| (10..14).all(|call| t.results.contains_key(&call)));
    assert_eq!((10..14).map(|call| tmux.results.get(&call).cloned()).collect::<Vec<_>>(), vec![Some(Outcome::Gone); 4]);
}
