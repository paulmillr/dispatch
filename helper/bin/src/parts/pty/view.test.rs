use super::*;

/// SurfaceSessionCoreTests' synchronous host callback assertion at the helper's PTY owner: the cursor reply
/// precedes the typed clipboard denial, and that denial needs no later feed/pump to leave for the program.
#[test]
fn a_host_clipboard_reply_leaves_in_the_same_turn_after_prior_terminal_replies() {
    use api::Call;
    let mut term = term::Term::new(term::Config { cols: 40, rows: 4, ..Default::default() });
    let mut keyboard = term::Keyboard::default();
    let mut top = None;
    // Both accepted OSC terminators retain their existing helper parity behavior.
    for end in [b"\x1b\\".as_slice(), b"\x07".as_slice()] {
        let mut output = term.feed(&[b"\x1b[6n\x1b]52;c;?".as_slice(), end].concat());
        assert_eq!(output, b"\x1b[1;1R");
        let event = term.events(0).filter_map(|unit| match unit {
            term::Unit::Event { position, event: term::Event::Paste(_), .. } => Some(position),
            _ => None,
        }).last().expect("the host received the clipboard request");
        let denied = api::PtyClipboardParams { object: 1, event, contents: None };
        let (_, reply) = apply(api::commands::PtyClipboard::ID, &denied.encoded(), |_| Ok((&mut term, &mut keyboard, &mut top, None)))
            .unwrap().unwrap();
        let Input::Bytes(reply) = reply else { panic!("a clipboard answer writes the program immediately") };
        output.extend(reply);
        assert_eq!(output, [b"\x1b[1;1R\x1b]52;c;".as_slice(), end].concat());
        assert!(term.feed(b"").is_empty(), "the host reply did not wait for another terminal pump");
    }
}

/// Policy changes must change the same state hash as drawing changes, even when there are no history rows. An old
/// policy's delta cannot apply to the new value; returning to the default returns to the original compatible value.
#[test]
fn scrollback_limits_are_part_of_the_hashed_state_even_when_empty() {
    use messages::api::Call;
    let mut term = term::Term::new(term::Config::default());
    let initial = state(&term, None, false);
    assert_eq!(initial.scrollback_limits, None);
    assert_eq!(initial.history_start, initial.history_end);
    let hash = |t: &term::Term| state::State::new(1, &state(t, None, false).encoded()).root();
    let original = hash(&term);
    term.set_scrollback_limits(50_000_000, Some(1000));
    let limited = state(&term, None, false);
    assert_eq!(limited.history_start, limited.history_end);
    assert_eq!(limited.scrollback_limits, Some(api::PtyScrollbackLimits { bytes: Some(50_000_000), lines: Some(1000) }));
    assert_ne!(hash(&term), original);
    let old = state::State::new(1, &initial.encoded());
    let new = state::State::new(2, &limited.encoded());
    let have = state::Command::Have(api::StateHaveParams { object: 1, root: old.root().to_vec(), count: old.len() as u64, held: vec![(0, old.len() as u64)] });
    assert_eq!(new.answer(&have), state::Answer::Reply(new.announce(1)), "the old policy's complete copy gets the new root, not an ack");
    let mut replica = state::Replica::from(old.clone());
    for piece in new.push(1, &vec![(0, new.len() as u64)]) { replica.apply(piece); }
    assert_eq!(replica.state().unwrap().bytes(), limited.encoded());
    for piece in old.push(1, &vec![(0, old.len() as u64)]) { replica.apply(piece); }
    assert_eq!(replica.state().unwrap().bytes(), limited.encoded(), "late old-policy state never replaces the fetched state");
    let lines = hash(&term);
    term.set_scrollback_limits(1_000_000, Some(1000));
    assert_ne!(hash(&term), lines);
    term.set_scrollback_limits(50_000_000, None);
    assert_eq!(state(&term, None, false), initial);
    assert_eq!(hash(&term), original);
}

#[test]
fn typed_settings_change_history_limits_but_absent_fields_keep_them() {
    use messages::api::Call;
    let mut term = term::Term::new(term::Config::default());
    let mut keyboard = term::Keyboard::default();
    let mut top = None;
    let settings = api::PtySettingsParams { object: 1, scrollback_limits: Some(api::PtyScrollbackLimits { bytes: Some(5000), lines: Some(7) }), ..Default::default() };
    apply(api::commands::PtySettings::ID, &settings.encoded(), |_| Ok((&mut term, &mut keyboard, &mut top, None))).unwrap().unwrap();
    assert_eq!(term.scrollback_limits(), (5000, Some(7)));
    let old_client = api::PtySettingsParams { scrollback_limits: None, ..settings };
    apply(api::commands::PtySettings::ID, &old_client.encoded(), |_| Ok((&mut term, &mut keyboard, &mut top, None))).unwrap().unwrap();
    assert_eq!(term.scrollback_limits(), (5000, Some(7)));
}

/// A pane whose backend keeps its history (herdr) shows that history in its state, not the helper's: its extent
/// [0, max) and its top `max - offset` rows down it, none at the bottom; the drawing stays what the backend drew.
#[test]
fn a_backend_s_history_is_the_state_s_history() {
    let mut term = term::Term::new(term::Config { cols: 8, rows: 2, ..Default::default() });
    term.feed(b"a\r\nb\r\nc\r\nd");
    let reflow = Reflow::default();
    let own = reflow.state(&term, None, false, None);
    let at = |offset, max| reflow.state(&term, Some(1), false, Some(mux::History { offset, max }));
    let expected = |top, end| api::PtyState { top, history_start: 0, history_end: end, history_blocks: Vec::new(), history_reflow: Vec::new(), ..own.clone() };
    assert_eq!([at(0, 0), at(0, 300), at(7, 300)], [expected(None, 0), expected(None, 300), expected(Some(293), 300)]);
}

/// One rule for every scroll of a pane whose backend keeps its history: the wheel, page keys and the scrollbar's place
/// (pty.scroll's top, in the history the state gave: [0, max)) all wait as that pane's steps; a place decides the
/// position, so the steps waiting before it go (last one wins); its rows back from the bottom are `max - top`, the
/// bottom 0. A pane that scrolls here keeps its top itself.
#[test]
fn every_scroll_of_a_backend_s_pane_is_its_step() {
    use crate::native::{Scrolls, Step};
    use api::Call;
    let mut term = term::Term::new(term::Config { cols: 8, rows: 2, ..Default::default() });
    let mut keyboard = term::Keyboard::default();
    let mut top = None;
    let mut scrolls = Scrolls { steps: Default::default(), at: mux::History { offset: 0, max: 300 } };
    let wheel = api::PtyWheelParams { object: 1, vertical: 3, column: 4, row: 1, ..Default::default() };
    let by = Step::By(mux::Scroll { lines: 3, page: false, column: 4, row: 1, modifiers: 0 });
    let commands = [
        (api::commands::PtyWheel::ID, wheel.encoded()),
        (api::commands::PtyScroll::ID, api::PtyScrollParams { object: 1, top: Some(100) }.encoded()),
        (api::commands::PtyWheel::ID, wheel.encoded()),
        (api::commands::PtyScroll::ID, api::PtyScrollParams { object: 1, top: None }.encoded()),
    ];
    let mut seen = Vec::new();
    for (command, params) in &commands {
        apply(*command, params, |_| Ok((&mut term, &mut keyboard, &mut top, Some(&mut scrolls)))).unwrap().unwrap();
        seen.push(scrolls.steps.iter().cloned().collect::<Vec<_>>());
    }
    apply(commands[1].0, &commands[1].1, |_| Ok((&mut term, &mut keyboard, &mut top, None))).unwrap().unwrap();
    assert_eq!((seen, top), (vec![vec![by.clone()], vec![Step::To(200)], vec![Step::To(200), by], vec![Step::To(0)]], Some(100)));
}

/// A view's history goes in batches the receiver can read: one batch is a pty.history notification, and a terminal that
/// took a flood (bin/tests/process/flood.rs prints 600,000 rows) has more rows than one message may hold (the wire's
/// value budget, messages wire.rs VALUES). Each batch reads back as sent, and the batches cover every row in order.
#[test]
fn a_large_history_goes_in_batches_each_one_readable() {
    use api::Call;
    let mut term = term::Term::new(term::Config { cols: 20, rows: 4, ..Default::default() });
    let text = (0..400_000).map(|n| format!("{n}\r\n")).collect::<String>();
    term.feed(text.as_bytes());
    let listed = term.frame().scrollback.1;
    let (mut pushed, mut batches) = (term.frame().scrollback.0, 0);
    while let Some(history) = unsent(&term, pushed, listed) {
        assert_eq!(history.range.start, pushed);
        let update = api::PtyHistoryUpdate { object: 1, version: 1, history };
        let notify = api::Notify::Pty(api::notify::Pty::History(update.clone()));
        let (part, id) = notify.id();
        assert_eq!(api::Notify::read(part, id, &notify.encoded()), Some(notify), "batch {batches} reads back");
        pushed = update.history.range.end;
        batches += 1;
    }
    assert_eq!((pushed, batches > 1), (listed, true));
}

/// Program titles travel with the same authoritative state as the screen, including title-only changes and clears.
#[test]
fn program_titles_change_the_synced_state_without_changing_cells() {
    use api::Call;
    let mut term = term::Term::new(term::Config::default());
    let initial = state(&term, None, false);
    let original = initial.encoded();
    assert!(initial.title.is_empty());
    term.feed(b"\x1b]2;vim notes\x07");
    let titled = state(&term, None, false);
    assert_eq!(titled.lines, initial.lines);
    assert_eq!(titled.title, "vim notes");
    let bytes = titled.encoded();
    assert_eq!(api::PtyState::decode(&bytes), Some(titled));
    assert_ne!(state::State::new(1, &bytes).root(), state::State::new(1, &original).root());
    term.feed(b"\x1b]2;\x1b\\");
    assert_eq!(state(&term, None, false), initial);
    assert_eq!(state(&term, None, false).encoded(), original);
}

/// OSC 7 is the program's report, not a stat of its process: preserve the URI for the app's existing decoder.
#[test]
fn program_directories_travel_as_reported_without_filesystem_lookup() {
    use api::Call;
    let mut term = term::Term::new(term::Config::default());
    let initial = state(&term, None, false);
    let original = initial.encoded();
    assert!(initial.cwd.is_empty());
    term.feed(b"\x1b]7;file://localhost/home/john/src/my%20app\x07");
    let reported = state(&term, None, false);
    assert_eq!(reported.lines, initial.lines);
    assert_eq!(reported.cwd, "file://localhost/home/john/src/my%20app");
    let bytes = reported.encoded();
    assert_eq!(api::PtyState::decode(&bytes), Some(reported));
    assert_ne!(state::State::new(1, &bytes).root(), state::State::new(1, &original).root());
    term.feed(b"\x1b]7;\x1b\\");
    assert_eq!(state(&term, None, false), initial);
    assert_eq!(state(&term, None, false).encoded(), original);
}

/// The app's live checksum preference reaches the terminal owner without resetting the program's extension flags.
#[test]
fn pty_settings_change_checksum_permission_without_resetting_the_program() {
    use api::Call;
    let mut term = term::Term::new(term::Config::default());
    let mut keyboard = term::Keyboard::default();
    let mut top = None;
    let query = b"\x1b[3;1;1;1;1;5*y";
    term.feed(b"hello");
    assert!(term.feed(query).is_empty());
    let set = |term: &mut term::Term, keyboard: &mut term::Keyboard, top: &mut Option<u64>, checksum_enabled| {
        let settings = api::PtySettingsParams { object: 1, checksum_enabled, ..Default::default() };
        apply(api::commands::PtySettings::ID, &settings.encoded(), |_| Ok((term, keyboard, top, None))).unwrap().unwrap();
    };
    set(&mut term, &mut keyboard, &mut top, Some(true));
    assert_eq!(term.feed(query), b"\x1bP3!~FDEC\x1b\\");
    term.feed(b"\x1b[1#y");
    set(&mut term, &mut keyboard, &mut top, Some(true));
    assert_eq!(term.feed(query), b"\x1bP3!~0214\x1b\\", "A repeated config does not reset the program's extension flags");
    set(&mut term, &mut keyboard, &mut top, Some(false));
    assert!(term.feed(query).is_empty());
    set(&mut term, &mut keyboard, &mut top, None);
    assert!(term.feed(query).is_empty(), "Older settings preserve the disabled policy");
    set(&mut term, &mut keyboard, &mut top, Some(true));
    assert_eq!(term.feed(query), b"\x1bP3!~0214\x1b\\");
    set(&mut term, &mut keyboard, &mut top, None);
    assert!(term.feed(query).is_empty(), "An older client retains the disabled default");
}

/// The configured image budget and opt-out take effect immediately on an already-attached pane.
#[test]
fn pty_settings_apply_image_budget_and_opt_out_without_restarting() {
    use api::Call;
    let mut term = term::Term::new(term::Config::default());
    let mut keyboard = term::Keyboard::default();
    let mut top = None;
    let image = b"\x1b_Ga=T,f=24,s=1,v=1,i=1;AAAA\x1b\\";
    let set = |term: &mut term::Term, keyboard: &mut term::Keyboard, top: &mut Option<u64>, images, image_storage_limit| {
        let settings = api::PtySettingsParams { object: 1, images, image_storage_limit, ..Default::default() };
        apply(api::commands::PtySettings::ID, &settings.encoded(), |_| Ok((term, keyboard, top, None))).unwrap().unwrap();
    };
    set(&mut term, &mut keyboard, &mut top, true, Some(0));
    assert!(term.feed(image).is_empty(), "A zero budget disables graphics");
    assert!(term.snapshot().placements.iter().all(Vec::is_empty));
    set(&mut term, &mut keyboard, &mut top, true, Some(3));
    assert_eq!(term.feed(image), b"\x1b_Gi=1;OK\x1b\\");
    assert!(!term.snapshot().placements.iter().all(Vec::is_empty));
    assert_eq!(term.feed(b"\x1b_Ga=T,f=24,s=1,v=1,i=2;AAAA\x1b\\"), b"\x1b_Gi=2;OK\x1b\\");
    let held: Vec<_> = term.snapshot().placements.iter().flatten().map(|placement| placement.image.id).collect();
    assert!(!held.contains(&1) && held.contains(&2), "The three-byte budget evicts the first three-byte image");
    set(&mut term, &mut keyboard, &mut top, false, Some(1024));
    assert!(term.feed(image).is_empty(), "images=false wins over the byte budget");
    assert!(term.snapshot().placements.iter().all(Vec::is_empty));
    set(&mut term, &mut keyboard, &mut top, true, None);
    assert_eq!(term.feed(image), b"\x1b_Gi=1;OK\x1b\\", "An older enabled client keeps the original default budget");
}

/// No terminal of this helper's is larger than `GRID` a side, whatever size is asked (a client's mux.resize, a tmux
/// window of 10000): its states are ones a receiving helper takes (pty.rs `hosted_update`, which ends the host's route
/// on a larger one). A terminal resized all day keeps at most `REFLOWS` rewrapped ranges apart.
#[test]
fn resizes_stay_within_the_grid_and_keep_few_rewrapped_ranges() {
    let mut term = term::Term::new(term::Config { cols: 80, rows: 24, ..Default::default() });
    let mut reflow = Reflow::default();
    reflow.resize(&mut term, 10_000, 65_535);
    assert_eq!((term.frame().display.cols, term.frame().display.rows), (super::super::GRID, 64));
    reflow.resize(&mut term, 80, 24);
    for n in 0..3 * REFLOWS {
        term.feed(format!("row {n}\r\n").as_bytes());
        reflow.resize(&mut term, 80 + (n % 2) as u16, 24);
    }
    let state = reflow.state(&term, None, false, None);
    assert!(state.history_reflow.len() <= REFLOWS, "{} rewrapped ranges", state.history_reflow.len());
    let update = api::PtyUpdate { object: 1, version: 1, state: Some(state), ..Default::default() };
    assert_eq!(super::super::hosted_update(&update), Ok(()));
}

#[test]
fn history_visible_after_deccolm_fits_the_new_grid() {
    let mut term = term::Term::new(term::Config { cols: 40, rows: 2, ..Default::default() });
    term.feed(b"history\r\nrow\r\nrow\x1b[?40h\x1b[?3h");
    let view = state(&term, Some(0), false);
    assert_eq!(view.cols, 132);
    assert!(view.lines.iter().all(|line| line.cols == view.cols));
    #[cfg(feature = "local")]
    assert!(crate::view::snapshot(&view).is_ok());
}
