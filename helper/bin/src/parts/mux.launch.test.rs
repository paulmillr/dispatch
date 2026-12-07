//! A typed herdr follows the helper's claims, as upstream 2dc162c9 (sender.rs `launch` asks the pane's helper, helper.rs
//! `launch` answers enabled:false for an unclaimed mux): claims that turned herdr off leave the program to run itself
//! (its own output and status); claims on, the helper prepares its server first. mux.local.test.rs's harness; a stub
//! herdr that only prints and exits, so no real herdr is needed.
use super::*;

/// The lines `herdr; printf STATUS` left in the shell pane (object 4), its typed command line left out.
fn typed(tmux: &mut Tmux, call: u64, bin: &std::path::Path) -> Vec<String> {
    let line = format!("PATH='{}':\"$PATH\" \"$DISPATCH_SSH_HELPER\" launch herdr; printf 'STATUS_%s\\n' \"$?\"\n", bin.display());
    tmux.pty(call, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: line.into_bytes() }.encoded());
    let lines = |t: &Tmux| -> Vec<String> {
        let state = t.views.get(&4).cloned().flatten().unwrap_or_default();
        // Rows the pane wrapped are one line again.
        let mut text: Vec<String> = Vec::new();
        let mut wrapped = false;
        for l in &state.lines {
            let row = String::from_utf8_lossy(&l.text);
            let row = if l.wrapped { row.into_owned() } else { row.trim_end().to_owned() };
            if wrapped { text.last_mut().expect("a wrapped row's line").push_str(&row); } else { text.push(row); }
            wrapped = l.wrapped;
        }
        text.into_iter().skip_while(|l| !l.contains("launch herdr")).skip(1).filter(|l| !l.is_empty() && !l.starts_with('$')).collect()
    };
    tmux.until(&|t| lines(t).last().is_some_and(|l| l.starts_with("STATUS_")));
    let out = lines(tmux);
    tmux.pty(call + 1, commands::PtySend::ID, api::PtySendParams { object: 4, bytes: b"clear\n".to_vec() }.encoded());
    // Clear can draw before the shell prints its prompt. Typing in between echoes the command before the prompt,
    // putting the first output on the prompt's row, which `lines` excludes.
    tmux.until(&|t| t.views.get(&4).and_then(Option::as_ref).is_some_and(|s|
        s.cursor.as_ref().is_some_and(|cursor| cursor.y == 0)
        && s.lines.first().is_some_and(|line| line.text.trim_ascii_end() == b"$")
        && !s.lines.iter().any(|l| l.text.windows(7).any(|w| w == b"STATUS_"))));
    out
}

#[test]
fn a_typed_herdr_runs_itself_while_claims_turn_herdr_off_and_is_prepared_while_they_are_on() {
    if isolation::isolated() { return; }
    let (mut tmux, _) = Tmux::shell(1, None);
    let bin = tmux.child.root.join("b");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("herdr"), "#!/bin/sh\nprintf 'HERDR_%s\\n' STUB\nexit 17\n").unwrap();
    std::fs::set_permissions(bin.join("herdr"), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let claim = |enabled| api::MuxClaimParams { kind: api::MuxKind::HERDR, enabled, close_launching: false }.encoded();
    tmux.send(8, commands::MuxClaim::ID, claim(false));
    tmux.until(&|t| t.results.contains_key(&8));
    let off = typed(&mut tmux, 9, &bin);
    tmux.send(11, commands::MuxClaim::ID, claim(true));
    tmux.until(&|t| t.results.contains_key(&11));
    let on = typed(&mut tmux, 12, &bin);
    assert_eq!((off, on), (
        vec!["HERDR_STUB".to_owned(), "STATUS_17".to_owned()],
        vec!["dispatch: Could not start the remote herdr server: Herdr server exited (Some(17), None).".to_owned(), "dispatch-helper: Herdr server exited (Some(17), None).".to_owned(), "STATUS_1".to_owned()],
    ));
}
