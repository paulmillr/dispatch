//! Local echo stays in the receiving helper. Authoritative drawing values and their recovery are never modified.
use super::*;

pub(super) struct Viewer {
    predict: predict::Predict,
    snapshot: Option<term::Snapshot>,
    value: Option<api::PtyUpdate>,
    shown: Option<api::PtyState>,
    keyboard: term::Keyboard,
    typed: u64,
    calls: BTreeMap<u64, u64>,
    written: u64,
    source: Option<u64>,
    program: Option<u64>,
    version: u64,
    received: u64,
    echoed: bool,
}

impl Default for Viewer {
    fn default() -> Self {
        Self { predict: predict::Predict::new(predict::Config::default()), snapshot: None, value: None, shown: None,
            keyboard: term::Keyboard::default(), typed: 0, calls: BTreeMap::new(), written: 0, source: None, program: None, version: 0, received: 0, echoed: false }
    }
}

impl Viewer {
    pub fn password(&self) -> bool { self.value.as_ref().and_then(|v| v.state.as_ref()).is_some_and(|s| s.status.password_input) }

    pub fn deadline(&self) -> Option<u64> { self.predict.deadline() }

    pub fn command(&mut self, call: u64, command: &api::command::Pty, now: u64) -> Option<api::PtyUpdate> {
        use api::command::Pty;
        let input = matches!(command, Pty::Send(_) | Pty::Key(_) | Pty::Paste(_));
        if input {
            self.typed += 1;
            if self.source.is_some() { self.calls.insert(call, self.typed); }
        }
        let bytes = match command {
            Pty::Send(p) => Some(p.bytes.clone()),
            Pty::Key(p) => self.snapshot.as_ref().and_then(|s| super::key(p).map(|key| term::key(&key, &s.frame.display.modes, &self.keyboard))),
            Pty::Paste(p) => self.snapshot.as_ref().map(|s| term::paste(p.text.as_bytes(), &s.frame.display.modes)),
            Pty::Settings(p) => {
                if let Some(alt) = nth(&[term::Alt::None, term::Alt::Both, term::Alt::Left, term::Alt::Right], p.alt.0) {
                    self.keyboard = term::Keyboard { macos: p.macos, alt };
                }
                None
            }
            _ => None,
        };
        if self.program.is_some() && self.snapshot.is_some() && input {
            if let Some(bytes) = bytes {
                self.predict.input(now, &bytes);
                self.predict.sent(self.typed);
            }
        } else {
            self.predict.reset();
        }
        self.draw(false)
    }

    pub fn observe(&mut self, value: api::PtyUpdate, now: u64) -> Option<api::PtyUpdate> {
        if value.version < self.received { return None; }
        self.received = value.version;
        let state = value.state.as_ref();
        let metadata = state.and_then(|s| s.prediction.as_ref());
        let evidence = metadata.filter(|_| state.is_some_and(|s| s.top.is_none() && !s.status.password_input));
        let source = metadata.map(|p| p.source);
        let program = evidence.and_then(|p| p.program);
        if source != self.source {
            self.predict = predict::Predict::new(predict::Config::default());
            self.calls.clear();
            (self.typed, self.written) = (0, 0);
        } else if program != self.program || program.is_none() {
            self.predict.reset();
        }
        (self.source, self.program) = (source, program);
        // Envelope IDs are opaque. Only this viewer's stream coordinate is monotone, even after rejected calls.
        if let Some(number) = metadata.and_then(|p| p.written).and_then(|id| self.calls.get(&id)).copied() {
            self.written = self.written.max(number);
            self.calls.retain(|_, number| *number > self.written);
        }
        let snapshot = state.zip(evidence).filter(|(_, p)| p.program.is_some()).and_then(|(s, p)| {
            if super::grid(s.cols, s.rows) != (s.cols, s.rows) || s.lines.len() != usize::from(s.rows)
                || !super::valid_prediction(s, p) { return None }
            let buffer = usize::from(s.flags.alt);
            let previous: BTreeMap<_, _> = self.snapshot.as_ref()
                .filter(|v| (v.frame.display.cols, v.frame.display.rows) == (s.cols, s.rows))
                .into_iter().flat_map(|v| &v.buffers[buffer]).map(|row| (row.id, row)).collect();
            let mut snapshot = super::snapshot_frame(s);
            let rows = s.lines.iter().zip(&p.ids).map(|(l, id)| {
                if l.cols != s.cols { return None }
                let line = term::frames::reading(l)?;
                if line.cells.len() != usize::from(s.cols) { return None; }
                let version = previous.get(id).filter(|r| r.line == line).map_or(value.version, |r| r.version);
                Some(term::Row { id: *id, version, line })
            }).collect::<Option<Vec<_>>>()?;
            snapshot.buffers[buffer] = rows;
            snapshot.frame.version = value.version;
            let d = &mut snapshot.frame.display;
            (d.x, d.y) = (p.column, p.row);
            d.modes = term::Modes { cursor_keys: s.cursor_keys, keypad: s.keypad, backarrow: s.backarrow,
                bracketed_paste: s.bracketed_paste, focus: s.focus, kitty: s.kitty, modify_other_keys: s.modify_other_keys,
                alt_esc: s.alt_esc, paste_events: s.paste_events, numlock: s.numlock, ..Default::default() };
            Some(snapshot)
        });
        if let Some(snapshot) = &snapshot {
            self.predict.update(now, snapshot, self.written);
        } else { self.predict.reset(); }
        self.snapshot = snapshot;
        self.value = Some(value);
        self.draw(true)
    }

    pub fn poll(&mut self, now: u64) -> Option<api::PtyUpdate> {
        if let Some(snapshot) = &self.snapshot {
            self.predict.update(now, snapshot, self.written);
        }
        self.draw(false)
    }

    fn draw(&mut self, authoritative: bool) -> Option<api::PtyUpdate> {
        let mut value = self.value.clone()?;
        if let (Some(snapshot), Some(state)) = (&self.snapshot, &mut value.state) {
            if let std::borrow::Cow::Owned(drawn) = self.predict.drawing(snapshot) && drawn != *snapshot {
                let d = &drawn.frame.display;
                state.lines = drawn.buffers[usize::from(d.alt)].iter().map(|r| term::frames::drawing(&r.line)).collect();
                if let Some(cursor) = &mut state.cursor { (cursor.x, cursor.y) = (d.x, d.y); }
            }
        }
        if !authoritative && value.state == self.shown && self.version != 0 { return None; }
        self.shown = value.state.clone();
        self.echoed |= !authoritative;
        // Local echoes and host states share one monotone presentation sequence; recovery keeps the host's original. A
        // host names its versions (one at u64::MAX): the sequence stays there rather than ending this helper.
        self.version = if self.echoed { value.version.max(self.version.saturating_add(1)) } else { value.version };
        value.version = self.version;
        Some(value)
    }
}

pub(super) fn object(command: &api::command::Pty) -> Option<u32> {
    use api::command::Pty;
    Some(match command {
        Pty::Send(p) => p.object, Pty::Key(p) => p.object, Pty::Paste(p) => p.object, Pty::Settings(p) => p.object,
        Pty::Scroll(p) => p.object, Pty::Wheel(p) => p.object, Pty::Mouse(p) => p.object, Pty::Clipboard(p) => p.object,
        _ => return None,
    })
}

pub(super) fn envelope(route: u64, update: api::PtyUpdate) -> Envelope {
    let notify = api::Notify::Pty(notify::Pty::State(update));
    let (part, id) = notify.id();
    Envelope::Notify(EnvelopeNotify { route, part, notify: id, data: notify.encoded() })
}

#[cfg(test)]
#[test]
fn prediction_versions_follow_unique_rows_across_moves() {
    let mut viewer = Viewer::default();
    let update = |version, ids| api::PtyUpdate {
        version,
        state: Some(api::PtyState { cols: 80, rows: 2, lines: vec![api::PtyLine { cols: 80, ..Default::default() }; 2],
            prediction: Some(api::PtyPrediction { ids, program: Some(1), ..Default::default() }), ..Default::default() }),
        ..Default::default()
    };
    viewer.observe(update(1, vec![7, 8]), 0);
    viewer.observe(update(2, vec![8, 9]), 1);
    let snapshot = viewer.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.buffers[0].iter().map(|r| (r.id, r.version)).collect::<Vec<_>>(), [(8, 1), (9, 2)]);
    assert!(snapshot.buffers[1].is_empty());
    viewer.observe(update(3, vec![9, 9]), 2);
    assert!(viewer.snapshot.is_none());
}
