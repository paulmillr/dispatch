use super::*;

fn row(text: &str) -> api::PtyLine {
    api::PtyLine { cols: 40, text: text.as_bytes().to_vec(), attrs: vec![Default::default()], runs: vec![api::PtyRun { length: text.len() as u16, attr: 0 }], ..Default::default() }
}

fn shown(e: &Envelope, object: u32) -> Option<api::PtyState> {
    let Envelope::Notify(n) = e else { return None };
    match Notify::read(n.part, n.notify, &n.data) { Some(Notify::Pty(notify::Pty::State(s))) if s.object == object => s.state, _ => None }
}

fn text(line: &api::PtyLine) -> String { String::from_utf8_lossy(&line.text).trim_end_matches(['\0', ' ']).to_owned() }

/// A login terminal on a 40x6 grid whose program has drawn two rows (its cursor on the second), then opened by a view
/// that shows `above` over it: the view's first state and where the terminal's history ends.
fn opened(above: &[&str]) -> (Vec<String>, Option<(u16, u16)>, u64) {
    let mut app = App::peer(true);
    app.call(1, commands::MuxCreate::PART, commands::MuxCreate::ID, api::MuxCreateParams { parent: 0, login: Some(true),
        command: Some("printf 'REMOTE_%s\\nremote$ ' LOGIN; exec sleep 1000".into()), ..Default::default() }.encoded());
    let pane = commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2, commands::MuxResize::PART, commands::MuxResize::ID, api::MuxResizeParams { node: pane, cols: 40, rows: 6 }.encoded());
    app.result(2);
    // The login's own viewer: the program's rows are drawn before the app's view opens.
    app.call(3, commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 1, pane, grid: None, above: None }.encoded());
    app.result(3);
    app.take(|e| shown(e, 1).is_some_and(|s| (s.cols, s.rows) == (40, 6) && s.lines.iter().any(|l| text(l) == "remote$")));
    app.call(4, commands::PtyOpen::PART, commands::PtyOpen::ID, api::PtyOpenParams { object: 2, pane, grid: None, above: Some(above.iter().map(|t| row(t)).collect()) }.encoded());
    app.result(4);
    let state = shown(&app.take(|e| shown(e, 2).is_some()), 2).unwrap();
    app.end();
    (state.lines.iter().map(text).collect(), state.cursor.map(|c| (c.x, c.y)), state.history_end)
}

/// ssh typed in a local tab goes on below the tab's local lines, as in 0.1.9's one local terminal (audit D6): the app's
/// view gives the login's terminal the rows it shows when it opens it, and the terminal has them above what its program
/// drew, the cursor as far below.
#[test]
fn a_terminal_goes_on_below_the_rows_its_opening_view_shows() {
    let (lines, cursor, history) = opened(&["local$ printf LOCAL_ROW", "LOCAL_ROW", "local$ ssh host"]);
    assert_eq!(lines, ["local$ printf LOCAL_ROW", "LOCAL_ROW", "local$ ssh host", "REMOTE_LOGIN", "remote$", ""]);
    assert_eq!((cursor, history), (Some((8, 4)), 0));
}

/// A full local screen: the rows that no longer fit above the program's go into the terminal's history, oldest first,
/// as they scroll off one terminal.
#[test]
fn rows_above_that_do_not_fit_scroll_into_the_terminals_history() {
    let (lines, cursor, history) = opened(&["one", "two", "three", "four", "local$ ssh host"]);
    assert_eq!(lines, ["two", "three", "four", "local$ ssh host", "REMOTE_LOGIN", "remote$"]);
    assert_eq!((cursor, history), (Some((8, 5)), 1));
}
