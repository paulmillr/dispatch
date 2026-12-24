//! What a terminal shows and takes, without a terminal of this side's: its state as the app draws it, events, and
//! what the app's pty commands make of its modes (keys, the mouse, the wheel, pastes, settings). The pty part's
//! terminals and an ordinary SSH host's (parts/ssh/plain.rs) share it.
use messages::api;
use std::collections::{BTreeMap, VecDeque};

/// A backend's history: the scroll steps waiting for it, and where it is as the backend last said.
#[derive(Default)]
pub(crate) struct Scrolls { pub steps: VecDeque<Step>, pub at: mux::History }

/// A scroll waiting for a backend: by a wheel or page step, or to a place (rows back from the bottom).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step { By(mux::Scroll), To(u64) }

/// What the app said of each pane's view, whether it shows it and since when (mux.show), and when each pane last
/// raised its priority: the app read its screen while hidden (mux.read), someone typed into it, its program rang or
/// notified, its chat came to need the user (spec: "bell/OSC notification ... should immediately raise priority"; one
/// who interacted lately likely does again).
#[derive(Default)]
pub(crate) struct Shown { shown: BTreeMap<u16, (bool, u64)>, followed: BTreeMap<u16, u64> }

/// How long (ms) after a raise a hidden pane's states come as a shown one's: the app's next read (Chat adopting what was
/// typed in a hidden prompt, a dialog its program opened) sees what the program drew meanwhile (spec: the stats tab's
/// get and focus "bump state update rate for some time"; 2 s as upstream's app followed a hidden tab after it read it).
const FOLLOW: u64 = 2_000;

impl Shown {
    pub(crate) fn show(&mut self, pane: u16, shown: bool, at: u64) { self.shown.insert(pane, (shown, at)); }

    /// `pane` raised its priority at `at`: its next state goes at once, the ones after as a shown pane's for a while.
    pub(crate) fn follow(&mut self, pane: u16, at: u64) { self.followed.insert(pane, at); }

    /// How long (ms) after the last state sent for `pane`'s object a newer one may go: at once while the app shows the
    /// pane (or never said) or the pane raised its priority lately, else the longer the longer ago it last showed it (spec: hidden tabs
    /// "still send updates when something changed, but with reduced rate", as stats: 1 s within 5 min, 10 s within
    /// 15, 1 min within the hour, then 5).
    pub(crate) fn wait(&self, pane: u16, now: u64) -> u64 {
        if self.followed.get(&pane).is_some_and(|at| now < at.saturating_add(FOLLOW)) { return 0 }
        match self.shown.get(&pane) {
            Some(&(false, at)) => match now.saturating_sub(at) / 60_000 {
                0..5 => 1_000,
                5..15 => 10_000,
                15..60 => 60_000,
                _ => 300_000,
            },
            _ => 0,
        }
    }
}


/// How long (ms) after it was read an event still matters: its kind's lifetime as the protocol declares it (version 17
/// `limit`, spec: once-only events have a time limit, "better skip clipboard copy at all, than ... write user clipboard
/// hours from actual event"); past it, it is not made. Its link drops it past the same lifetime.
pub(crate) fn limit(what: &api::PtyHappened) -> u64 {
    let event = api::Notify::Pty(api::notify::Pty::Event(api::PtyEvent { object: None, position: 0, what: what.clone() }));
    let (part, notify) = event.id();
    crate::surface::once(&messages::api::Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify, data: event.encoded() })).and_then(|(_, life)| life).unwrap_or(u64::MAX)
}


/// A variant of `values` by its number.
pub(crate) fn nth<T: Copy>(values: &[T], n: u16) -> Option<T> {
    values.get(usize::from(n)).copied()
}

pub(crate) const ACTIONS: [term::Action; 3] = [term::Action::Press, term::Action::Repeat, term::Action::Release];
pub(crate) const BUTTONS: [term::Button; 9] = {
    use term::Button::*;
    [Left, Middle, Right, Four, Five, Six, Seven, Eight, Nine]
};

pub(crate) fn rgb(c: &api::PtyRgb) -> (u8, u8, u8) {
    (c.red, c.green, c.blue)
}

pub(crate) fn mods(m: &api::PtyMods) -> term::Mods {
    let bits = [m.shift, m.ctrl, m.alt, m.command, m.caps_lock, m.num_lock, m.shift_right, m.ctrl_right, m.alt_right, m.command_right];
    let all = [term::Mods::SHIFT, term::Mods::CTRL, term::Mods::ALT, term::Mods::SUPER, term::Mods::CAPS_LOCK, term::Mods::NUM_LOCK, term::Mods::SHIFT_SIDE, term::Mods::CTRL_SIDE, term::Mods::ALT_SIDE, term::Mods::SUPER_SIDE];
    term::Mods(bits.iter().zip(all).filter(|(on, _)| **on).fold(0, |n, (_, m)| n | m.0))
}

/// A key event as term encodes it; None for a key this version does not know.
pub(crate) fn key(p: &api::PtyKeyParams) -> Option<term::KeyEvent> {
    use term::{Key, Pad};
    const NAMED: [Key; 29] = [
        Key::Enter, Key::Tab, Key::Backspace, Key::Escape, Key::Insert, Key::Delete, Key::Home, Key::End, Key::PageUp, Key::PageDown,
        Key::Up, Key::Down, Key::Left, Key::Right, Key::Help, Key::Menu, Key::CapsLock, Key::NumLock, Key::ScrollLock, Key::PrintScreen,
        Key::Pause, Key::ShiftLeft, Key::ShiftRight, Key::ControlLeft, Key::ControlRight, Key::AltLeft, Key::AltRight, Key::SuperLeft, Key::SuperRight,
    ];
    const PADS: [Pad; 19] = [
        Pad::Decimal, Pad::Divide, Pad::Multiply, Pad::Subtract, Pad::Add, Pad::Enter, Pad::Equal, Pad::Separator, Pad::Up, Pad::Down,
        Pad::Left, Pad::Right, Pad::Begin, Pad::Home, Pad::End, Pad::Insert, Pad::Delete, Pad::PageUp, Pad::PageDown,
    ];
    let key = match &p.key {
        api::PtyKey::Char(c) => Key::Char(char::from_u32(*c)?),
        api::PtyKey::Named(n) => nth(&NAMED, n.0)?,
        api::PtyKey::F(n) => Key::F(*n),
        api::PtyKey::Digit(n) => Key::Pad(Pad::Digit(*n)),
        api::PtyKey::Pad(pad) => Key::Pad(nth(&PADS, pad.0)?),
        api::PtyKey::Unknown(..) => return None,
    };
    let base = match p.base { Some(c) => Some(char::from_u32(c)?), None => None };
    Some(term::KeyEvent { key, action: nth(&ACTIONS, p.action.0)?, mods: mods(&p.mods), consumed: mods(&p.consumed), text: p.text.clone(), composing: p.composing, base })
}


/// DEC 2026 holds the live view at its last published drawing. No layout or row copy is needed to read the flag.
pub(crate) fn synchronized_output(term: &term::Term) -> bool { term.synchronized_output_id().is_some() }

/// What `term` shows at `top` (none, or on alternate: the screen). At end, restore the retained primary screen;
/// its cursor is hidden when the last active cursor belonged to alternate.
pub(crate) fn state(term: &term::Term, top: Option<u64>, ended: bool) -> api::PtyState {
    let mut snapshot = term.snapshot();
    if ended && snapshot.frame.display.alt {
        snapshot.frame.display.alt = false;
        snapshot.frame.display.visible = false;
    }
    let (frame, d) = (&snapshot.frame, &snapshot.frame.display);
    let top = top.filter(|_| !d.alt).map(|top| top.clamp(frame.scrollback.0, frame.scrollback.1));
    let history: Vec<term::Line> = top.into_iter().flat_map(|top| term.scrollback(top)).take(usize::from(d.rows)).filter_map(|unit| match unit {
        term::Unit::Scrollback { mut line, .. } => {
            // DECCOLM leaves history at its original width. Fit only the visible page.
            let cols = usize::from(d.cols);
            if line.cells.get(cols).is_some_and(|cell| cell.wide == term::Wide::Tail) {
                line.cells[cols - 1] = term::Cell::default();
            }
            line.cells.resize(cols, term::Cell::default());
            Some(line)
        }
        _ => None,
    }).collect();
    let above = history.len() as u16;
    let buffer = usize::from(d.alt);
    let lines = history.iter().chain(snapshot.buffers[buffer].iter().map(|row| &row.line)).take(usize::from(d.rows)).map(line).collect();
    let cursor = (d.visible && d.y + above < d.rows).then(|| api::PtyCursor { x: d.x, y: d.y + above, shape: api::PtyShape(d.shape as u16), blink: d.blink });
    let modes = &d.modes;
    let flags = api::PtyFlags { alt: d.alt, reverse: modes.reverse, alternate_scroll: modes.alternate_scroll, shift: modes.shift, unknown: 0 };
    let color = |c: (u8, u8, u8)| api::PtyRgb { red: c.0, green: c.1, blue: c.2 };
    let meta = &snapshot.meta;
    let shown = snapshot.shown(buffer);
    let images = shown.iter().map(|p| {
        // shown() has already resolved/clipped anchors to viewport cells; virtuals are the placeholder dictionary.
        let (column, row, r#virtual) = match p.at {
            term::At::Cell { row, x } => (i32::from(x), i32::try_from(row).expect("a shown row fits the viewport"), false),
            term::At::Virtual => (0, 0, true),
            _ => unreachable!("shown placements have viewport cells or are virtual"),
        };
        let i = &p.image;
        let [x, y, width, height] = p.crop;
        api::PtyImage {
            hash: i.hash.to_vec(), format: api::PtyImageFormat(i.format as u16), zlib: i.zlib, width: i.width, height: i.height, size: i.size,
            column, row: row + i32::from(above), offset_x: p.offset.0, offset_y: p.offset.1, crop: api::PtyCrop { x, y, width, height },
            cols: p.size.0, rows: p.size.1, z: p.z,
            image_id: i.id, placement_id: p.placement, r#virtual,
        }
    });
    api::PtyState {
        cols: d.cols, rows: d.rows, cursor, flags, mouse: api::PtyMouseMode(modes.mouse as u16), pointer: api::PtyPointer(d.pointer as u16), lines, top,
        history_start: frame.scrollback.0, history_end: frame.scrollback.1, foreground: meta.foreground.map(color), background: meta.background.map(color),
        cursor_color: meta.cursor.map(color), palette: meta.palette.iter().map(|(index, (red, green, blue))| api::PtyPalette { index: *index, red: *red, green: *green, blue: *blue }).collect(),
        status: status(term.status()), images: images.collect(),
        cursor_keys: modes.cursor_keys, keypad: modes.keypad, backarrow: modes.backarrow,
        bracketed_paste: modes.bracketed_paste, focus: modes.focus, kitty: modes.kitty, modify_other_keys: modes.modify_other_keys,
        mouse_format: api::PtyMouseFormat(modes.mouse_format as u16), alt_esc: modes.alt_esc, paste_events: modes.paste_events, numlock: modes.numlock,
        history_blocks: term.history().map(|(start, end)| api::PtyHistoryRange { start, end }).collect(),
        history_reflow: Vec::new(),
        prediction: None,
        scrollback_limits: scrollback_limits(term),
        title: meta.title.clone(),
        cwd: meta.cwd.clone(),
    }
}

/// The original policy keeps its original encoding; an explicit different policy is part of the hashed value,
/// including when the history has no rows. Going back to the default changes the hash again.
pub(crate) fn scrollback_limits(term: &term::Term) -> Option<api::PtyScrollbackLimits> {
    let (bytes, lines) = term.scrollback_limits();
    (bytes != term::Config::default().scrollback || lines.is_some()).then(|| api::PtyScrollbackLimits {
        bytes: (bytes != usize::MAX).then_some(bytes as u64), lines: lines.map(|n| n as u64),
    })
}

/// The normalized drawing line shared with the receiving helper's local echo.
pub(crate) fn line(line: &term::Line) -> api::PtyLine {
    term::frames::drawing(line)
}

pub(crate) fn status(s: &term::Status) -> api::PtyStatus {
    let progress = s.progress.map(|p| match p {
        term::Progress::Set(percent) => api::PtyProgress::Set(api::PtyProgressSet { percent }),
        term::Progress::Error(percent) => api::PtyProgress::Error(api::PtyProgressError { percent }),
        term::Progress::Indeterminate => api::PtyProgress::Indeterminate,
        term::Progress::Pause(percent) => api::PtyProgress::Pause(api::PtyProgressPause { percent }),
    });
    let records = s.records.iter().map(|r| api::PtyRecord {
        id: r.id.clone(), activity: api::PtyActivity(r.activity as u16), need: r.need.map(|n| api::PtyNeed(n as u16)), progress: r.progress,
        app: r.app.clone(), title: r.title.clone(), message: r.message.clone(), serial: r.serial,
    });
    api::PtyStatus { progress, records: records.collect(), password_input: s.password_input }
}

/// An event as the app takes it; none for a bell (mux's alerts count them).
pub(crate) fn happened(e: term::Event, term: &term::Term) -> Option<api::PtyHappened> {
    Some(match e {
        term::Event::Bell => return None,
        term::Event::Notify { title, body } => api::PtyHappened::Notify(api::PtyHappenedNotify { title, body }),
        // Its bytes, which term keeps while its log names them.
        term::Event::Copy { location, contents } => {
            let contents = contents.into_iter().filter_map(|c| Some(api::PtyData { data: term.blob(&c.hash)?.to_vec(), mime: c.mime }));
            api::PtyHappened::Copy(api::PtyHappenedCopy { location, contents: contents.collect() })
        }
        term::Event::Paste(p) => api::PtyHappened::Paste(api::PtyHappenedPaste { location: p.location, mimes: p.mimes, list: p.list }),
        term::Event::Step(s) => api::PtyHappened::Step(match s {
            term::Step::Prompt(kind) => api::PtyStep::Prompt(api::PtyStepPrompt { kind }),
            term::Step::Input => api::PtyStep::Input,
            term::Step::Output(line) => api::PtyStep::Output(api::PtyStepOutput { line }),
            term::Step::End(code, error) => api::PtyStep::End(api::PtyStepEnd { code, error }),
        }),
        term::Event::Resize { rows, cols } => api::PtyHappened::Resize(api::PtyHappenedResize { rows, cols }),
    })
}

/// The most rewrapped ranges a terminal keeps apart (`Reflow::resize`).
const REFLOWS: usize = 1024;

/// A terminal's view state beside its `term`: the history ranges a resize rewrapped (the app drops what it kept of them).
#[derive(Default)]
pub(crate) struct Reflow(Vec<api::PtyHistoryRange>);

impl Reflow {
    /// `term` at `cols` x `rows`; what the program is answered.
    /// At most `GRID` a side (parts/pty.rs `grid`). Its ranges are kept as they come up to `REFLOWS` (a resize each),
    /// then joined where they overlap (the same rows; a state lists at most what a host's may: pty.rs `hosted_update`).
    pub(crate) fn resize(&mut self, term: &mut term::Term, cols: u16, rows: u16) -> Vec<u8> {
        let (cols, rows) = super::grid(cols, rows);
        let reply = term.resize(cols, rows);
        let (start, end) = term.frame().scrollback;
        self.0.push(api::PtyHistoryRange { start, end });
        self.0.retain(|range| range.end > start);
        if self.0.len() > REFLOWS {
            self.0.sort_by_key(|range| range.start);
            let mut joined: Vec<api::PtyHistoryRange> = Vec::new();
            for range in self.0.drain(..) {
                match joined.last_mut() {
                    Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                    _ => joined.push(range),
                }
            }
            // Ranges that do not overlap are rows a resize rewrapped apart from each other: one range over them all.
            if joined.len() > REFLOWS { joined = vec![api::PtyHistoryRange { start: joined[0].start, end: joined.iter().map(|r| r.end).max().unwrap_or(0) }]; }
            self.0 = joined;
        }
        reply
    }

    /// `state`, with the rewrapped ranges still in its history; or, for a backend that keeps the history (`at`), the
    /// backend's drawing and its history: [0, max), the top `offset` rows above the bottom (none: at the bottom).
    pub(crate) fn state(&self, term: &term::Term, top: Option<u64>, ended: bool, at: Option<mux::History>) -> api::PtyState {
        let Some(at) = at else {
            let mut value = state(term, top, ended);
            value.history_reflow = self.0.iter().filter(|range| range.end > value.history_start).cloned().collect();
            return value;
        };
        let value = state(term, None, ended);
        let top = (at.offset != 0).then(|| at.max - at.offset.min(at.max));
        api::PtyState { top, history_start: 0, history_end: at.max, history_blocks: Vec::new(), history_reflow: Vec::new(), ..value }
    }
}

/// The history rows a view's receiver lacks, pushed after its states (spec "Mosh": the main view, then
/// everything else; "State machines": "push only what the receiver doesn't already have"): from `pushed` (the end of the rows
/// it was sent; it takes history in order above its screen, the app's terminal: Pane.swift `filled`) or the oldest row
/// `term` still has, to `listed` (its newest state's history end: no row its screen may still show); none if it has them.
/// A batch holds as many rows as one message reads back (messages wire.rs VALUES: each row, its attributes and its runs
/// count; half of it, the rest the message's own) within `BATCH` bytes of row content: a flood's history goes as several
/// in order, each taken as the link takes the one before (pty.rs: one batch per view on its link at a time).
pub(crate) fn unsent(term: &term::Term, pushed: u64, listed: u64) -> Option<api::PtyHistory> {
    let start = pushed.max(term.frame().scrollback.0);
    if start >= listed { return None }
    let (mut lines, mut values, mut bytes) = (Vec::new(), 0usize, 0usize);
    for unit in term.scrollback(start).take((listed - start) as usize) {
        let term::Unit::Scrollback { line: row, .. } = unit else { unreachable!("scrollback returns normalized rows") };
        let row = line(&row);
        let (cost, size) = (1 + row.attrs.len() + row.runs.len(), 8 + row.text.len() + 24 * row.attrs.len() + 8 * row.runs.len());
        if !lines.is_empty() && (values + cost > messages::wire::VALUES as usize / 2 || bytes + size > BATCH) { break }
        (values, bytes) = (values + cost, bytes + size);
        lines.push(row);
    }
    assert!(!lines.is_empty(), "rows a state listed are retained");
    Some(api::PtyHistory { range: api::PtyHistoryRange { start, end: start + lines.len() as u64 }, lines })
}
/// The row content one history batch carries at most.
const BATCH: usize = 1 << 20;

/// A sealed history block of `term` (pty.history): its rows; an error once the range is not retained.
pub(crate) fn history(term: &term::Term, range: &api::PtyHistoryRange) -> Result<api::PtyHistory, String> {
    let (floor, end) = term.frame().scrollback;
    if range.start < floor || range.start >= range.end || range.end > end { return Err("history range is not retained".into()); }
    let lines = term.scrollback(range.start).take((range.end - range.start) as usize).map(|unit| match unit {
        term::Unit::Scrollback { line: row, .. } => line(&row), _ => unreachable!("scrollback returns normalized rows"),
    }).collect();
    Ok(api::PtyHistory { range: range.clone(), lines })
}

/// What a pty command on a view gives its terminal's program: what the person typed (send, key, paste; the input
/// predictions follow) or other bytes (mouse reports, wheel steps, answers to its requests; possibly none).
pub(crate) enum Input { Typed(Vec<u8>), Bytes(Vec<u8>) }

/// What a view's command works on: its terminal, keyboard and history position, and the scroll steps its backend
/// takes when that backend keeps the history (a multiplexer that renders the pane: the wheel and page keys go there,
/// it decides between its history, a mouse report and cursor keys; spec "Small things": with mouse reporting the wheel is a key).
pub(crate) type Opened<'a> = (&'a mut term::Term, &'a mut term::Keyboard, &'a mut Option<u64>, Option<&'a mut Scrolls>);

/// Queue a scroll step: one of the same kind (page, cell, modifiers) still waiting takes its lines instead (as
/// upstream's app joined wheel steps while one was in flight); a place decides the position, so the steps waiting
/// before it go (last one wins).
fn step(steps: &mut VecDeque<Step>, step: Step) {
    match (steps.back_mut(), &step) {
        (_, Step::To(_)) => steps.clear(),
        (Some(Step::By(last)), Step::By(next)) if mux::Scroll { lines: next.lines, ..*last } == *next => return last.lines = last.lines.saturating_add(next.lines),
        _ => {}
    }
    steps.push_back(step);
}

/// A view's command (`command`, its `params`) on the terminal, keyboard and history position `open` gives for its
/// object (its error: the object is not there to take it), with that object; none for a command that is not a view's. Its params are
/// checked in the pty part's order.
pub(crate) fn apply<'a>(command: u16, params: &[u8], open: impl FnOnce(u32) -> Result<Opened<'a>, String>) -> Option<Result<(u32, Input), String>> {
    use api::{Call, commands as c};
    let views = [c::PtySend::ID, c::PtyKey::ID, c::PtyPaste::ID, c::PtyMouse::ID, c::PtyScroll::ID, c::PtyWheel::ID, c::PtyClipboard::ID, c::PtySettings::ID];
    if !views.contains(&command) { return None }
    let unread = || format!("pty command {command}: its params do not read");
    Some(match api::Command::read(c::PtyOpen::PART, command, params) {
        Some(api::Command::Pty(value)) => input(value, unread, open),
        _ => Err(unread()),
    })
}

fn input<'a>(value: api::command::Pty, unread: impl Fn() -> String, open: impl FnOnce(u32) -> Result<Opened<'a>, String>) -> Result<(u32, Input), String> {
    use api::command::Pty;
    let object = super::prediction::object(&value).expect("a view's command names its object");
    Ok((object, match value {
        Pty::Send(p) => { open(p.object)?; Input::Typed(p.bytes) }
        Pty::Key(p) => {
            let event = key(&p).ok_or_else(&unread)?;
            let (t, keyboard, _, steps) = open(p.object)?;
            let pages = match event.key {
                term::Key::PageUp | term::Key::Pad(term::Pad::PageUp) => 1,
                term::Key::PageDown | term::Key::Pad(term::Pad::PageDown) => -1,
                _ => 0,
            };
            let held = event.mods.0 & (term::Mods::SHIFT.0 | term::Mods::CTRL.0 | term::Mods::ALT.0 | term::Mods::SUPER.0);
            match steps {
                Some(steps) if pages != 0 && event.action != term::Action::Release && (held == 0 || held == term::Mods::SHIFT.0) => {
                    step(&mut steps.steps, Step::By(mux::Scroll { lines: pages * i32::from(t.frame().display.rows.max(1)), page: true, column: 0, row: 0, modifiers: held as u8 }));
                    Input::Bytes(Vec::new())
                }
                _ => Input::Typed(term::key(&event, &t.frame().display.modes, &*keyboard)),
            }
        }
        Pty::Paste(p) => {
            let (t, ..) = open(p.object)?;
            Input::Typed(term::paste(p.text.as_bytes(), &t.frame().display.modes))
        }
        Pty::Mouse(p) => {
            let (t, ..) = open(p.object)?;
            let button = match p.button { Some(b) => Some(nth(&BUTTONS, b.0).ok_or_else(&unread)?), None => None };
            let event = term::Mouse { action: nth(&ACTIONS, p.action.0).ok_or_else(&unread)?, button, mods: mods(&p.mods), cell: (p.column, p.row), pixel: (p.x, p.y) };
            Input::Bytes(term::mouse(&event, &t.frame().display.modes))
        }
        Pty::Scroll(p) => {
            // The state gave a backend's history as [0, max) with its top `max - offset` rows down it.
            match open(p.object)? {
                (.., Some(scrolls)) => step(&mut scrolls.steps, Step::To(p.top.map_or(0, |top| scrolls.at.max.saturating_sub(top)))),
                (_, _, top, None) => *top = p.top,
            }
            Input::Bytes(Vec::new())
        }
        Pty::Wheel(p) => {
            let count = |n: i32| u16::try_from(n.unsigned_abs()).map_err(|_| "wheel step count does not fit u16".to_string());
            let (horizontal, vertical) = (count(p.horizontal)?, count(p.vertical)?);
            let (t, keyboard, top, steps) = open(p.object)?;
            if let Some(steps) = steps {
                if vertical != 0 {
                    step(&mut steps.steps, Step::By(mux::Scroll { lines: p.vertical, page: false, column: p.column, row: p.row, modifiers: (mods(&p.mods).0 & 7) as u8 }));
                }
                return Ok((object, Input::Bytes(Vec::new())));
            }
            let d = t.frame().display;
            let modes = d.modes;
            let mut bytes = Vec::new();
            if modes.mouse != term::MouseEvents::None && !p.mods.shift {
                for (count, button) in [(vertical, if p.vertical > 0 { term::Button::Four } else { term::Button::Five }),
                    (horizontal, if p.horizontal > 0 { term::Button::Six } else { term::Button::Seven })] {
                    let event = term::Mouse { action: term::Action::Press, button: Some(button), mods: mods(&p.mods), cell: (p.column, p.row), pixel: (p.x, p.y) };
                    bytes.extend(term::mouse(&event, &modes).repeat(usize::from(count)));
                }
            } else if modes.mouse == term::MouseEvents::None && d.alt && modes.alternate_scroll {
                let event = term::KeyEvent { key: if p.vertical > 0 { term::Key::Up } else { term::Key::Down }, action: term::Action::Press, mods: term::Mods::default(), consumed: term::Mods::default(), text: String::new(), composing: false, base: None };
                bytes.extend(term::key(&event, &modes, &*keyboard).repeat(usize::from(vertical)));
            } else if !d.alt && vertical != 0 {
                let (floor, end) = t.frame().scrollback;
                let at = top.unwrap_or(end).clamp(floor, end).saturating_add_signed(-i64::from(p.vertical)).clamp(floor, end);
                *top = (at < end).then_some(at);
            }
            Input::Bytes(bytes)
        }
        Pty::Clipboard(p) => {
            let (t, ..) = open(p.object)?;
            let paste = t.events(p.event).find_map(|unit| match unit {
                term::Unit::Event { position, event: term::Event::Paste(paste), .. } if position == p.event => Some(paste),
                _ => None,
            });
            let paste = paste.ok_or_else(|| format!("no clipboard request at event {}", p.event))?;
            let contents: Vec<(&str, &[u8])> = p.contents.iter().flatten().map(|c| (c.mime.as_str(), c.data.as_slice())).collect();
            let reply = if p.contents.is_some() { Ok((contents.as_slice(), &[][..])) } else { Err("refused") };
            Input::Bytes(term::answer(&paste, reply))
        }
        Pty::Settings(p) => {
            let alt = nth(&[term::Alt::None, term::Alt::Both, term::Alt::Left, term::Alt::Right], p.alt.0).ok_or_else(&unread)?;
            let (t, keyboard, ..) = open(p.object)?;
            *keyboard = term::Keyboard { macos: p.macos, alt };
            let mut colors = term::Colors { foreground: rgb(&p.foreground), background: rgb(&p.background), cursor: p.cursor.as_ref().map(rgb), ..term::Colors::default() };
            colors.palette.iter_mut().zip(&p.palette).for_each(|(at, c)| *at = rgb(c));
            t.set_colors(colors);
            t.set_checksum_reports(p.checksum_enabled.unwrap_or(false));
            let image_limit = p.image_storage_limit.map_or(term::Config::IMAGES, |n| usize::try_from(n).unwrap_or(usize::MAX));
            t.set_images(if p.images { image_limit } else { 0 });
            t.set_cell(p.cell_width, p.cell_height);
            if let Some(limits) = p.scrollback_limits {
                let bound = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
                t.set_scrollback_limits(limits.bytes.map_or(usize::MAX, bound), limits.lines.map(bound));
            }
            Input::Bytes(t.set_scheme(p.dark))
        }
        _ => unreachable!("only a view's commands are applied"),
    }))
}

#[cfg(test)]
#[path = "view.test.rs"]
mod tests;
