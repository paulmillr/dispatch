//! The server's state (spec 7.3): a screen and the echo acknowledgment. The screen model is the caller's (`Screen`,
//! e.g. Dispatch's terminal crate): this module only carries it. A diff is items in stock order: echo acknowledgment,
//! resize, host bytes.

use super::item::{self, Item};
use crate::sync::{Invalid, State};

/// A terminal screen model, as far as the protocol needs one.
pub trait Screen: Clone + PartialEq {
    /// Columns and rows.
    fn size(&self) -> (u16, u16);
    /// Client role: the server changed the size (followed by a full redraw, spec 7.3).
    fn resize(&mut self, cols: u16, rows: u16);
    /// Client role: host output from the server, run through the emulator (spec 8.5, 8.6).
    fn feed(&mut self, host: &[u8]);
    /// Server role: host output that turns `base` into `self` on a stock client's emulator (spec 8.7, 8.8); `None`
    /// when the client's screen is unknown (a full redraw). When sizes differ the client has already taken the new
    /// size (a resize item comes first).
    fn draw(&self, base: Option<&Self>, out: &mut Vec<u8>);
}

#[derive(Debug, Clone, PartialEq)]
pub struct Terminal<S> {
    pub screen: S,
    /// Newest client state whose input the server processed at least 50 ms ago (spec 7.5).
    pub echo: u64,
    /// The client's copy is unknown: the server's state 0 (and empty states repeating it). The stock client builds its
    /// state 0 at its own size, so every diff from such a state starts with a resize and a full redraw (spec 7.4).
    unknown: bool,
}

impl<S> Terminal<S> {
    /// A state both sides know: the client's state 0.
    pub fn new(screen: S) -> Self {
        Self { screen, echo: 0, unknown: false }
    }

    /// The server's state 0.
    pub fn unknown(screen: S) -> Self {
        Self { screen, echo: 0, unknown: true }
    }

    /// The server changes the state: it is no longer state 0.
    pub(super) fn touch(&mut self) -> &mut Self {
        self.unknown = false;
        self
    }
}

impl<S: Screen> State for Terminal<S> {
    fn diff(&self, base: &Self, out: &mut Vec<u8>) {
        if self == base {
            return;
        }
        let mut items = Vec::new();
        if self.echo != base.echo {
            items.push(Item::Echo(self.echo));
        }
        if base.unknown || self.screen.size() != base.screen.size() {
            let (cols, rows) = self.screen.size();
            items.push(Item::Resize(cols, rows));
        }
        let mut host = Vec::new();
        self.screen.draw((!base.unknown).then_some(&base.screen), &mut host);
        if !host.is_empty() {
            items.push(Item::Bytes(host));
        }
        item::encode(&items, out);
    }

    /// Items in order; an echo acknowledgment below the base's is invalid (a stock client aborts on it).
    fn apply(&mut self, diff: &[u8]) -> Result<(), Invalid> {
        for i in item::decode(diff).map_err(|_| Invalid)? {
            match i {
                Item::Bytes(host) => self.screen.feed(&host),
                Item::Resize(cols, rows) => self.screen.resize(cols, rows),
                Item::Echo(n) if n < self.echo => return Err(Invalid),
                Item::Echo(n) => self.echo = n,
            }
        }
        Ok(())
    }
}
