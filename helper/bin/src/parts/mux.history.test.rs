//! A view's history pushed to the app (mux.local.test.rs's harness; that file is at its size limit).
use super::*;

/// A view's history reaches the app unasked (spec "Mosh": the main view, then everything else; "State machines": "push
/// only what the receiver doesn't already have, never a pull"): after a pane's output scrolled past its screen, the
/// helper pushes the pane's history on the view's own object, never before that view's first state, each row once and in
/// order (spec "State machines": what the receiver already has is not sent again), until the app holds the newest state's history
/// to its end, with every row the output wrote.
#[test]
fn a_views_history_is_pushed_after_its_state_without_being_asked() {
    if isolation::isolated() { return; }
    let mut t = Tmux::open(None);
    let session = t.trees[&2].sessions[0].id;
    t.send(4, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: Some("/bin/sh".into()), wait: false, login: None, detached: false, environment: None }.encoded());
    t.until(&|t| t.results.contains_key(&4));
    let Some(Outcome::Ok(bytes)) = t.results.get(&4) else { panic!("create: {:?}", t.results.get(&4)) };
    let pane = commands::MuxCreate::read_result(bytes).unwrap().pane;
    t.pty(5, commands::PtyOpen::ID, api::PtyOpenParams { object: 77, pane, grid: None, above: None }.encoded());
    t.until(&|t| t.results.contains_key(&5));
    let rows = 300;
    let text = |line: &api::PtyLine| String::from_utf8_lossy(&line.text.iter().copied().filter(|b| *b >= 0x20).collect::<Vec<_>>()).trim_end().to_string();
    // Typed once the shell shows its prompt: keys typed before it are echoed by the tty first, and the shell's prompt then
    // takes the row the first output line lands on ("$ find-alpha").
    t.until(&|t| matches!(t.views.get(&77), Some(Some(state)) if state.lines.iter().any(|l| !text(l).is_empty())));
    t.pty(6, commands::PtySend::ID, api::PtySendParams { object: 77, bytes: format!("printf 'find-%s\\n' alpha alpha; i=0; while [ $i -lt {rows} ]; do echo row-$i; i=$((i+1)); done\n").into_bytes() }.encoded());
    let last = format!("row-{}", rows - 1);
    let held = |t: &Tmux| {
        let Some(Some(state)) = t.views.get(&77) else { return None };
        let ranges: Vec<_> = t.histories.get(&77).map(|h| h.iter().map(|(_, h)| h.range.clone()).collect()).unwrap_or_default();
        let covered = ranges.iter().try_fold(state.history_start, |at, r| (r.start == at).then_some(r.end));
        (state.lines.iter().any(|l| text(l) == last) && !ranges.is_empty() && covered == Some(state.history_end)).then(|| state.clone())
    };
    t.until(&|t| held(t).is_some());
    let state = held(&t).expect("the pushed history matches the newest state's blocks");
    let history = &t.histories[&77];
    let written: Vec<String> = history.iter().flat_map(|(_, h)| h.lines.iter().map(text)).chain(state.lines.iter().map(text))
        .filter(|l| l.starts_with("find-") || l.starts_with("row-")).collect();
    let expected: Vec<String> = ["find-alpha".to_string(), "find-alpha".to_string()].into_iter().chain((0..rows).map(|n| format!("row-{n}"))).collect();
    let sound = history.iter().all(|(after, h)| *after && h.lines.len() as u64 == h.range.end - h.range.start);
    assert_eq!((written, sound, state.history_blocks.is_empty()), (expected, true, false));
}
