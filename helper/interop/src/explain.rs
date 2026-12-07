//! What a recorded client screen shows, in terms of the server states the client had received by then.

use crate::screen::Grid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// No state received yet: the terminal before the client drew (local echo while it started, blank).
    Before,
    /// The newest state received.
    Latest,
    /// An older state: the newest not drawn yet.
    Older,
    /// A state received later: the client predicted the echo of what was typed, and the server confirmed it.
    Ahead,
    /// Caught mid-draw: every row is a row of the state shown before, the newest or the next one, a beginning of one
    /// of those rows, or blank; and some row is not yet the newest state's.
    Partial,
    Unexplained,
}

/// Row 0 is mosh-client's own notification bar ("mosh: Last contact ..."): it is left out of the comparison.
pub fn bar(shot: &Grid) -> bool {
    shot.rows.first().is_some_and(|row| row.iter().map(|c| c.0.as_str()).collect::<String>().starts_with("mosh: "))
}

/// The kind of a recorded screen (`shot`, its rows' recorded lengths) given the states received (time, grid), in order,
/// up to the moment of the recording (`at`).
pub fn explain(shot: &Grid, lengths: &[usize], at: u64, states: &[(u64, Grid)]) -> Kind {
    let skip = usize::from(bar(shot));
    let fits = |state: &Grid| state.rows.len() == shot.rows.len();
    let same = |state: &Grid| {
        fits(state) && state.cursor == shot.cursor && (skip..shot.rows.len()).all(|y| row_eq(&shot.rows[y], lengths[y], &state.rows[y]))
    };
    let Some(newest) = states.iter().rposition(|s| s.0 <= at) else { return Kind::Before };
    if same(&states[newest].1) {
        return Kind::Latest;
    }
    if states[..newest].iter().any(|s| same(&s.1)) {
        return Kind::Older;
    }
    if states[newest + 1..].iter().any(|s| same(&s.1)) {
        return Kind::Ahead;
    }
    let near: Vec<&Grid> = states[newest.saturating_sub(1)..states.len().min(newest + 2)].iter().map(|s| &s.1).filter(|s| fits(s)).collect();
    let partial = (skip..shot.rows.len()).all(|y| {
        let mine = &shot.rows[y][..lengths[y]];
        mine.iter().all(|c| c.0 == " ") || near.iter().any(|s| s.rows[y].starts_with(mine))
    }) && fits(&states[newest].1) && (skip..shot.rows.len()).any(|y| !row_eq(&shot.rows[y], lengths[y], &states[newest].1.rows[y]));
    if partial { Kind::Partial } else { Kind::Unexplained }
}

/// A recorded row (of which `length` characters were recorded) shows `state`: the recorded characters match in text and
/// style, and the state has nothing but spaces after them (their style is not recorded).
fn row_eq(recorded: &[(String, term::Style)], length: usize, state: &[(String, term::Style)]) -> bool {
    state.len() >= length && recorded[..length] == state[..length] && state[length..].iter().all(|c| c.0 == " ")
}
