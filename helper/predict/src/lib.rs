//! Local echo ("prediction") for a terminal whose screen comes from a server: typed keys are drawn at once on a copy of
//! the server's newest state and later confirmed by the server's own screen or taken back (README.md).

mod edit;
mod input;
mod predict;

pub use edit::{Edit, edit, plain};
pub use input::{Action, decode};
pub use predict::Predict;
use term::Profile;

#[derive(Clone, Debug)]
pub struct Config {
    /// How the server's terminal lays out text (widths, clusters): its profile.
    pub profile: Profile,
    /// How long after its ack a guess the state does not show yet stays at least (ms; at least half a round trip too).
    pub grace: u64,
    /// Drawn guesses are underlined.
    pub underline: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config { profile: Profile::GHOSTTY, grace: 250, underline: false }
    }
}

/// Counts since the start: actions typed, those not guessed when typed, guesses, guesses drawn before the server showed
/// them, confirmed, confirmed after being drawn (shown a round trip early), drawn then taken back (a visible
/// misprediction), never drawn and taken back, gone with their row.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Stats {
    pub inputs: u64,
    pub waited: u64,
    pub guesses: u64,
    pub drawn: u64,
    pub confirmed: u64,
    pub early: u64,
    pub undone: u64,
    pub hidden: u64,
    /// Guesses whose line left the screen (scrolled away or drawn over by the output that followed, rewrapped by a new
    /// size) before a state showed them.
    pub gone: u64,
    /// Drawn guesses taken back across another viewer's input, excluded from application-miss learning.
    pub attributed: u64,
    pub hidden_attributed: u64,
    /// Taken back across a gap in the input log: no cause is known and nothing is learned.
    pub unknown: u64,
    pub hidden_unknown: u64,
}

/// One completed write in a pane's ordered log. `end` is exclusive in its source's stream; the caller maps the
/// source incarnation to `own`. No key bytes or their contents belong in this log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Write {
    pub own: bool,
    pub end: u64,
}

/// A frame's input-log suffix and exact own-written checkpoint. Positions start at zero; `start + writes.len()` is
/// the frame's exclusive log boundary. A start beyond the previous boundary explicitly announces missing history.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub start: u64,
    pub written: u64,
    pub writes: &'a [Write],
}

#[cfg(test)]
mod session;
#[cfg(test)]
mod sim;
