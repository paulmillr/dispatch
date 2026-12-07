//! A row after one action, as a line editor echoes it: typed text overwrites blank cells (the end of the text, a fake
//! cursor, padding up to a border) or is inserted, the text right of it moving into the first gap; a deletion closes up
//! the text up to its gap; a cursor move goes by a character. The cells are written by the term crate's own terminal
//! (one row, the server's profile), so widths, wide characters and clusters are the server terminal's. `None` where a
//! guess is not reliable: the right margin (programs and terminals wrap their own ways, a wide character more so), text
//! of no width (a combining mark alone changes the character before it), left of where typing began (a prompt is not
//! the user's text), right past the end of the text.

use crate::input::Action;
use term::{Attr, CLUSTER, Color, Config, Display, Frame, Line, Meta, Profile, Row, Snapshot, Term, Wide, flag};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edit {
    pub after: Line,
    /// The cells that changed and the typed ones: [from, to).
    pub span: (usize, usize),
    /// The cursor's column after.
    pub x: usize,
}

/// A visible conflict's first column, kept across rollback on this row while its prompt prefix is unchanged.
pub(crate) struct Limit {
    pub alt: bool,
    pub row: u64,
    pub start: usize,
    pub prefix: Line,
    pub x: usize,
}

impl Limit {
    pub fn holds(&self, alt: bool, row: u64, line: &Line) -> bool {
        self.alt == alt && self.row == row && self.prefix.cells.len() == line.cells.len()
            && (0..self.start).all(|at| shows(line, at, &self.prefix, at))
    }

    pub fn blocks(&self, alt: bool, row: u64, line: &Line, edit: &Edit) -> bool {
        self.holds(alt, row, line) && edit.span.1.max(edit.x) > self.x
    }
}

#[derive(PartialEq)]
pub(crate) enum Status {
    Confirmed,
    Waiting,
    Conflict,
    /// Its line left the screen (scrolled away, cleared, drawn over): nothing can be told of it.
    Gone,
}

/// Blank cells that end a line editor's text: typed text rarely holds this many spaces in a row, the padding of a box
/// or a pane usually more. On the recorded sessions 3 to 8 guess alike; 2 cuts text at a double space (README).
const GAP: usize = 4;

/// `action` at column `x` of `line`. `start`: where typing began on this row; `pen`: attributes of typed text.
pub fn edit(line: &Line, x: usize, start: usize, action: &Action, pen: &Attr, profile: Profile) -> Option<Edit> {
    // fast-path: printable ASCII onto blank cells (the end of the text) is those cells written, nothing else changes
    // (blank cells are narrow: no wide character or cluster is cut); `plain` writes them through a terminal.
    if let Action::Text(text) = action {
        let w = text.len();
        let ascii = text.bytes().all(|byte| (0x20..0x7f).contains(&byte));
        if ascii && x + w < line.cells.len() && (x..x + GAP.max(w)).all(|at| at >= line.cells.len() || blank(line, at)) {
            let mut after = line.clone();
            let attr = after.intern(pen, 0);
            for (cell, byte) in after.cells[x..x + w].iter_mut().zip(text.bytes()) {
                *cell = term::Cell { text: u32::from(byte), attr, wide: Wide::Narrow };
            }
            after.compact();
            return Some(Edit { after, span: (x, x + w), x: x + w });
        }
    }
    plain(line, x, start, action, pen, profile)
}

/// `edit` with every action written through a terminal (the reference the fast path is checked against).
#[doc(hidden)]
pub fn plain(line: &Line, x: usize, start: usize, action: &Action, pen: &Attr, profile: Profile) -> Option<Edit> {
    let cols = line.cells.len();
    let blank = |at: usize| blank(line, at);
    // The width of a character ending before column `at` (2 for a wide one), and of the one at `at`.
    let left = |at: usize| if line.cells[at - 1].wide == Wide::Tail { 2 } else { 1 };
    let right = |at: usize| if line.cells[at].wide == Wide::Wide { 2 } else { 1 };
    let rest = |from: usize| (from..cols).all(blank);
    let (bytes, to) = match action {
        Action::Text(text) => {
            let w = width(text, profile);
            let hints = (x..cols).take_while(|&at| hint(line, at)).count();
            if w == 0 || x + w >= cols {
                return None;
            }
            // Typed text replaces a hint (a placeholder, a suggestion) where it starts.
            if hints > 0 {
                return finish(line, x, x + w, format!("\x1b[{}G\x1b[{hints}X{text}", x + 1), action, pen, profile);
            }
            match gap(line, x).filter(|g| g + w <= cols)? {
                gap if gap == x => (format!("\x1b[{}G{text}", x + 1), x + w),
                gap => (format!("\x1b[{}G\x1b[{w}P\x1b[{}G\x1b[{w}@{text}", gap + 1, x + 1), x + w),
            }
        }
        Action::Back if x > start && x - left(x) >= start => (close(line, x - left(x), left(x)), x - left(x)),
        Action::Delete if rest(x) => (String::new(), x),
        Action::Delete => (close(line, x, right(x)), x),
        Action::Left if x > start && x - left(x) >= start => (String::new(), x - left(x)),
        Action::Right if !rest(x) && x + right(x) < cols => (String::new(), x + right(x)),
        _ => return None,
    };
    finish(line, x, to, bytes, action, pen, profile)
}

/// The edit `bytes` make (the cursor at `x`, ending at `to`, typed text taking `pen`), through a terminal.
fn finish(line: &Line, x: usize, to: usize, bytes: String, action: &Action, pen: &Attr, profile: Profile) -> Option<Edit> {
    let cols = line.cells.len();
    let mut after = if bytes.is_empty() {
        line.clone()
    } else {
        let mut term = scratch(line, x, profile);
        term.feed(bytes.as_bytes());
        if usize::from(term.frame().display.x) != to {
            return None;
        }
        term.snapshot().buffers[0].swap_remove(0).line
    };
    let typed = match action {
        Action::Text(_) => x..to,
        _ => x..x,
    };
    if !typed.is_empty() {
        let attr = after.intern(pen, 0);
        for cell in &mut after.cells[typed.clone()] {
            cell.attr = attr;
        }
        after.compact();
    }
    let changed: Vec<usize> = (0..cols).filter(|&at| !same(line, at, &after, at)).chain(typed).collect();
    let span = (changed.iter().min().copied().unwrap_or(x), changed.iter().max().map_or(x, |at| at + 1));
    Some(Edit { after, span, x: to })
}

/// Bytes deleting `w` cells at `at`: the text right of them up to its gap closes up, the rest of the row stays; the
/// cursor ends at `at`.
fn close(line: &Line, at: usize, w: usize) -> String {
    let cols = line.cells.len();
    match gap(line, at + w) {
        Some(gap) if gap < cols => format!("\x1b[{}G\x1b[{w}P\x1b[{}G\x1b[{w}@\x1b[{}G", at + 1, gap - w + 1, at + 1),
        _ => format!("\x1b[{}G\x1b[{w}P", at + 1),
    }
}

/// Where the text from `from` ends: the first column starting GAP blank cells, or the row's blank end.
fn gap(line: &Line, from: usize) -> Option<usize> {
    let cols = line.cells.len();
    (from..=cols).find(|&at| (at..(at + GAP).min(cols)).all(|each| blank(line, each)))
}

/// A cell drawn faint: a hint (a placeholder, a suggestion) typed text replaces, not text of the line.
pub fn hint(line: &Line, x: usize) -> bool {
    let cell = line.cells[x];
    cell.text != 0 && line.attr(cell).style.flags & flag::FAINT != 0
}

/// A cell showing nothing: erased, or a written space (a narrow one).
pub fn blank(line: &Line, x: usize) -> bool {
    let cell = line.cells[x];
    (cell.text == 0 || cell.text == u32::from(b' ')) && cell.wide == Wide::Narrow
}

/// Cells equal in what they show: text (a cluster by its text), width and attributes.
pub fn same(a: &Line, ax: usize, b: &Line, bx: usize) -> bool {
    let (ca, cb) = (a.cells[ax], b.cells[bx]);
    let text = if (ca.text | cb.text) & CLUSTER != 0 { a.text(ca) == b.text(cb) } else { ca.text == cb.text };
    text && ca.wide == cb.wide && a.attr(ca) == b.attr(cb)
}

/// Cells equal in text and width, an erased cell equal to a space (what a program echoing typed text decides; its
/// colors are its own).
pub fn shows(a: &Line, ax: usize, b: &Line, bx: usize) -> bool {
    let (ca, cb) = (a.cells[ax], b.cells[bx]);
    if blank(a, ax) || blank(b, bx) {
        return blank(a, ax) && blank(b, bx);
    }
    let text = if (ca.text | cb.text) & CLUSTER != 0 { a.text(ca) == b.text(cb) } else { ca.text == cb.text };
    text && ca.wide == cb.wide
}

/// Cells `text` takes on the server's terminal.
fn width(text: &str, profile: Profile) -> usize {
    // fast-path: printable ASCII is a cell per byte.
    if text.bytes().all(|byte| (0x20..0x7f).contains(&byte)) {
        return text.len();
    }
    let cols = text.chars().count() * 2 + 1;
    let mut term = scratch(&Line::new(cols, Color::Default), 0, profile);
    term.feed(text.as_bytes());
    usize::from(term.frame().display.x)
}

/// A terminal of one row showing `line`, the cursor at `x`.
fn scratch(line: &Line, x: usize, profile: Profile) -> Term {
    let cols = line.cells.len() as u16;
    let row = |line: Line| Row { id: 1, version: 1, line };
    let display = Display { cols, rows: 1, x: x as u16, visible: true, ..Display::default() };
    let blank = Line::new(usize::from(cols), Color::Default);
    let snapshot = Snapshot { frame: Frame { display, ..Frame::default() }, buffers: [vec![row(line.clone())], vec![row(blank)]], meta: Meta::default(), ..Snapshot::default() };
    Term::restore(Config { cols, rows: 1, scrollback: 0, profile, ..Config::default() }, &snapshot)
}

/// How many of `actions` (typed in order) `line` shows around column `x`, the most that do, and the column where their
/// text begins (`x` when none). Keys are played on an empty text (deleting or moving outside it: not played); the line
/// shows them when the text left of `x` ends with the played text before its cursor and the text from `x` starts with
/// the rest.
pub fn shown<'a>(line: &Line, x: usize, actions: impl IntoIterator<Item = &'a Action>) -> (usize, usize) {
    let (left, right) = (text(line, 0..x), text(line, x..line.cells.len()));
    let starts: Vec<(usize, usize)> = (0..=x).filter(|at| *at == x || !matches!(line.cells[*at].wide, Wide::Tail | Wide::Spacer))
        .scan(0, |len, at| {
            let start = (*len, at);
            *len += if at < x { text(line, at..at + 1).len() } else { 0 };
            Some(start)
        }).collect();
    let (mut typed, mut cursor, mut found) = (Vec::<char>::new(), 0, (0, x));
    for (count, action) in actions.into_iter().enumerate() {
        match action {
            Action::Text(text) => {
                typed.splice(cursor..cursor, text.chars());
                cursor += text.chars().count();
            }
            Action::Back if cursor > 0 => drop((typed.remove(cursor - 1), cursor -= 1)),
            Action::Delete if cursor < typed.len() => drop(typed.remove(cursor)),
            Action::Left if cursor > 0 => cursor -= 1,
            Action::Right if cursor < typed.len() => cursor += 1,
            _ => break,
        }
        let (before, after): (String, String) = (typed[..cursor].iter().collect(), typed[cursor..].iter().collect());
        let start = left.len().checked_sub(before.len()).and_then(|from| starts.iter().find(|s| s.0 == from));
        if let Some(start) = start.filter(|_| left.ends_with(&before) && right.starts_with(&after)) {
            found = (count + 1, start.1);
        }
    }
    found
}

/// The text cells `range` of `line` show (a wide character once, an erased cell as a space).
pub fn text(line: &Line, range: std::ops::Range<usize>) -> String {
    let cells = line.cells[range].iter().filter(|cell| !matches!(cell.wide, Wide::Tail | Wide::Spacer));
    cells.map(|&cell| if cell.text == 0 { " ".to_string() } else { line.text(cell) }).collect()
}

/// A wide character cut by a span's edge is made blank (half of one never shows).
pub fn mend(line: &mut Line, (from, to): (usize, usize)) {
    let cols = line.cells.len();
    if from > 0 && line.cells[from - 1].wide == Wide::Wide && line.cells[from].wide != Wide::Tail {
        line.erase(from - 1..from, Color::Default);
    }
    if to < cols && line.cells[to].wide == Wide::Tail && line.cells[to - 1].wide != Wide::Wide {
        line.erase(to..to + 1, Color::Default);
    }
}

#[cfg(test)]
#[path = "edit.test.rs"]
mod tests;
