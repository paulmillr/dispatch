//! A sender's side of the ack (Ask): the receiver's have-set acknowledges the newest root (or gone) sent, and until one
//! does it goes again, after a wait that doubles each time. The part gives the clock (`now`: its milliseconds since the
//! connection started) and, when its link measures one, the retransmission timeout.

use crate::{Command, Notify, complement, positions};
use messages::api::{StateGone, StateRoot};
use std::collections::BTreeMap;

/// The wait before the first estimate of a round trip exists (RFC 6298 2.1: an RTO of 1 s).
const FIRST: u64 = 1_000;
/// The longest wait (RFC 6298 2.5: a maximum of at least 60 s): a link back after a long loss syncs within it.
const LONGEST: u64 = 60_000;

/// Whether a have-set acknowledged the newest root sent for one state, and when to send it again if none does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resend {
    /// The link's retransmission timeout (ms), when it measures one; else `FIRST`.
    pub rto: Option<u64>,
    /// The link's smoothed round trip (ms), when it measures one (a screen's repair, `screen`).
    pub rtt: Option<u64>,
    /// Shared background-period factor; applied after bounding the backoff, including its maximum.
    pub factor: u64,
    /// The newest head sent while no have-set acknowledged it: a root and its count; a gone, as the have-set that holds
    /// no root names it (empty, no chunks): a gone is delivered like a root, not sent once and lost.
    root: Option<(Vec<u8>, u64)>,
    /// When anything went out for the state, and the last chunk.
    last: u64,
    chunk: Option<u64>,
    /// Roots sent again since the receiver was last heard.
    tries: u32,
    /// A screen's (a pane's state, sent once per change, `Resend::screen`): what the receiver lacks is sent at once, never
    /// left to the next change or the root's resend. The newest root sent, its count and when it went; when each chunk
    /// index went last; when a mixed replica was last sent the whole screen.
    screen: bool,
    newest: Option<(Vec<u8>, u64, u64)>,
    chunks: BTreeMap<u64, u64>,
    repaired: Option<u64>,
}

impl Default for Resend {
    fn default() -> Self {
        Self { rto: None, rtt: None, factor: 1, root: None, last: 0, chunk: None, tries: 0, screen: false, newest: None, chunks: BTreeMap::new(), repaired: None }
    }
}

impl Resend {
    /// A screen's (`screen` above): a state that changes often, each change sent once with only the chunks that changed,
    /// that a person is looking at. Its receiver's have-set comes a round trip after each root: one lacking a chunk of
    /// the newest root that went at least three quarters of a round trip ago is answered at once (the chunk was lost),
    /// and one holding a mix of screens (a chunk lost from an earlier one that no later change sent again) gets the whole
    /// newest screen (`State::repair`), at most once a round trip. Unlike a file's, its repair never waits for the next
    /// change, which may not come, nor for the root's resend a timeout later.
    pub fn screen() -> Self { Self { screen: true, ..Self::default() } }

    /// What `screen` waits on, ms: how long ago what the replica lacks must have gone to be lost rather than on its way
    /// (three quarters of a round trip: its have-set comes a round trip after the root it answers), and how often a
    /// mixed replica is sent the whole screen (a round trip). Before a round trip is measured, from the timeout.
    fn spans(&self) -> (u64, u64) {
        let rtt = self.rtt.unwrap_or(self.first() / 2).max(1);
        (rtt * 3 / 4, rtt)
    }

    /// Takes what went out for the state: a root or a gone waits for its ack (again, when it went before), anything
    /// sent puts the next resend a wait later.
    pub fn sent(&mut self, notify: &Notify, now: u64) {
        match notify {
            Notify::Root(StateRoot { root, count, .. }) => {
                self.root = Some((root.clone(), *count));
                if self.screen && self.newest.as_ref().is_none_or(|(last, ..)| last != root) {
                    self.newest = Some((root.clone(), *count, now));
                    self.chunks.retain(|index, _| *index < *count);
                }
            }
            Notify::Gone(StateGone { .. }) => self.root = Some((Vec::new(), 0)),
            Notify::Chunk(chunk) => {
                self.chunk = Some(now);
                if self.screen { self.chunks.insert(chunk.index, now); }
            }
            Notify::Hashes(_) => {}
        }
        self.last = now;
    }

    /// Takes a command the receiver sent; returns whether to answer it (`State::answer`). Any puts the wait back to the
    /// first (the receiver is reachable); the ack (the newest root, every chunk) ends the resends. A have-set less than a
    /// round trip after the last chunk went is not answered: what it lacks may be on the way (the head of a stream asks
    /// for one); if it is lost, the root goes again and the have-set that answers it is current.
    pub fn heard(&mut self, command: &Command, now: u64) -> bool {
        self.tries = 0;
        let Command::Have(have) = command else { return true };
        if let Some((root, count)) = &self.root && have.root == *root && complement(&have.held, *count as usize).is_empty() {
            self.root = None;
            return true;
        }
        if self.screen { return self.repair(have, now) }
        self.chunk.is_none_or(|chunk| now >= chunk.saturating_add(self.first().saturating_mul(self.factor)))
    }

    /// A screen's have-set that is not the ack (`screen`): whether to answer it now.
    fn repair(&mut self, have: &messages::api::StateHaveParams, now: u64) -> bool {
        let (lately, often) = self.spans();
        let Some((newest, count, went)) = &self.newest else { return true };
        if have.root == *newest {
            // The newest screen, some chunks lacking: lost, unless they went too lately to have come.
            return positions(&complement(&have.held, *count as usize)).all(|index| self.chunks.get(&(index as u64)).is_none_or(|at| now >= at + lately));
        }
        // The newest went lately: what the replica lacks may be on its way (a have-set it sent as the root came, before
        // the chunks; its ack of an older screen). Later, the replica heard the newest root (a replica replies only to
        // what it hears) and holds a mix: a chunk that changed was lost, and what it holds may hash to an older screen.
        if now < went + lately { return false }
        // A mix of screens: the whole newest one, once a round trip.
        let due = self.repaired.is_none_or(|at| now >= at + often);
        if due { self.repaired = Some(now) }
        due
    }

    /// When to send the root (or gone) again (none: acknowledged, or none sent).
    pub fn deadline(&self) -> Option<u64> { self.root.as_ref().map(|_| self.last + self.wait()) }

    /// Whether to send the root (or gone) again now (`State::announce`, or the gone, then `sent`): the wait doubles.
    pub fn poll(&mut self, now: u64) -> bool {
        let due = self.deadline().is_some_and(|at| now >= at);
        if due { (self.tries, self.last) = (self.tries + 1, now) }
        due
    }

    /// A round trip with margin: the link's measure, else the first estimate.
    fn first(&self) -> u64 { self.rto.unwrap_or(FIRST) }

    fn wait(&self) -> u64 {
        self.first().saturating_mul(1u64.checked_shl(self.tries).unwrap_or(u64::MAX)).min(LONGEST.max(self.first())).saturating_mul(self.factor)
    }
}

#[cfg(test)]
#[path = "resend.test.rs"]
mod tests;
