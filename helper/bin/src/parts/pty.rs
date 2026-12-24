//! Generated PTY commands and per-client views over the shared native executor.
use crate::{parts::Part,surface::{Out,Peer}};
use messages::api::{self,Call,Envelope,EnvelopeNotify,Outcome,commands,notify};
use state::{Answer,Object as _,Recovery,Replica,Resend,State};
use std::collections::{BTreeMap,VecDeque};
#[cfg(feature="local")] use crate::parts::helper::Helper;
mod prediction;
pub(crate) mod view;
use view::*;
const PART:u16=commands::PtyOpen::PART;

pub(crate) use term::{grid, MAX_SIDE as GRID};

pub(crate) fn valid_prediction(s: &api::PtyState, p: &api::PtyPrediction) -> bool {
    p.column < s.cols && p.row < s.rows && p.ids.len() == s.lines.len()
        && p.ids.iter().collect::<std::collections::BTreeSet<_>>().len() == p.ids.len()
}

/// Only the active buffer is transmitted. The CLI supplies blank rows for the other buffer.
pub(crate) fn snapshot_frame(s: &api::PtyState) -> term::Snapshot {
    let mut snapshot = term::Snapshot::default();
    snapshot.frame.display = term::Display {
        cols: s.cols, rows: s.rows, alt: s.flags.alt, cell: term::Config::default().cell,
        visible: s.cursor.is_some(), ..Default::default()
    };
    snapshot
}

/// The highest version, history position or chunk count a host may name: far past what any helper counts to, far below
/// where arithmetic on it overflows here or in the apps.
pub(crate) const POSITION: u64 = 1 << 62;
/// The most rows one history notification may carry, and the most rewrapped ranges one state may list (this helper
/// keeps at most view.rs `REFLOWS`). Its history blocks are not counted: an honest helper with unlimited scrollback
/// lists one per 16 KiB block without bound, and the link's limit bounds what one state carries.
const HISTORY: u64 = 1 << 20;
const BLOCKS: usize = 1 << 16;
/// The most rows one fill read asks for, and the most a view's fill takes in all (the host lists the blocks).
const FILL: u64 = 4096;
const FILLED: u64 = 1 << 20;

/// What a host says of a terminal, checked once where it enters (parts/ssh.rs `hosted_notify` for whole values; the
/// receiver for values its pieces complete): sizes within `GRID`, the cursor and the prediction inside the grid, one
/// line per row, versions and history positions below `POSITION`, history bounds and blocks ordered. This helper's
/// local echo (prediction.rs builds a snapshot of the state's size) and the apps (Pane.swift,
/// MobileDrawing.swift) rely on it. Err: why the host's route ends.
pub(crate) fn hosted(notify: &notify::Pty) -> Result<(), String> {
    match notify {
        notify::Pty::State(update) => hosted_update(update),
        notify::Pty::History(update) => { position(update.version, "version")?; hosted_history(&update.history) }
        notify::Pty::Root(root) => {
            position(root.version, "version")?;
            if root.count > <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64 { return Err("chunk count is out of range".into()) }
            Ok(())
        }
        notify::Pty::Gone(gone) => position(gone.version, "version"),
        notify::Pty::Chunk(chunk) => {
            if chunk.data.len() > state::CHUNK || chunk.index >= <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64 {
                return Err("chunk is out of range".into());
            }
            Ok(())
        }
        notify::Pty::Event(e) => {
            if let api::PtyHappened::Copy(copy) = &e.what {
                let total = copy.contents.iter().try_fold(0usize, |acc, item| acc.checked_add(item.data.len()));
                if total.is_none_or(|n| n > 8 << 20) {
                    return Err("clipboard event is too large".into());
                }
            }
            Ok(())
        }
        notify::Pty::Hashes(_) => Ok(()),
    }
}

fn position(value: u64, what: &str) -> Result<(), String> {
    if value < POSITION { Ok(()) } else { Err(format!("{what} {value} is out of range")) }
}

pub(crate) fn hosted_update(update: &api::PtyUpdate) -> Result<(), String> {
    position(update.version, "version")?;
    for s in [&update.state, &update.final_state].into_iter().flatten() {
        if s.cols > GRID || s.rows > GRID || usize::from(s.cols) * usize::from(s.rows) > term::MAX_CELLS { return Err(format!("a {}x{} terminal is out of range", s.cols, s.rows)) }
        if s.lines.len() != usize::from(s.rows) { return Err(format!("{} lines for {} rows", s.lines.len(), s.rows)) }
        if s.lines.iter().any(|line| line.cols > GRID) { return Err("a line is wider than any terminal".into()) }
        if s.cursor.as_ref().is_some_and(|c| c.x >= s.cols || c.y >= s.rows) { return Err("the cursor is outside the terminal".into()) }
        if let Some(p) = &s.prediction && !valid_prediction(s, p) { return Err("the prediction does not match the terminal".into()) }
        position(s.history_end, "history end")?;
        if s.history_start > s.history_end || s.top.is_some_and(|top| top < s.history_start || top > s.history_end) { return Err("history bounds are out of order".into()) }
        if s.history_reflow.len() > BLOCKS { return Err("too many rewrapped ranges".into()) }
        // Status records as a terminal keeps them (term status.rs: at most `term::STATUS`, ids of at most 128 bytes in at
        // most 8 `/`-separated parts).
        if s.status.records.len() > term::STATUS { return Err(format!("more than {} status records", term::STATUS)) }
        if s.status.records.iter().any(|record| record.id.len() > 128 || record.id.split('/').count() > 8) { return Err("a status record's id is longer than a terminal makes".into()) }
        let mut at = s.history_start;
        for block in &s.history_blocks {
            if block.start < at || block.end < block.start || block.end > s.history_end { return Err("history blocks are out of order".into()) }
            at = block.end;
        }
        if s.history_reflow.iter().any(|range| range.start > range.end || range.end >= POSITION) { return Err("a reflowed range is out of order".into()) }
    }
    Ok(())
}

pub(crate) fn hosted_history(history: &api::PtyHistory) -> Result<(), String> {
    let range = &history.range;
    position(range.end, "history position")?;
    if range.start > range.end || range.end - range.start > HISTORY || history.lines.len() as u64 != range.end - range.start {
        return Err("history rows do not match their range".into())
    }
    if history.lines.iter().any(|line| line.cols > GRID) { return Err("a line is wider than any terminal".into()) }
    Ok(())
}
/// This connection's views whose app shows kitty images (pty.settings `images`), by object: their panes. Its files part
/// reads an image one of them shows by its hash (files.read's blob source; spec "Pty state machine", "kitty images": the state names
/// the image, its bytes go by the files stream).
#[cfg(feature="local")]
pub(crate) type Images=std::rc::Rc<std::cell::RefCell<BTreeMap<u32,u16>>>;
/// An object the app opened on a pane: its terminal, the history position of its view's top row (none: the screen),
/// its pane, the event position it sends from, the keyboard its keys are encoded with, the version and bytes of its
/// newest value.
#[cfg(feature = "local")]
struct Object {
    owned: bool,
    terminal: u64,
    key: api::PtyOpenParams,
    /// A sealed history range instead of a live view; value holds its immutable normalized rows.
    history: Option<api::PtyHistoryRange>,
    top: Option<u64>,
    events: u64,
    keyboard: term::Keyboard,
    version: u64,
    value: Vec<u8>,
    /// When (ms) its newest value was sent, and the term version and top it was made from.
    sent: Option<u64>,
    made: (u64, Option<u64>, Option<u64>, Option<u64>, Option<mux::History>),
    source: u64,
    pieces: State,
    resend: Resend,
    changed: Vec<u64>,
    /// Its history rows pushed after its states (view::unsent): the end of those sent, its newest state's history end.
    pushed: u64,
    listed: u64,
    limits: Option<api::PtyScrollbackLimits>,
    paused: bool,
    ended: bool,
    /// Its terminal's exit status, kept with its end (pty_update.status).
    status: Option<i32>,
    /// Since when (ms) its newest state has waited untaken: its link has not taken it (a paced link's heartbeat, `Out::open`)
    /// or, over UDP, its receiver has not acknowledged it (`Resend`). Slow connection mode holds its pane past `HOLD`.
    held: Option<u64>,
}

/// Slow connection mode (`local.output`): a view's state waiting untaken this long past its link's round trip (ms) holds
/// its pane (`Native::hold`): about a round trip is a state on its way; longer, the receiver is behind and the program
/// waits. The margin keeps a receiver's ordinary delays (drawing a frame) from pausing it.
const HOLD: u64 = 250;

#[cfg(feature = "local")]
impl Object {
    #[cfg(feature="local")]
    fn finalizing(&self,native:&crate::native::Native,client:&crate::parts::mux::Client,helper:&Helper)->bool{
        self.owned&&native.panes.get(&self.key.pane).is_some_and(|p|p.ended.is_some()&&(
            client.login.get()==Some(self.key.pane)&&native.login(client.source)==Some(self.key.pane)||
            p.owned()&&crate::parts::permission::permits(&helper.policy(),api::permission_capability_names::SHELL_LIFECYCLE)))
    }

    fn notify(&self,out:&mut Out,notify:notify::Pty){if self.owned{out.terminal(0,&api::Notify::Pty(notify))}else{publish(out,notify)}}
    fn send(&mut self, value: api::PtyValue, now: u64, out: &mut Out) {
        let object = value.update.object;
        if out.peer == Peer::Udp {
            let pieces = self.pieces.send(object, &value.encoded(), Recovery::Ask);
            if !pieces.is_empty() {
                self.changed = pieces.iter().filter_map(|p| match p { state::Notify::Chunk(c) => Some(c.index), _ => None }).collect();
            }
            if !self.paused {
                discard(object, out);
                self.push(pieces, now, out);
            }
        } else if !self.paused {
            self.notify(out, whole(value));
        }
    }

    fn push(&mut self, pieces: impl IntoIterator<Item = state::Notify>, now: u64, out: &mut Out) {
        out.timing.resend(&mut self.resend);
        for piece in pieces {
            self.resend.sent(&piece, now);
            self.notify(out, carry(piece));
        }
    }

    fn poll(&mut self, object: u32, now: u64, out: &mut Out) {
        if self.resend.poll(now) {
            self.push([self.pieces.announce(object)], now, out);
            for index in self.changed.clone() {
                let Some(data) = self.pieces.chunk(index as usize) else { continue };
                let piece = state::Notify::Chunk(api::StateChunk { object, index, data: data.to_vec() });
                let notify = api::Notify::Pty(carry(piece.clone()));
                let (part, id) = notify.id();
                let envelope = Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() });
                let mut bytes = Vec::new();
                messages::wire::sized(&mut bytes, |out| envelope.write(out));
                if bytes.len() > out.budget(crate::surface::Class::State) { break; }
                // The root retry already waited an RTO; these copies must not defer a report of missing chunks.
                self.notify(out, carry(piece));
            }
        }
    }
}

struct Host {
    key: api::PtyOpenParams,
    history: Option<api::PtyHistoryRange>,
    replica: Replica,
    reply: Option<(u64, state::Command)>,
    pending: Option<u64>,
    paused: bool,
    viewer: prediction::Viewer,
    /// A view's history over UDP, which pushes none (an object there holds one value): what its newest state lists and
    /// how far it was filled (`Receiver::fill`).
    fill: Fill,
}

/// A UDP view's history the app lacks (spec "Mosh": the main view, then everything else): its newest state's
/// first row and sealed blocks, the next row to fill (its first state's first row at first), the version its rows go
/// under, when it was last used (opened, typed into, shown: spec "Mosh", the focused pane first), and the version a
/// refused read stopped it at.
#[derive(Default)]
struct Fill {
    start: u64,
    blocks: Vec<api::PtyHistoryRange>,
    next: Option<u64>,
    version: u64,
    used: u64,
    failed: Option<u64>,
    /// Rows its reads took so far (at most `FILLED`).
    rows: u64,
}

/// A history read on its own object (pty.history) for a view's fill, one per route at a time.
struct Filling {
    view: u32,
    object: u32,
    range: api::PtyHistoryRange,
    call: u64,
}

/// Remote pty values and their recovery, without a local terminal or core. Observe outbound commands with
/// `relay`, feed received envelopes to `heard`, and send `recover`'s calls when `deadline` is due. Times are ms on
/// the caller's clock; routes include zero for a direct host link. Whole states retain their original envelopes.
#[derive(Default)]
pub struct Receiver {
    hosts: BTreeMap<(u64, u32), Host>,
    requests: BTreeMap<u64, (u64, u32)>,
    drawing: Vec<Envelope>,
    silent: bool,
    /// It fills its UDP views' history for the app (`fill`); a viewer that reads history itself does not.
    pub(crate) fills: bool,
    /// The history read of each route's fill, and the objects read whose close is owed.
    filling: BTreeMap<u64, Filling>,
    closing: Vec<(u64, u32)>,
    /// The last of this receiver's own history objects: numbered down from below a viewer's own objects (`relay::VIEWER`:
    /// on a host typed in a pane its viewer shares the link), apart from the app's (numbered up).
    object: u32,
    /// Routes whose host completed a value no correct helper sends (`hosted`), with why: the part ends them
    /// (surface.rs `Out::fault`).
    pub(crate) faults: Vec<(u64, String)>,
}

impl Receiver {
    pub fn password_routes(&self) -> std::collections::BTreeSet<u64> { self.hosts.iter().filter(|(_, h)| h.history.is_none() && !h.paused && h.viewer.password()).map(|((route, _), _)| *route).collect() }

    /// Observe remote opens before the host transport takes them: even the first push can be lost whole.
    pub fn relay(&mut self, envelope: Envelope, now: u64) -> Option<Envelope> {
        if let Envelope::Call(c) = &envelope && c.part == PART {
            // A recovery queued just before close/cancel/reopen need not be sent anymore.
            if c.call >= crate::relay::RESERVED && !self.requests.contains_key(&c.call) { return None; }
            let command = api::Command::read(PART, c.command, &c.params);
            if !self.silent && let Some(api::Command::Pty(value)) = &command && let Some(object) = prediction::object(value)
                && let Some(h) = self.hosts.get_mut(&(c.route, object)) && h.history.is_none()
                && let Some(value) = h.viewer.command(c.call, value, now)
            { self.drawing.push(prediction::envelope(c.route, value)); }
            let used = match &command { Some(api::Command::Pty(value)) => prediction::object(value), _ => None };
            let change = match command {
                Some(api::Command::Pty(api::command::Pty::Open(p))) => Some((p.object, Some((p, None)))),
                Some(api::Command::Pty(api::command::Pty::History(p))) => Some((p.object, Some((api::PtyOpenParams { object: p.object, pane: p.pane, grid: None, above: None }, Some(p.range))))),
                Some(api::Command::Pty(api::command::Pty::Close(p))) => Some((p.object, None)),
                Some(api::Command::Pty(value)) => {
                    if let Ok(command) = requested(value) {
                        let id = (c.route, command.object());
                        if let Some(h) = self.hosts.get_mut(&id) {
                            if matches!(command, state::Command::Cancel(_)) {
                                (h.paused, h.reply, h.pending) = (true, None, None);
                                self.requests.retain(|_, target| *target != id);
                            } else {
                                h.paused = false;
                            }
                        }
                    }
                    None
                }
                _ => None,
            };
            if let Some((object, key)) = change {
                let id = (c.route, object);
                self.hosts.remove(&id);
                self.requests.retain(|_, target| *target != id);
                if let Some((key, history)) = key {
                    let fill = Fill { used: now, ..Default::default() };
                    self.hosts.insert(id, Host { key, history, replica: Replica::default(), reply: None, pending: None, paused: false, viewer: prediction::Viewer::default(), fill });
                }
            } else if let Some(object) = used && let Some(h) = self.hosts.get_mut(&(c.route, object)) { h.fill.used = now; }
        }
        Some(envelope)
    }

    pub fn heard(&mut self, route: u64, envelope: Envelope, now: u64) -> Vec<Envelope> {
        if let Envelope::Result(r) = &envelope && let Some(filling) = self.filling.get(&route).filter(|f| f.call == r.call) {
            // A refused read stops its view's fill until a newer state lists its history again.
            if !matches!(r.outcome, Outcome::Ok(_)) {
                let filling = self.filling.remove(&route).expect("matched");
                if let Some(h) = self.hosts.get_mut(&(route, filling.view)) { h.fill.failed = Some(h.fill.version); }
                self.closing.push((route, filling.object));
            }
            return Vec::new();
        }
        if let Envelope::Result(r) = &envelope {
            if let Some(id) = self.requests.remove(&r.call) {
                assert_eq!(route, id.0, "a pty recovery result came on its host's route");
                // A recovery refusal retires the call, not the still-open view. A later pushed state can resume it.
                if let Some(h) = self.hosts.get_mut(&id) {
                    h.pending = None;
                    if !matches!(r.outcome, Outcome::Ok(_)) { h.reply = None; }
                }
                return Vec::new();
            }
            return vec![envelope];
        }
        let Envelope::Notify(n) = &envelope else { return vec![envelope]; };
        let Some(api::Notify::Pty(n)) = api::Notify::read(n.part, n.notify, &n.data) else { return vec![envelope]; };
        let piece = match carried(n) {
            Ok(piece) => piece,
            Err(notify::Pty::State(value)) => {
                if let Some(h) = self.hosts.get_mut(&(route, value.object)) {
                    if h.paused || h.history.is_some() { return Vec::new(); }
                    h.reply = None;
                    return h.viewer.observe(value, now).into_iter().map(|v| prediction::envelope(route, v)).collect();
                }
                return vec![envelope];
            }
            Err(notify::Pty::History(value)) => {
                if let Some(h) = self.hosts.get_mut(&(route, value.object)) {
                    // A view's history is pushed on its own object; a history object takes only its range.
                    if h.paused || h.history.as_ref().is_some_and(|range| *range != value.history.range) { return Vec::new(); }
                    h.reply = None;
                }
                return vec![envelope];
            }
            Err(notify::Pty::Event(e)) => {
                if let Some(id) = e.object {
                    if self.hosts.get(&(route, id)).is_none_or(|h| h.paused) { return Vec::new(); }
                } else if !self.hosts.iter().any(|((r, _), h)| *r == route && !h.paused) {
                    return Vec::new();
                }
                return vec![envelope];
            }
            _ => return vec![envelope],
        };
        let object = piece.object();
        let Some(h) = self.hosts.get_mut(&(route, object)) else { return Vec::new(); };
        if h.paused { return Vec::new(); }
        let complete = h.replica.apply(piece);
        if let Some(reply) = h.replica.reply(object) { h.reply = Some((now, reply)); }
        if !complete { return Vec::new(); }
        // A host's word: bytes its root vouches for that are no value of this part are shown to nobody (never a panic
        // of this helper: its local panes and its other hosts are on it).
        let Some(value) = api::PtyValue::decode(&h.replica.state().expect("a completed pty replica holds its value").bytes()) else { return Vec::new() };
        if let Err(why) = hosted_update(&value.update).and_then(|()| value.history.as_ref().map_or(Ok(()), hosted_history)) {
            self.faults.push((route, format!("the host's terminal state: {why}")));
            return Vec::new();
        }
        if value.update.object != object || value.history.is_some() && value.update.state.is_some() { return Vec::new() }
        if value.key != h.key || value.history.as_ref().map(|h| &h.range) != h.history.as_ref() { return Vec::new(); }
        if h.history.is_none() {
            if let Some(state) = value.update.state.as_ref().or(value.update.final_state.as_ref()) {
                let fill = &mut h.fill;
                fill.next.get_or_insert(state.history_start);
                (fill.start, fill.blocks, fill.version) = (state.history_start, state.history_blocks.clone(), value.update.version);
            }
            return h.viewer.observe(value.update, now).into_iter().map(|v| prediction::envelope(route, v)).collect();
        }
        // A fill's read: its rows go to the view as the history a direct link pushes (Pane.swift takes them above its
        // screen, in order); its object closes.
        if let Some(filling) = self.filling.get(&route).filter(|f| f.object == object) {
            let filling = self.filling.remove(&route).expect("matched");
            self.closing.push((route, object));
            let Some(history) = value.history else { return Vec::new() };
            let Some(view) = self.hosts.get_mut(&(route, filling.view)) else { return Vec::new() };
            view.fill.next = Some(history.range.end);
            view.fill.rows = view.fill.rows.saturating_add(history.range.end - history.range.start);
            let value = api::Notify::Pty(notify::Pty::History(api::PtyHistoryUpdate { object: filling.view, version: view.fill.version, history }));
            let (part, notify) = value.id();
            return vec![Envelope::Notify(EnvelopeNotify { route, part, notify, data: value.encoded() })];
        }
        let value = api::Notify::Pty(whole(value));
        let (part, notify) = value.id();
        vec![Envelope::Notify(EnvelopeNotify { route, part, notify, data: value.encoded() })]
    }

    /// When a queued reply can go; none while quiet or a reliable call owns its retries.
    pub fn deadline(&self) -> Option<u64> {
        self.hosts.values().filter(|h| h.pending.is_none()).filter_map(|h| h.reply.as_ref().map(|(at, _)| *at))
            .chain(self.hosts.values().filter_map(|h| h.viewer.deadline())).min()
    }

    /// Local echoes and expired hypotheses, through the same drawing notifications as a host's new state.
    pub fn draw(&mut self, now: u64) -> Vec<Envelope> {
        let mut out = std::mem::take(&mut self.drawing);
        for (&(route, _), h) in &mut self.hosts {
            if h.viewer.deadline().is_some_and(|at| at <= now) && let Some(value) = h.viewer.poll(now) {
                out.push(prediction::envelope(route, value));
            }
        }
        out
    }

    /// Its UDP views' history, read after their main view (spec "Mosh") and below it (spec "Protocols"): on each route
    /// one block at a time, only while every view there holds its newest state and owes no recovery, the most recently
    /// used view first (spec "Mosh"). Each read is a history object of this receiver's own (pty.history), its rows go to
    /// the view as pushed history (`heard`), then it closes. `call` sends a command on a route and returns its number.
    pub fn fill(&mut self, mut call: impl FnMut(u64, u16, Vec<u8>) -> u64) {
        for (route, object) in std::mem::take(&mut self.closing) {
            let c = api::Command::Pty(api::command::Pty::Close(api::PtyCloseParams { object }));
            let number = call(route, c.id().1, c.encoded());
            self.requests.insert(number, (route, object));
        }
        if !self.fills { return }
        let routes: std::collections::BTreeSet<u64> = self.hosts.keys().map(|(route, _)| *route).collect();
        for route in routes {
            if self.filling.contains_key(&route) { continue }
            let mut views = self.hosts.range((route, 0)..=(route, u32::MAX));
            if views.clone().any(|(_, h)| h.reply.is_some() || h.pending.is_some()) { continue }
            // At most `FILL` rows a read, `FILLED` a view: what the host lists is the host's to say.
            let next = views.by_ref().filter(|(_, h)| h.history.is_none() && !h.paused && h.fill.failed != Some(h.fill.version) && h.fill.rows < FILLED)
                .filter_map(|(&(_, view), h)| {
                    let fill = &h.fill;
                    let next = fill.next?.max(fill.start);
                    let block = fill.blocks.iter().find(|block| block.end > next)?;
                    let start = next.max(block.start);
                    Some((fill.used, view, h.key.pane, api::PtyHistoryRange { start, end: block.end.min(start.saturating_add(FILL)) }))
                }).max_by_key(|(used, view, ..)| (*used, *view));
            let Some((_, view, pane, range)) = next else { continue };
            self.object = if self.object == 0 { crate::relay::VIEWER - 1 } else { self.object - 1 };
            let object = self.object;
            let c = api::Command::Pty(api::command::Pty::History(api::PtyHistoryParams { object, pane, range: range.clone() }));
            let number = call(route, c.id().1, c.encoded());
            self.requests.insert(number, (route, object));
            self.filling.insert(route, Filling { view, object, range, call: number });
        }
    }

    /// Flush replies to received state through the caller's reliable transport, which returns each call's unique id.
    /// Feed its result through `heard`; unrelated envelopes pass through. There are no periodic receiver probes.
    pub fn recover(&mut self, now: u64, mut call: impl FnMut(u64, u16, Vec<u8>) -> u64) {
        for history in [false, true] {
            for (&(route, object), h) in self.hosts.iter_mut().filter(|(_, h)| h.history.is_some() == history) {
                if h.pending.is_some() || h.reply.as_ref().is_none_or(|(at, _)| *at > now) { continue; }
                let (_, c) = h.reply.take().expect("a queued pty reply is due");
                let c = api::Command::Pty(match c {
                    state::Command::Have(p) => api::command::Pty::Have(p), state::Command::GetHashes(p) => api::command::Pty::GetHashes(p),
                    state::Command::Cancel(p) => api::command::Pty::Cancel(p),
                });
                let call = call(route, c.id().1, c.encoded());
                assert!(self.requests.insert(call, (route, object)).is_none(), "a pty recovery call number is unique");
                h.pending = Some(call);
            }
        }
    }
}

/// One of pty's own notifications to the app, on route 0: an object's newest state (none: its pane ended), sent only when
/// it changed since the last one, an event once, or this part's own state pieces for a parent over UDP.
#[cfg(feature = "local")]
fn publish(out: &mut Out, notify: notify::Pty) {
    out.notify(0, &api::Notify::Pty(notify));
}

fn whole(value: api::PtyValue) -> notify::Pty {
    match value.history {
        Some(history) => {
            assert!(value.update.state.is_none(), "a pty value is either a view or sealed history");
            notify::Pty::History(api::PtyHistoryUpdate { object: value.update.object, version: value.update.version, history })
        }
        None => notify::Pty::State(value.update),
    }
}

#[cfg(feature = "local")]
fn carry(value: state::Notify) -> notify::Pty {
    match value {
        state::Notify::Root(v) => notify::Pty::Root(v), state::Notify::Chunk(v) => notify::Pty::Chunk(v),
        state::Notify::Hashes(v) => notify::Pty::Hashes(v), state::Notify::Gone(v) => notify::Pty::Gone(v),
    }
}

#[cfg(all(test, feature = "local"))]
#[path = "pty.test.rs"]
mod tests;
#[cfg(all(test, feature = "local"))]
#[path = "pty/fill.test.rs"]
mod fill;

fn carried(value: notify::Pty) -> Result<state::Notify, notify::Pty> {
    match value {
        notify::Pty::Root(v) => Ok(state::Notify::Root(v)), notify::Pty::Chunk(v) => Ok(state::Notify::Chunk(v)),
        notify::Pty::Hashes(v) => Ok(state::Notify::Hashes(v)), notify::Pty::Gone(v) => Ok(state::Notify::Gone(v)),
        whole => Err(whole),
    }
}

fn requested(value: api::command::Pty) -> Result<state::Command, api::command::Pty> {
    match value {
        api::command::Pty::Have(v) => Ok(state::Command::Have(v)), api::command::Pty::GetHashes(v) => Ok(state::Command::GetHashes(v)),
        api::command::Pty::Cancel(v) => Ok(state::Command::Cancel(v)), whole => Err(whole),
    }
}

/// A superseded/cancelled view leaves other objects, events and command results queued in their order.
#[cfg(feature = "local")]
fn discard(object: u32, out: &mut Out) {
    out.envelopes.retain(|e| {
        let Envelope::Notify(n) = e else { return true; };
        let Some(api::Notify::Pty(n)) = api::Notify::read(n.part, n.notify, &n.data) else { return true; };
        match carried(n) {
            Ok(n) => n.object() != object,
            Err(notify::Pty::State(n)) => n.object != object,
            Err(notify::Pty::History(n)) => n.object != object,
            _ => true,
        }
    });
}


#[cfg_attr(not(feature="local"),derive(Default))]
pub struct Pty {
    #[cfg(feature="local")] client:std::rc::Rc<crate::parts::mux::Client>,
    receiver:Receiver,
    #[cfg(feature="local")] events:u64,
    #[cfg(feature="local")] helper:Helper,
    #[cfg(feature="local")] objects:BTreeMap<u32,Object>,
    #[cfg(feature="local")] version:u64,
    /// Herdr confirms a typed paste before its following queued keys may be written.
    #[cfg(feature="local")] pastes:BTreeMap<u64,(u16,u64)>,
    /// Whether a viewer helper gets prediction evidence (PtyState.prediction): not with MOSH_PREDICTION_DISPLAY=never, which a launcher passes to its host (cli.rs).
    #[cfg(feature="local")] predict:bool,
    /// Slow connection mode: the panes its views hold now (`Native::hold`), and how long a state waits before it does (ms;
    /// none while the mode is off).
    #[cfg(feature="local")] holding:(std::collections::BTreeSet<u16>,Option<u64>),
    #[cfg(feature="local")] images:Images,
}
#[cfg(feature="local")]
impl Pty {
    pub fn new(helper:Helper,client:std::rc::Rc<crate::parts::mux::Client>)->Self{let events=helper.native().borrow().event;Self{events,receiver:Receiver::default(),helper,client,objects:BTreeMap::new(),pastes:BTreeMap::new(),version:0,predict:std::env::var(crate::host::PREDICT).as_deref()!=Ok("never"),holding:Default::default(),images:Default::default()}}
    /// Its image views shared with the connection's files part.
    pub(crate) fn viewing(mut self,images:Images)->Self{self.images=images;self}
    fn command(&mut self,call:u64,command:u16,params:&[u8])->Result<(),String>{
        let owner=self.helper.native();let mut native=owner.borrow_mut();
        let unread=||"pty params do not read".to_string();
        match command {
            commands::PtyOpen::ID|commands::PtyHistory::ID=> {
                let (key,history)=if command==commands::PtyOpen::ID{(api::PtyOpenParams::decode(params).ok_or_else(unread)?,None)}else{let p=api::PtyHistoryParams::decode(params).ok_or_else(unread)?;(api::PtyOpenParams{object:p.object,pane:p.pane,grid:None,above:None},Some(p.range))};
                if native.detached.get(&key.pane).is_some_and(|source|*source!=self.client.source){return Err("the detached terminal belongs to another client".into())}
                // Its login's own terminal stays its login's after the shell ended: its final state and last rows (`values`).
                let owned=self.client.allows(&self.helper,&native,key.pane)||self.client.login.get()==Some(key.pane)&&native.login(self.client.source)==Some(key.pane);
                // An owned view's herdr pane is attached at the grid it shows (a later mux.resize wins), through mux.resize's
                // setter and check: a grid it refuses is the open's error, as it is mux.resize's, before the open changes anything.
                // Its first state is at that grid already (Controller::show), not herdr's own size for it.
                if owned&&let (Some(grid),crate::native::Native{herdr:Some(herdr),model,panes,..})=(key.grid,&mut *native)&&herdr.backend(key.pane,model).is_some(){herdr.viewport(key.pane,grid.cols,grid.rows)?;herdr.show(panes);}
                let source=native.source();
                let p=native.panes.get_mut(&key.pane).ok_or("the native pane is not known")?;
                // Its view shows another terminal's rows above it (ssh typed in a local tab): it goes on below them.
                if owned&&p.owned()&&let Some(above)=&key.above{p.above(above);}
                let value=history.as_ref().map_or(Ok(Vec::new()),|r|view::history(&p.term,r).map(|h|h.encoded()))?;
                let events=p.term.frame().events.1;
                let object=key.object;let terminal=u64::from(key.pane);
                self.version=self.version.checked_add(1).expect("pty source exhausted");
                self.images.borrow_mut().remove(&object);
                let previous=self.objects.insert(object,Object{owned,terminal,key,history,top:None,events,keyboard:term::Keyboard::default(),version:self.version,value,sent:None,made:(0,None,None,None,None),source,pieces:State::new(self.version,&[]),resend:Resend::screen(),changed:Vec::new(),pushed:0,listed:0,limits:view::scrollback_limits(&p.term),paused:false,ended:false,status:None,held:None});
                p.leases=p.leases.checked_add(1).expect("native view lease exhausted");
                p.resume().map_err(|e|e.to_string())?;
                if let Some(previous)=previous {if let Some(p)=native.panes.get_mut(&previous.key.pane){p.leases=p.leases.checked_sub(1).expect("native view owns a lease");}}
            }
            commands::PtyClose::ID=>{let object=api::PtyCloseParams::decode(params).ok_or_else(unread)?.object;self.images.borrow_mut().remove(&object);if let Some(v)=self.objects.remove(&object){if let Some(p)=native.panes.get_mut(&v.key.pane){p.leases=p.leases.checked_sub(1).expect("native view owns a lease");}}}
            _=> {
                let (views,panes)=(&mut self.objects,&mut native.panes);
                let open=move|object|{let (views,panes)=(views,panes);let v=views.get_mut(&object).ok_or("the pty view is not open")?;if v.history.is_some(){return Err("a history view is read-only".into())}let p=panes.get_mut(&v.key.pane).filter(|p|p.ended.is_none()).ok_or("the native pane has ended")?;Ok((&mut p.term,&mut v.keyboard,&mut v.top,p.scrolls.as_mut()))};
                let (object,input)=view::apply(command,params,open).ok_or("the pty command is not supported")??;
                let view=&self.objects[&object];
                if let Some(p)=(command==commands::PtySettings::ID).then(||api::PtySettingsParams::decode(params)).flatten(){if p.images{self.images.borrow_mut().insert(object,view.key.pane);}else{self.images.borrow_mut().remove(&object);}}
                let paste=command==commands::PtyPaste::ID&&native.herdr.as_ref().is_some_and(|herdr|herdr.backend(view.key.pane,&native.model).is_some());
                let pane=native.panes.get_mut(&view.key.pane).expect("view pane");
                if pane.eof&&matches!(&input,Input::Typed(bytes)|Input::Bytes(bytes) if !bytes.is_empty()){return Err("the native terminal input has closed".into())}
                match input {Input::Typed(bytes)=>{pane.input(view.source,call,bytes);if paste{self.pastes.insert(call,(view.key.pane,view.source));}},Input::Bytes(bytes)=>pane.queue.extend(bytes)}
            }
        }Ok(())
    }
    fn pasted(&mut self,out:&mut Out){
        let owner=self.helper.native();let mut native=owner.borrow_mut();
        let sources=self.objects.values().map(|view|view.source).chain(self.pastes.values().map(|(_,source)|*source)).collect::<std::collections::BTreeSet<_>>();
        for source in sources{
            let replies=native.herdr.as_mut().map_or(Vec::new(),|herdr|herdr.inputs(source));
            for (call,result) in replies{if self.pastes.remove(&call).is_some(){out.result(0,call,result.map_or_else(|error|Outcome::Error(error.message),|()|Outcome::Ok(Vec::new())));}}
        }
        for (&call,&(pane,source)) in &self.pastes{
            let active=native.herdr.as_ref().is_some_and(|herdr|herdr.pasting(source,call));
            if !active&&native.panes.get(&pane).is_none_or(|pane|pane.eof||pane.ended.is_some()){out.error(0,call,"the Herdr terminal ended before its paste was written");}
        }
        self.pastes.retain(|&call,(pane,source)|native.herdr.as_ref().is_some_and(|herdr|herdr.pasting(*source,call))||native.panes.get(pane).is_some_and(|pane|!pane.eof&&pane.ended.is_none()));
    }
    fn values(&mut self,now:u64,out:&mut Out){
        let owner=self.helper.native();let native=owner.borrow();
        for (position,read,_,source,what) in &native.events{if (self.client.permits(&self.helper,api::MuxKind::TMUX)||self.client.terminal(&native).is_some_and(|pane|native.tmux.owns_event(pane,*source)))&&*position>self.events&&now.saturating_sub(*read)<=view::limit(what){publish(out,notify::Pty::Event(api::PtyEvent{object:None,position:*position,what:what.clone()}));}}
        self.events=native.event;
        // Views, then history (spec "Mosh": the main view, then everything else), whatever their object ids: each its
        // newest values, then over UDP its retries.
        for history in [false,true]{
        for (id,v) in self.objects.iter_mut().filter(|(_,v)|!v.ended&&v.history.is_some()==history){
            let Some(p)=native.panes.get(&v.key.pane) else{v.held=None;continue};
            let finalizing=v.finalizing(&native,&self.client,&self.helper);
            if !self.client.allows(&self.helper,&native,v.key.pane)&&!finalizing{v.held=None;discard(*id,out);continue}
            if v.history.is_some(){if v.sent.is_none(){v.version+=1;v.sent=Some(now);let history=Some(api::PtyHistory::decode(&v.value).expect("sealed history"));v.send(api::PtyValue{key:v.key.clone(),update:api::PtyUpdate{object:*id,version:v.version,state:None,final_state:None,status:None},history},now,out);}continue}
            let waiting=!v.paused&&if out.peer==Peer::Udp{v.resend.deadline().is_some()}else{!out.open(0,&api::Notify::Pty(notify::Pty::State(api::PtyUpdate{object:*id,..Default::default()})))};
            v.held=waiting.then(||v.held.unwrap_or(now));
            for unit in p.term.events(v.events){let term::Unit::Event{position,event,..}=unit else{unreachable!("terminal events")};if let Some(what)=view::happened(event,&p.term).filter(|what|now.saturating_sub(p.read.get(&position).copied().unwrap_or(now))<=view::limit(what)){v.notify(out,notify::Pty::Event(api::PtyEvent{object:Some(*id),position,what}));}}
            v.events=p.term.frame().events.1;
            // Detach can end the view without ending its server pane. A fresh open can read it on restore.
            let ended=p.ended.is_some()||(p.eof&&!p.owned()&&native.tmux.detached_view_ended(v.key.pane));
            // End-of-stream still sends its final state. A live synchronized screen is not yet a new value.
            if !ended && view::synchronized_output(&p.term){continue}
            let limits=view::scrollback_limits(&p.term);
            if limits!=v.limits{v.limits=limits;v.pushed=0;v.listed=0;}
            // Its history after its states, one batch on its link at a time (`out.open`, like its states), and only while its
            // newest state is taken (a batch sent while one flies takes the link's pace before the next state; spec
            // "Mosh": the main view first); none over UDP, whose object holds one value.
            if out.peer!=Peer::Udp&&!v.paused&&v.pushed<v.listed&&out.open(0,&api::Notify::Pty(notify::Pty::History(api::PtyHistoryUpdate{object:*id,..Default::default()})))&&out.open(0,&api::Notify::Pty(notify::Pty::State(api::PtyUpdate{object:*id,..Default::default()})))&&let Some(history)=view::unsent(&p.term,v.pushed,v.listed){v.pushed=history.range.end;v.notify(out,notify::Pty::History(api::PtyHistoryUpdate{object:*id,version:v.version,history}));}
            let written=p.written.get(&v.source).copied();
            let program=(!p.programs.is_empty()).then_some(p.generation);
            let at=p.scrolls.as_ref().map(|s|s.at);
            let made=(p.term.version(),v.top,written,program,at);
            if !ended && (v.made==made||now<v.sent.unwrap_or(0)+native.shown.wait(v.key.pane,now)){continue}
            // Its last state not taken yet: none made now; the pass its link hears it was taken makes the newest.
            if !out.open(0,&api::Notify::Pty(notify::Pty::State(api::PtyUpdate{object:*id,..Default::default()}))){continue}
            v.made=made;v.ended=ended;v.status=p.ended.flatten();
            let mut value=p.reflow.state(&p.term,v.top,v.ended,at);
            if self.predict && out.peer!=Peer::App && value.top.is_none(){let snapshot=p.term.snapshot();let d=&snapshot.frame.display;value.prediction=Some(api::PtyPrediction{source:v.source,written,program,column:d.x,row:d.y,ids:snapshot.buffers[usize::from(d.alt)].iter().map(|r|r.id).collect()});}
            let bytes=value.encoded();if !v.ended && bytes==v.value{continue}
            v.value=bytes;v.version=v.version.max(self.version).checked_add(1).expect("pty version exhausted");self.version=v.version;v.sent=Some(now);
            // A backend that keeps the history (`at`) lists none of the term's.
            v.listed=value.history_blocks.last().map_or(v.listed,|b|b.end);
            v.send(api::PtyValue{key:v.key.clone(),update:api::PtyUpdate{object:*id,version:v.version,state:(!v.ended).then(||value.clone()),final_state:v.ended.then_some(value),status:v.status},history:None},now,out);
        }
        if out.peer==Peer::Udp{for (id,v) in self.objects.iter_mut().filter(|(_,v)|v.history.is_some()==history&&!v.paused&&(self.client.allows(&self.helper,&native,v.key.pane)||v.finalizing(&native,&self.client,&self.helper))){v.poll(*id,now,out);}}
        }
        drop(native);
        self.hold(now,out);
    }
    /// Slow connection mode (`local.output`, off by default): the panes whose views' newest state has waited untaken for
    /// a round trip (the link's measure, else its timeout) and `HOLD` are held (`Native::hold`) until it is taken; off,
    /// none is.
    fn hold(&mut self,now:u64,out:&Out){
        let after=out.timing.window().then(||out.timing.rtt().or(out.timing.rto()).unwrap_or(0).saturating_add(HOLD));
        let panes:std::collections::BTreeSet<u16>=after.map_or_else(Default::default,|after|self.objects.values().filter(|v|!v.ended&&v.held.is_some_and(|since|now.saturating_sub(since)>=after)).map(|v|v.key.pane).collect());
        self.holding.1=after;
        if panes!=self.holding.0{self.helper.native().borrow_mut().hold(self.client.source,panes.clone());self.holding.0=panes;}
    }
    fn sync(&mut self,c:state::Command,now:u64,out:&mut Out){
        let id=c.object();let Some(v)=self.objects.get_mut(&id)else{self.version+=1;publish(out,notify::Pty::Gone(api::StateGone{object:id,version:self.version}));return};
        if matches!(c,state::Command::Cancel(_)){v.paused=true;discard(id,out);return}v.paused=false;
        if out.peer!=Peer::Udp {v.sent=None;v.made=(0,None,None,None,None);v.pushed=0;return}
        out.timing.resend(&mut v.resend);if !v.resend.heard(&c,now){return}
        match v.pieces.repair(&c){Answer::Reply(piece)=>v.push([piece],now,out),Answer::Stream(runs)=>{discard(id,out);if !runs.is_empty(){let pieces=v.pieces.push(id,&runs);v.push(pieces,now,out);}}}
    }
}
impl Part for Pty {
    #[cfg(feature = "local")]
    fn objects(&self) -> usize { self.objects.len() }
    #[cfg(feature = "local")]
    fn new_object(&self, command: u16, params: &[u8]) -> bool {
        let object = match command {
            commands::PtyOpen::ID => api::PtyOpenParams::decode(params).map(|p| p.object),
            commands::PtyHistory::ID => api::PtyHistoryParams::decode(params).map(|p| p.object),
            _ => None,
        };
        object.is_some_and(|object| !self.objects.contains_key(&object))
    }
    fn id(&self)->u16{PART}
    #[cfg(feature="local")]
    fn owns_terminal(&self,id:u16,params:&[u8])->bool{
        use api::command::Pty as C;
        let Some(api::Command::Pty(command))=api::Command::read(PART,id,params) else{return false};
        let object=match command{
            C::Open(p)=>return self.client.allows(&self.helper,&self.helper.native().borrow(),p.pane),
            C::History(p)=>return self.client.allows(&self.helper,&self.helper.native().borrow(),p.pane)||self.client.owns(&self.helper,p.pane),
            C::Have(p)=>p.object,C::GetHashes(p)=>p.object,C::Cancel(p)=>p.object,
            C::Clipboard(p)=>p.object,C::Key(p)=>p.object,C::Mouse(p)=>p.object,C::Paste(p)=>p.object,
            C::Scroll(p)=>p.object,C::Send(p)=>p.object,C::Settings(p)=>p.object,C::Wheel(p)=>p.object,
            _=>return false,
        };
        self.objects.get(&object).is_some_and(|view|view.owned&&self.client.allows(&self.helper,&self.helper.native().borrow(),view.key.pane))
    }
    #[cfg(feature="local")]
    fn owns_release(&self,id:u16,p:&[u8])->bool{id==commands::PtyClose::ID&&api::PtyCloseParams::decode(p).is_some_and(|p|self.objects.contains_key(&p.object))}
    #[cfg(feature="local")]
    fn call(&mut self,call:u64,id:u16,p:&[u8],now:u64,out:&mut Out){
        if id!=commands::PtyClose::ID&&api::Command::read(PART,id,p).is_some()&&!self.owns_terminal(id,p){return out.error(0,call,"permission_denied: this pty request is outside the owned login")}
        let result=if matches!(id,commands::PtyHave::ID|commands::PtyGetHashes::ID|commands::PtyCancel::ID){match api::Command::read(PART,id,p){Some(api::Command::Pty(c))=>{self.sync(requested(c).expect("recovery command"),now,out);Ok(())},_=>Err("pty params do not read".into())}}else{self.command(call,id,p)};
        self.values(now,out);if result.is_err()||!self.pastes.contains_key(&call){out.result(0,call,result.map_or_else(Outcome::Error,|()|Outcome::Ok(Vec::new())));}
    }
    fn relay(&mut self,e:Envelope,now:u64,out:&mut Out)->Option<Envelope>{self.receiver.silent=out.peer!=Peer::App;self.receiver.fills=out.peer==Peer::App;let e=self.receiver.relay(e,now);out.password_routes=self.receiver.password_routes();out.envelopes.extend(self.receiver.draw(now));e}
    fn heard(&mut self,route:u64,e:Envelope,now:u64,out:&mut Out)->Vec<Envelope>{let heard=self.receiver.heard(route,e,now);for (route,why) in std::mem::take(&mut self.receiver.faults){out.fault(route,why);}out.password_routes=self.receiver.password_routes();heard.into_iter().filter(|e|!matches!(e,Envelope::Result(_))).collect()}
    #[cfg(feature="local")] fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)>{ self.helper.native().borrow().descriptors() }
    fn deadline(&self,now:u64)->Option<u64>{
        #[cfg(feature="local")] {
            // Slow connection mode: when a view's waiting state holds its pane.
            let holds=self.holding.1.map(|after|self.objects.values().filter(|v|!v.ended&&!self.holding.0.contains(&v.key.pane)).filter_map(move|v|v.held.map(|since|since.saturating_add(after)))).into_iter().flatten();
            return self.helper.native().borrow().deadline(now).into_iter().chain(self.objects.values().filter(|v|!v.paused).filter_map(|v|v.resend.deadline())).chain(self.receiver.deadline()).chain(holds).min()
        }
        #[cfg(not(feature="local"))] {let _=now;self.receiver.deadline()}
    }
    #[cfg(feature="local")] fn begin(&mut self){self.helper.native().borrow_mut().begin();}
    #[cfg(feature="local")]
    fn step(&mut self,now:u64,_ready:&[(bool,bool)],out:&mut Out)->std::io::Result<()>{
        #[cfg(feature="local")] {self.helper.native().borrow_mut().step(now)?;self.pasted(out);self.values(now,out);}
        out.envelopes.extend(self.receiver.draw(now));self.receiver.recover(now,|r,c,p|out.call(r,PART,c,p));self.receiver.fill(|r,c,p|out.call(r,PART,c,p));Ok(())
    }
    fn end(&mut self,_now:u64){#[cfg(feature="local")] {let owner=self.helper.native();let mut native=owner.borrow_mut();native.hold(self.client.source,Default::default());self.holding.0.clear();for v in self.objects.values(){if let Some(p)=native.panes.get_mut(&v.key.pane){p.leases=p.leases.checked_sub(1).expect("native view owns a lease");}}let sources=self.objects.values().map(|view|view.source).chain(self.pastes.values().map(|(_,source)|*source)).collect::<std::collections::BTreeSet<_>>();for source in sources{for pane in native.panes.values_mut(){pane.forget_input(source);}if let Some(herdr)=&mut native.herdr{herdr.forget_inputs(source);}}self.objects.clear();self.images.borrow_mut().clear();self.pastes.clear();}self.receiver=Receiver::default();}
}
