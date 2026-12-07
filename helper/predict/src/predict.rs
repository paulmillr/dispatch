//! Absolute-cell overlays on the authoritative screen, confirmed or taken back against later states.
//! Input evidence and reconciliation are independent of drawing; the screen is only read.
//! The model, context/password rules, input-log contract and measured limits are specified in README.md.

use crate::edit::{Edit, Limit, Status, blank, edit, hint, mend, shown, shows, text};
use crate::input::{Action, History, Key, decode};
pub(crate) use crate::{Config, Stats};
use crate::Input;
#[cfg(test)]
use crate::Write;
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use term::{Attr, Display, Line, Row, Snapshot, Style, Underline};

/// Kinds that back off apart: text at the end of the text, text inserted, a deletion, a cursor move.
const KINDS: usize = 4;
/// Confirmations a kind can be made to wait for, at most.
const PATIENCE: u32 = 64;
/// Not sent yet.
const UNSENT: u64 = u64::MAX;
/// Prompts remembered, at most.
const PROMPTS: usize = 32;

struct Guess {
    key: Key,
    kind: usize,
    /// A visible character drawn where nothing like it was: confirming it shows that the program echoes.
    evidence: bool,
    /// Its row: the buffer (alternate or not) and identity; where typing began on it.
    alt: bool,
    row: u64,
    start: usize,
    before: Line,
    edit: Edit,
    /// The cursor's column before.
    from: usize,
    context: u64,
    drawn: bool,
    /// Rejected by a row limit; forgetting that row's guard cannot validate this guess.
    blocked: bool,
    /// Passed the echo/backoff gate: reconciliation evidence independent of the spatial drawing limit.
    ready: bool,
    /// Exclusive input-log boundary of the state this guess was made on.
    since: u64,
}

struct Context {
    id: u64,
    size: (u16, u16),
    alt: bool,
    row: u64,
    /// Where typing began, and the row as it was then (left of `start` must stay as it is).
    start: usize,
    prefix: Line,
    /// Takes new guesses; the program echoes in it; where the program last put the cursor for a guess.
    open: bool,
    echoing: bool,
    rest: usize,
}

/// Why guesses are taken back: the program did otherwise (their kind backs off), their context ended, their row left.
#[derive(PartialEq)]
enum Why {
    Wrong,
    Late,
    Ended,
    Gone,
    Shared,
    Unknown,
}

pub struct Predict {
    config: Config,
    /// The newest state's display, the cursor's row, and a fingerprint of the shown buffer (taken from every state:
    /// states made from different bases can share a version).
    base: Option<(Display, Row, u64)>,
    guesses: Vec<Guess>,
    /// Keys not guessed, in order (after every guess).
    waiting: Vec<Key>,
    context: Option<Context>,
    /// Also advanced by barriers, so old feedback cannot teach a new context's row limit.
    contexts: u64,
    /// Prompts that echoed (buffer, column, the text left of it), newest last; the row the cursor was on when the last
    /// barrier key was typed and the screen then (a key that may change what the program does with the next ones without
    /// showing it).
    prompts: Vec<(bool, usize, String)>,
    barrier: Option<(u64, u64)>,
    /// Waiting keys include guesses taken back: typed where the program may have done otherwise with them.
    requeued: bool,
    sent: u64,
    ack: u64,
    /// Keys' time from typed to acknowledged (a moving average).
    trip: u64,
    need: [u32; KINDS],
    streak: [u32; KINDS],
    shown: usize,
    stats: Stats,
    history: Option<History>,
    limit: Option<Limit>,
}

impl Predict {
    pub fn new(config: Config) -> Predict {
        Predict {
            config, base: None, guesses: Vec::new(), waiting: Vec::new(), context: None, contexts: 0, prompts: Vec::new(), barrier: None, requeued: false,
            sent: 0, ack: 0, trip: 0,
            need: [0; KINDS], streak: [0; KINDS], shown: 0, stats: Stats::default(), history: None, limit: None,
        }
    }

    /// The pane's foreground program changed: forget its hypotheses and learning, keeping this connection's input
    /// coordinates, log boundary, latency estimate and lifetime counters. Observe the new program's state next.
    pub fn reset(&mut self) {
        let old = std::mem::replace(self, Predict::new(self.config.clone()));
        (self.sent, self.ack, self.trip, self.history) = (old.sent, old.ack, old.trip, old.history);
        self.stats = Stats { gone: old.stats.gone + old.guesses.len() as u64, ..old.stats };
    }

    /// Bytes typed (as sent to the program: keys, pastes), at `now` (ms).
    pub fn input(&mut self, now: u64, bytes: &[u8]) {
        for action in decode(bytes) {
            self.stats.inputs += 1;
            let key = Key { action, typed: now, number: UNSENT, acked: None, input: self.stats.inputs };
            if !self.waiting.is_empty() || !self.guess(&key) {
                self.stats.waited += 1;
                self.wait(key);
            }
        }
        self.show();
    }

    /// Everything typed so far went out in the transport's unit `number` (a number not above the last one: nothing new).
    pub fn sent(&mut self, number: u64) {
        if number <= self.sent {
            return;
        }
        self.sent = number;
        let keys = self.guesses.iter_mut().map(|guess| &mut guess.key).chain(&mut self.waiting);
        for key in keys.filter(|key| key.number == UNSENT) {
            key.number = number;
        }
    }

    /// The newest complete pane state with the input log captured for that same state. Call again at `deadline`.
    pub fn observe(&mut self, now: u64, state: &Snapshot, input: Input<'_>) {
        let history = self.history.get_or_insert(History { written: self.ack, ..History::default() });
        let Some(changed) = history.observe(input) else { return };
        if changed { self.limit = None; }
        self.advance(now, state, input.written);
        if changed {
            if let Some(context) = &mut self.context { (context.open, context.echoing) = (false, false); }
            self.barrier = self.base.as_ref().map(|base| (base.1.id, base.2));
            self.show();
        }
    }

    /// The server's newest state, and the newest number it had processed when it made it. Call again at `deadline`.
    pub fn update(&mut self, now: u64, state: &Snapshot, ack: u64) {
        assert!(self.history.is_none(), "use observe after selecting input-log mode");
        self.advance(now, state, ack);
    }

    fn advance(&mut self, now: u64, state: &Snapshot, ack: u64) {
        self.ack = self.ack.max(ack);
        let display = &state.frame.display;
        let rows = &state.buffers[usize::from(display.alt)];
        // Another size rewraps rows: their lines are gone where they were guessed. Another buffer leaves them be.
        if self.context.as_ref().is_some_and(|c| c.size != (display.cols, display.rows)) {
            self.limit = None;
            self.undo(0, Why::Gone);
        }
        for key in self.guesses.iter_mut().map(|guess| &mut guess.key).filter(|key| key.acked.is_none() && key.number <= self.ack) {
            key.acked = Some(now);
            self.trip = (self.trip * 7 + now.saturating_sub(key.typed)) / 8;
        }
        let cursor = (rows[usize::from(display.y)].id, usize::from(display.x));
        // A line drawn again on another row (an agent's input box moving as what is above it grows): where the guess's
        // own row is still there without the guessed line (from its start through the guess), the cursor's row showing
        // it is that line. Guesses and the context follow it.
        if let Some(guess) = self.guesses.first().filter(|g| g.alt == display.alt) {
            let to = guess.edit.span.1;
            let holds = |line: &Line, on: &Line| on.cells.len() == line.cells.len() && (0..to).all(|x| shows(on, x, line, x));
            let line = |on: &Line| holds(&guess.before, on) || holds(&guess.edit.after, on);
            let old = rows.iter().find(|row| row.id == guess.row).map(|row| &row.line);
            let left = old.is_some_and(|old| !line(old));
            let row = &rows[usize::from(display.y)];
            if left && row.id != guess.row && line(&row.line) {
                let now = row.id;
                let was = guess.row;
                for guess in self.guesses.iter_mut().filter(|g| g.row == was) {
                    guess.row = now;
                }
                if let Some(context) = self.context.as_mut().filter(|c| c.row == was) {
                    context.row = now;
                }
                if let Some(limit) = self.limit.as_mut().filter(|limit| limit.row == was) { limit.row = now; }
            }
        }
        let barrier = self.waiting.iter().any(|key| key.action == Action::Barrier);
        let status: Vec<Status> = self.guesses.iter().enumerate().map(|(at, guess)| {
            let cursor = (guess.alt == display.alt).then_some(cursor);
            let status = judge(guess, &state.buffers[usize::from(guess.alt)], cursor, at == 0, barrier);
            if self.history.is_some() && guess.key.number > self.ack && status == Status::Confirmed { Status::Waiting } else { status }
        }).collect();
        if let Some(last) = status.iter().rposition(|status| *status == Status::Confirmed) {
            for (guess, status) in self.guesses.drain(..=last).zip(&status) {
                self.stats.confirmed += 1;
                self.stats.early += u64::from(guess.drawn);
                self.streak[guess.kind] += 1;
                if let Some(context) = self.context.as_mut().filter(|c| c.id == guess.context) {
                    context.echoing |= guess.evidence && *status == Status::Confirmed;
                    context.rest = guess.edit.x;
                    if context.echoing {
                        let prompt = (context.alt, context.start, text(&context.prefix, 0..context.start));
                        if prompt.2.chars().any(|c| c != ' ') && !self.prompts.contains(&prompt) {
                            self.prompts.push(prompt);
                            self.prompts.drain(..self.prompts.len().saturating_sub(PROMPTS));
                        }
                    }
                }
            }
        }
        // Keys are processed in order: the first guess left is judged, the later ones (built on it) wait behind it.
        let first = (self.guesses.first(), status.get(status.len() - self.guesses.len()));
        if let (Some(guess), Some(status)) = first {
            let why = self.history.as_ref().and_then(|history| {
                if guess.since < history.other { Some(Why::Shared) }
                else if guess.since < history.gap { Some(Why::Unknown) }
                else { None }
            });
            if let Some(why) = why {
                self.undo(0, why);
            } else if *status == Status::Gone {
                self.undo(0, Why::Gone);
            } else if guess.key.acked.is_some_and(|at| *status == Status::Conflict || now >= at + self.grace()) {
                self.undo(0, if *status == Status::Conflict { Why::Wrong } else { Why::Late });
            }
        }
        if let Some(context) = &self.context {
            let mut places = self.guesses.iter().flat_map(|guess| [guess.from, guess.edit.x]).chain([context.rest]);
            let row = &rows[usize::from(display.y)];
            let kept = row.id == context.row && places.any(|x| x == cursor.1) && (0..context.start).all(|x| shows(&row.line, x, &context.prefix, x));
            if !kept {
                // Unproven probes may be built on what the program does not do here: requeue them on its real state.
                // Proven hypotheses keep being judged, whether drawn or hidden by a spatial limit.
                if !self.guesses.iter().any(|guess| guess.ready) {
                    self.undo(0, Why::Ended);
                }
                if let Some(context) = &mut self.context {
                    (context.open, context.echoing) = (false, false);
                }
            }
        }
        if self.context.as_ref().is_some_and(|c| !c.open) && self.guesses.is_empty() {
            self.context = None;
        }
        // Rows by identity and version: a row's version moves whenever its content changes (cheap; a change it misses
        // only keeps a barrier's hold).
        let mut screen = std::hash::DefaultHasher::new();
        rows.iter().for_each(|row| (row.id, row.version).hash(&mut screen));
        self.base = Some((display.clone(), rows[usize::from(display.y)].clone(), screen.finish()));
        if self.history.is_some() && self.waiting.iter().any(|key| key.number <= self.ack && key.action == Action::Barrier) {
            self.barrier = self.base.as_ref().map(|base| (base.1.id, base.2));
        }
        self.resume();
        self.show();
    }

    /// When a guess the state does not show yet runs out of time (call `update` then).
    pub fn deadline(&self) -> Option<u64> {
        self.guesses.iter().filter_map(|guess| guess.key.acked).map(|at| at + self.grace()).min()
    }

    /// How long after its ack a guess the state does not show yet may wait: `Config::grace`, and at least half the time
    /// keys take from typed to acknowledged (about a round trip: a late echo comes with a later state, and a mosh server
    /// sends states up to half a round trip apart).
    fn grace(&self) -> u64 {
        self.config.grace.max(self.trip / 2)
    }

    /// Borrows the newest state if no visible guess applies, otherwise draws on a copy.
    pub fn drawing<'a>(&self, base: &'a Snapshot) -> Cow<'a, Snapshot> {
        let alt = base.frame.display.alt;
        let rows = &base.buffers[usize::from(alt)];
        let mut drawing = Cow::Borrowed(base);
        for guess in self.guesses[..self.shown].iter().filter(|guess| guess.alt == alt) {
            let Some(y) = drawing_row(rows, guess) else { continue };
            self.draw_guess(drawing.to_mut(), y, guess);
        }
        drawing
    }

    /// Draws the guesses that may be drawn on `shown`, a copy of the newest state: their cells on their rows (found by
    /// identity; such a row's version is 0, a state the server never had) and the cursor where the last one leaves it.
    pub fn draw(&self, shown: &mut Snapshot) {
        let alt = shown.frame.display.alt;
        for guess in self.guesses[..self.shown].iter().filter(|guess| guess.alt == alt) {
            let Some(y) = drawing_row(&shown.buffers[usize::from(alt)], guess) else { continue };
            self.draw_guess(shown, y, guess);
        }
    }

    fn draw_guess(&self, shown: &mut Snapshot, y: usize, guess: &Guess) {
        let display = &mut shown.frame.display;
        let row = &mut shown.buffers[usize::from(display.alt)][y];
        let line = &mut row.line;
        let after = &guess.edit.after;
        for x in guess.edit.span.0..guess.edit.span.1 {
            line.cells[x] = line.adopt(after, after.cells[x]);
            if self.config.underline && !blank(line, x) {
                let mut attr = line.attr(line.cells[x]).clone();
                attr.style.set_underline(Underline::Single);
                line.cells[x].attr = line.intern(&attr, 0);
            }
        }
        mend(line, guess.edit.span);
        line.compact();
        row.version = 0;
        (display.x, display.y) = (guess.edit.x as u16, y as u16);
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The actions whose guesses `draw` draws (`Stats::inputs` when each was taken in).
    #[cfg(test)]
    pub(crate) fn drawn_inputs(&self) -> Vec<u64> {
        self.guesses[..self.shown].iter().map(|guess| guess.key.input).collect()
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> usize {
        self.guesses.len() + self.waiting.len()
    }

    /// A guess for `key` on the newest state and the guesses before it, in the open context (a new one at the cursor
    /// without), or false: without a state, for a barrier, or where `edit` cannot guess.
    fn guess(&mut self, key: &Key) -> bool {
        let Some((display, ..)) = &self.base else { return false };
        if key.action == Action::Barrier {
            return false;
        }
        // A new context starts on the state only when no key is on the way unseen in it.
        if !self.context.as_ref().is_some_and(|c| c.open) {
            if !self.guesses.is_empty() {
                return false;
            }
            self.open(usize::from(display.x));
        }
        let Some((display, row, _)) = &self.base else { return false };
        let context = self.context.as_ref().unwrap();
        let last = self.guesses.iter().rev().find(|guess| guess.context == context.id);
        let (line, x) = last.map_or((&row.line, usize::from(display.x)), |guess| (&guess.edit.after, guess.edit.x));
        // Typed text takes the text's attributes before it, or at the start the background under the cursor.
        let pen = if x > context.start {
            line.attr(line.cells[x - 1]).clone()
        } else {
            Attr { style: Style { bg: line.attr(line.cells[x]).style.bg, ..Style::default() }, link: None }
        };
        let action = &key.action;
        let Some(edit) = edit(line, x, context.start, action, &pen, self.config.profile) else { return false };
        let shown = (edit.span.0..edit.span.1).any(|at| !shows(line, at, &edit.after, at));
        let evidence = shown && matches!(action, Action::Text(text) if text.chars().any(|c| !c.is_whitespace()));
        let kind = match action {
            Action::Text(_) if edit.span.1 <= edit.x => 0,
            Action::Text(_) => 1,
            Action::Back | Action::Delete => 2,
            _ => 3,
        };
        let (alt, row, start, before, context) = (context.alt, context.row, context.start, line.clone(), context.id);
        let blocked = self.limit.as_ref().is_some_and(|limit| limit.blocks(alt, row, &before, &edit));
        let since = self.history.as_ref().map_or(0, |history| history.end);
        self.guesses.push(Guess { key: key.clone(), kind, evidence, alt, row, start, before, edit, from: x, context, drawn: false, ready: false, blocked, since });
        self.stats.guesses += 1;
        true
    }

    /// `key` waits (after any guess): the open context takes no more guesses.
    fn wait(&mut self, key: Key) {
        if let Some(context) = &mut self.context {
            context.open = false;
        }
        if key.action == Action::Barrier {
            self.contexts += 1;
            self.limit = None;
            self.barrier = self.base.as_ref().map(|base| (base.1.id, base.2));
        }
        self.waiting.push(key);
    }

    /// Takes back guess `at` and every later one (built on it): their keys wait; the context ends.
    fn undo(&mut self, at: usize, why: Why) {
        if let Some(first) = self.guesses.get(at).filter(|_| matches!(why, Why::Wrong | Why::Late)) {
            if why == Why::Wrong && first.drawn && self.history.is_some() && first.context == self.contexts {
                let x = first.from.min(first.edit.x).min(first.edit.span.0);
                if let Some(limit) = self.limit.as_mut().filter(|limit| limit.holds(first.alt, first.row, &first.before)) {
                    limit.x = limit.x.min(x);
                } else {
                    self.limit = Some(Limit { alt: first.alt, row: first.row, start: first.start, prefix: first.before.clone(), x });
                }
            }
            self.streak[first.kind] = 0;
            if first.ready {
                self.need[first.kind] = (self.need[first.kind] * 2).clamp(1, PATIENCE);
                // A prompt that echoed may not any more: it is learned again.
                if let Some(context) = self.context.as_ref().filter(|c| c.id == first.context) {
                    let prompt = (context.alt, context.start, text(&context.prefix, 0..context.start));
                    self.prompts.retain(|each| *each != prompt);
                }
            }
        }
        let keys: Vec<Key> = self.guesses.drain(at..).map(|guess| {
            let count = match (&why, guess.drawn) {
                (Why::Gone, _) => &mut self.stats.gone,
                (Why::Shared, true) => &mut self.stats.attributed,
                (Why::Shared, false) => &mut self.stats.hidden_attributed,
                (Why::Unknown, true) => &mut self.stats.unknown,
                (Why::Unknown, false) => &mut self.stats.hidden_unknown,
                (_, true) => &mut self.stats.undone,
                (_, false) => &mut self.stats.hidden,
            };
            *count += 1;
            guess.key
        }).collect();
        self.requeued |= !keys.is_empty();
        self.waiting.splice(0..0, keys);
        if let Some(context) = &mut self.context {
            (context.open, context.echoing) = (false, false);
        }
    }

    /// Waiting keys the server processed are done; once no guess and no barrier is left on the way (the newest state
    /// holds every key before the waiting ones), the rest is guessed on it in a new context, less what it already shows
    /// of them around the cursor (keys sent may show before their ack). Guessing goes on from there.
    fn resume(&mut self) {
        let ack = self.ack;
        self.waiting.retain(|key| key.number > ack);
        self.requeued &= !self.waiting.is_empty();
        if self.waiting.is_empty() || !self.guesses.is_empty() || self.waiting.iter().any(|key| key.action == Action::Barrier) {
            return;
        }
        let Some((display, row, _)) = &self.base else { return };
        let sent = self.waiting.iter().take_while(|key| key.number != UNSENT).count();
        let (shown, start) = if self.history.is_some() { (0, usize::from(display.x)) }
            else { shown(&row.line, usize::from(display.x), self.waiting[..sent].iter().map(|key| &key.action)) };
        self.open(start);
        for key in std::mem::take(&mut self.waiting).into_iter().skip(shown) {
            if !self.waiting.is_empty() || !self.guess(&key) {
                self.wait(key);
            }
        }
    }

    /// A new context at the newest state's cursor, typing begun at `start`. It echoes at once on a new line at a prompt
    /// that echoed: the same buffer, column and text left of where typing begins, a visible character in it, nothing
    /// but a hint right of the cursor (a key typed into the middle of a line, after Home or Tab, waits for the program to echo one),
    /// not on the row the last barrier key was typed on while the screen is as it was then (a prefix key, Escape: the
    /// program may take the next keys otherwise without showing it), not for keys guessed again after a guess was taken back (they were typed into what the
    /// program did instead, maybe into another program: `q` quitting a pager).
    fn open(&mut self, start: usize) {
        let Some((display, row, screen)) = &self.base else { return };
        let x = usize::from(display.x);
        let prompt = (display.alt, start, text(&row.line, 0..start));
        let fresh = (x..row.line.cells.len()).all(|at| blank(&row.line, at) || hint(&row.line, at));
        let unseen = self.barrier.is_some_and(|barrier| barrier == (row.id, *screen));
        let echoing = fresh && !self.requeued && !unseen && self.prompts.contains(&prompt);
        self.contexts += 1;
        let size = (display.cols, display.rows);
        let prefix = row.line.clone();
        self.context = Some(Context { id: self.contexts, size, alt: display.alt, row: row.id, start, prefix, open: true, echoing, rest: x });
    }

    /// Which guesses are drawn: the longest run from the first whose context echoes and whose kind has its confirmations.
    fn show(&mut self) {
        let context = self.context.as_ref().filter(|c| c.echoing).map(|c| c.id);
        let allowed = |guess: &Guess| Some(guess.context) == context && self.streak[guess.kind] >= self.need[guess.kind];
        let ready = self.guesses.iter().position(|guess| !allowed(guess)).unwrap_or(self.guesses.len());
        for guess in &mut self.guesses[..ready] { guess.ready = true; }
        for guess in &mut self.guesses {
            guess.blocked |= self.limit.as_ref().is_some_and(|limit| limit.blocks(guess.alt, guess.row, &guess.before, &guess.edit));
        }
        self.shown = self.guesses[..ready].iter().position(|guess| guess.blocked).unwrap_or(ready);
        for guess in self.guesses[..self.shown].iter_mut().filter(|guess| !guess.drawn) {
            guess.drawn = true;
            self.stats.drawn += 1;
        }
    }
}

fn drawing_row(rows: &[Row], guess: &Guess) -> Option<usize> {
    rows.iter().position(|row| row.id == guess.row).filter(|&y| rows[y].line.cells.len() == guess.edit.after.cells.len())
}

/// What the state shows of a guess: the cells it draws, the cells before it, or neither. A guess that changes no cell is
/// a cursor move, judged by where the cursor is, and one that changes nothing shown is confirmed once acked: both only
/// as the `first` guess left (the cursor passes the same column more than once; a later guess's cells confirm them).
/// `after`: a barrier key was typed after the guess.
fn judge(guess: &Guess, rows: &[Row], cursor: Option<(u64, usize)>, first: bool, after: bool) -> Status {
    let Some(row) = rows.iter().find(|row| row.id == guess.row).filter(|row| row.line.cells.len() == guess.before.cells.len()) else {
        return Status::Gone;
    };
    let (from, to) = guess.edit.span;
    // The line itself is not there any more (another line on this row, the screen overwritten or scrolled through):
    // what was left of where typing began is not there; or, a barrier key typed after the guess (Enter submitting a
    // prompt, Ctrl-U), it was emptied: the text typed before the guess is all blank.
    let typed = guess.start..from.max(guess.start);
    let emptied = after && typed.clone().all(|x| blank(&row.line, x)) && typed.clone().any(|x| !blank(&guess.before, x));
    if emptied || (0..guess.start).any(|x| !shows(&row.line, x, &guess.before, x)) {
        return Status::Gone;
    }
    let holds = |line: &Line| (from..to).all(|x| shows(&row.line, x, line, x));
    let (after, before) = if (from..to).any(|x| !shows(&guess.before, x, &guess.edit.after, x)) {
        (holds(&guess.edit.after), holds(&guess.before))
    } else if !first {
        (false, true)
    } else if guess.from != guess.edit.x {
        (cursor == Some((guess.row, guess.edit.x)), cursor == Some((guess.row, guess.from)) || cursor.is_none())
    } else {
        (guess.key.acked.is_some(), true)
    };
    if after { Status::Confirmed } else if before { Status::Waiting } else { Status::Conflict }
}

#[cfg(test)]
#[path = "predict.test.rs"]
mod tests;
