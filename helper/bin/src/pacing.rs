//! Upstream aa2ec15 `notify.pace` (helper/core/src/helper/pacing.rs), on our link: a client that turns pacing on
//! (`chat.pace {ms}`) gets its lazy notifications held and released together, in order, with the next envelope it gets
//! anyway (a result, a pane's state, an urgent notification), on its next frame (any envelope it sends), or `ms` after
//! the first one was held, whichever comes first; past `LIMIT` held bytes they all go at once. Off on every link until
//! its client asks; nothing turns it on by itself (0.1.10's phone has no policy: Mobile/Hosts/HostSession.swift:99-107).
//!
//! Lazy: a chat list whose rows' busy and attention are as this object was last told (an agent's activity, preview,
//! title or time; upstream `agent.changed` with the same summary.waiting/busy; a row first told is compared with idle,
//! not asking); a chat listing or records of an object the client marked background (`chat.background`; upstream
//! chat.state / chat.records of a background subscription). Each is a whole value (state, last wins: mosh.md:126-130),
//! so a later one of the same object supersedes the held one. Everything else is urgent and goes at once, after what
//! is held: results, other parts' notifications, a gone value, UDP state pieces (which have their own recovery). A
//! multiplexer tree is never held (ours never resends an equal one to any client: parts/mux.rs State::observe).
use messages::api::{self, Envelope, notify};
use std::collections::{BTreeMap, BTreeSet};

/// The longest `chat.pace` interval (ms); more is invalid_input.
pub(crate) const MAX: u64 = 600_000;
/// Held bytes past which everything held goes at once.
pub(crate) const LIMIT: usize = 1 << 20;

/// A pacing request of the link's client, applied before the envelopes of the same pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pace {
    /// `chat.pace {ms}`: 0 turns pacing off and sends what is held.
    Interval(u64),
    /// `chat.background {object, background}` of an object the client has open (the chat part checks it).
    Background(u32, bool),
    /// A chat object closed: what was held for it and its mark go.
    Ended(u32),
}

/// A held value's object and notification kind: a later value of both supersedes it.
type Key = (u32, u16);

/// One link's pacing: off until `chat.pace` with a non-zero interval.
#[derive(Default)]
pub(crate) struct Pacing {
    interval: Option<u64>,
    /// Held envelopes, oldest first, each with what supersedes it.
    held: Vec<(Key, Envelope)>,
    /// When the first envelope now held was held.
    since: Option<u64>,
    /// Chat objects marked background. Kept while pacing is off.
    background: BTreeSet<u32>,
    /// What each chat list object was last told of each chat's row: busy, attention. Kept only while pacing is on.
    told: BTreeMap<u32, BTreeMap<u32, (bool, Option<String>)>>,
}

fn size(envelope: &Envelope) -> usize {
    match envelope { Envelope::Notify(n) => n.data.len(), _ => 0 }
}

impl Pacing {
    pub(crate) fn holding(&self) -> bool { !self.held.is_empty() }
    /// When what is held is due; None while nothing is held.
    pub(crate) fn deadline(&self) -> Option<u64> { Some(self.since?.saturating_add(self.interval?)) }
    /// One pass: the client's pacing requests, then what the parts produced (`out`), held or sent; `heard`: the client
    /// sent something this pass. What goes now, in order: what was held, then this pass's envelopes as produced.
    pub(crate) fn pass(&mut self, now: u64, heard: bool, paces: Vec<Pace>, out: Vec<Envelope>) -> Vec<Envelope> {
        let mut off = false;
        for pace in paces { off |= self.pace(pace); }
        if self.interval.is_none() {
            let mut sent = self.take();
            sent.extend(out);
            return sent;
        }
        let mut fresh: Vec<(Option<Key>, bool, Envelope)> = Vec::with_capacity(out.len());
        for envelope in out {
            let (key, lazy) = self.classify(&envelope);
            if let Some(key) = key {
                self.held.retain(|(held, _)| *held != key);
                fresh.retain(|(earlier, lazy, _)| !(*lazy && *earlier == Some(key)));
            }
            fresh.push((key, lazy, envelope));
        }
        let bytes = self.held.iter().map(|(_, e)| size(e)).chain(fresh.iter().filter(|(_, lazy, _)| *lazy).map(|(_, _, e)| size(e))).sum::<usize>();
        let due = self.deadline().is_some_and(|at| at <= now);
        if off || heard || due || bytes >= LIMIT || fresh.iter().any(|(_, lazy, _)| !lazy) {
            let mut sent = self.take();
            sent.extend(fresh.into_iter().map(|(_, _, e)| e));
            return sent;
        }
        self.held.extend(fresh.into_iter().map(|(key, _, e)| (key.expect("a lazy value names what supersedes it"), e)));
        if self.held.is_empty() { self.since = None } else { self.since.get_or_insert(now); }
        Vec::new()
    }
    /// True when pacing turned off: what is held goes.
    fn pace(&mut self, pace: Pace) -> bool {
        match pace {
            Pace::Interval(0) => { self.interval = None; self.told.clear(); return true }
            Pace::Interval(ms) => self.interval = Some(ms),
            Pace::Background(object, true) => { self.background.insert(object); }
            Pace::Background(object, false) => { self.background.remove(&object); }
            Pace::Ended(object) => {
                self.background.remove(&object);
                self.told.remove(&object);
                self.held.retain(|((held, _), _)| *held != object);
                if self.held.is_empty() { self.since = None; }
            }
        }
        false
    }
    fn take(&mut self) -> Vec<Envelope> {
        self.since = None;
        self.held.drain(..).map(|(_, e)| e).collect()
    }
    /// What `envelope` supersedes, and whether it is lazy.
    fn classify(&mut self, envelope: &Envelope) -> (Option<Key>, bool) {
        let Envelope::Notify(n) = envelope else { return (None, false) };
        if n.route != 0 { return (None, false) }
        let Some(api::Notify::Chat(value)) = api::Notify::read(n.part, n.notify, &n.data) else { return (None, false) };
        match value {
            notify::Chat::List(state) => {
                let key = Some((state.object, n.notify));
                let Some(list) = state.list else { self.told.remove(&state.object); return (key, false) };
                let rows: BTreeMap<u32, (bool, Option<String>)> = list.chats.into_iter().map(|row| (row.chat, (row.busy, row.attention))).collect();
                let before = self.told.insert(state.object, rows.clone()).unwrap_or_default();
                let idle = (false, None);
                (key, rows.keys().chain(before.keys()).all(|chat| rows.get(chat).unwrap_or(&idle) == before.get(chat).unwrap_or(&idle)))
            }
            notify::Chat::Listing(state) => (Some((state.object, n.notify)), state.listing.is_some() && self.background.contains(&state.object)),
            notify::Chat::Records(state) => (Some((state.object, n.notify)), state.records.is_some() && self.background.contains(&state.object)),
            _ => (None, false),
        }
    }
}

#[cfg(test)]
#[path = "pacing.test.rs"]
mod tests;
