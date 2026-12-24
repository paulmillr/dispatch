//! Independent reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/core/src/system/capture/screen.rs`.
//! Original source SHA256: 9122b60fc9093edf64d06b0633c18655819e833cd0851b78ed71cdac27575429.
//! A terminal screen fed a stream's bytes (docs/replay.md, Scrub captures): a program that redraws only the cells that changed
//! jumps the cursor over cells already showing the right byte, so a needle it draws is whole on the screen and in no
//! run of bytes. It draws what the terminal that showed the stream drew (Ghostty, the app's and herdr's: its tests
//! compare with it, screen.fixtures): the stream's size, autowrap, scroll regions, insert and delete, the alternate
//! screen, origin mode, tab stops, wide characters, and the rewrap a resize does; escape sequences cut by pieces keep
//! their meaning. Each cell keeps the byte it shows and where that byte was written.
use std::collections::VecDeque;

mod width;
mod parse;
mod draw;
mod layout;
use layout::{cut,fit,joined,rewrap,unsplit};

/// A screen whose stream names no size: large, no autowrap, scrolling at its last row only.
pub const ROWS: usize = 256;
pub const COLS: usize = 1024;
/// Rows a sized screen keeps above itself: a resize that adds rows brings them back, as the terminal does (a resize
/// adds at most this many).
const HISTORY: usize = ROWS;

/// A line as drawn (a row and the rows it wraps into): its text (a blank is a space), each cell's writer and the bytes
/// written just before and after that writer in one run of text (no control or escape between: what text the cell's
/// byte belongs to); `row` is its first row, None for a line the piece took off the screen (scrolled out, deleted,
/// cleared).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line<P> {
    pub row: Option<usize>,
    pub text: Vec<u8>,
    pub cells: Vec<Option<P>>,
    pub links: Vec<(Option<u8>, Option<u8>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wide {
    No,
    Head,
    Tail,
    /// The last cell of a row a wide character did not fit in: no character, dropped by a rewrap.
    Spacer,
}

#[derive(Clone)]
struct Cell<P> {
    byte: u8,
    writer: Option<P>,
    wide: Wide,
    links: (Option<u8>, Option<u8>),
}

impl<P> Cell<P> {
    fn blank() -> Self {
        Self { byte: b' ', writer: None, wide: Wide::No, links: (None, None) }
    }
}

/// A row: its cells (blanks past the end), whether it wraps into the next row, whether a piece drew on it since it
/// was last returned.
#[derive(Clone)]
struct Row<P> {
    cells: Vec<Cell<P>>,
    wrapped: bool,
    drawn: bool,
}

impl<P> Row<P> {
    fn blank() -> Self {
        Self { cells: Vec::new(), wrapped: false, drawn: false }
    }
}

/// The cursor; `pending`: the last column was written and the next character wraps first.
#[derive(Clone, Copy, Default)]
struct Cursor {
    r: usize,
    c: usize,
    pending: bool,
    origin: bool,
}

/// Where the parser is between bytes: in text, an escape, its intermediates, a CSI (its bytes in `params`), a string
/// (OSC, DCS, ...) or its terminating ESC, a charset designation's last byte, or a UTF-8 character's later bytes.
#[derive(Clone, Copy)]
enum State {
    Ground,
    Esc,
    Intermediate,
    Csi,
    String { bell: bool },
    StringEsc { bell: bool },
    Designate,
    Utf8,
}

pub struct Screen<P> {
    /// The normal and the alternate buffer; `history`: rows scrolled off the normal one.
    buffers: [VecDeque<Row<P>>; 2],
    history: VecDeque<Row<P>>,
    alternate: bool,
    size: Option<(usize, usize)>,
    rows: usize,
    cols: usize,
    cursor: Cursor,
    /// Cursors saved by DECSC (per buffer) and by entering the alternate buffer with 1049.
    saved: [Cursor; 2],
    top: usize,
    bottom: usize,
    autowrap: bool,
    insert: bool,
    /// Tab stops a program set or cleared (HTS, TBC); None: every 8th column.
    tabs: Option<Vec<bool>>,
    /// The last character drawn (for REP): its byte, writer and width.
    last: Option<(u8, Option<P>, usize)>,
    /// The cell of the last character drawn while text runs on (no control or escape since).
    run: Option<(usize, usize)>,
    state: State,
    params: Vec<u8>,
    /// A UTF-8 character being read: its bytes so far and its first byte's writer.
    utf8: (Vec<u8>, Option<P>),
    /// Lines the current piece took off the screen.
    gone: Vec<Line<P>>,
}

impl<P: Clone> Default for Screen<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Clone> Screen<P> {
    /// A screen of a stream whose size is not known (yet).
    pub fn new() -> Self {
        let mut screen = Self {
            buffers: [VecDeque::new(), VecDeque::new()],
            history: VecDeque::new(),
            alternate: false,
            size: None,
            rows: ROWS,
            cols: COLS,
            cursor: Cursor::default(),
            saved: [Cursor::default(); 2],
            top: 0,
            bottom: ROWS - 1,
            autowrap: true,
            insert: false,
            tabs: None,
            last: None,
            run: None,
            state: State::Ground,
            params: Vec::new(),
            utf8: (Vec::new(), None),
            gone: Vec::new(),
        };
        screen.reset();
        screen
    }

    pub fn sized(rows: usize, columns: usize) -> Self {
        let mut screen = Self::new();
        screen.resize(rows, columns);
        screen
    }

    /// The terminal's new size: the normal buffer rewraps its lines (wrapped rows join, rows past the width wrap) and
    /// keeps the cursor's row on the screen (blank rows below it go first, then rows above it, into the history; rows
    /// added come back from the history), the alternate buffer is cut; the scroll region becomes the whole screen.
    pub fn resize(&mut self, rows: usize, columns: usize) {
        let (rows, columns) = (rows.max(1), columns.max(1));
        self.run = None;
        let main = if self.alternate { self.saved[1] } else { self.cursor };
        let (history, _) = rewrap(self.history.drain(..).collect(), None, self.cols, columns);
        let (mut screen, main) = rewrap(self.buffers[0].drain(..).collect(), Some(main), self.cols, columns);
        let (mut history, mut main): (VecDeque<Row<P>>, Cursor) = (history.into(), main.unwrap_or_default());
        fit(&mut screen, &mut main, rows, Some(&mut history));
        while history.len() > HISTORY {
            history.pop_front();
        }
        (self.history, self.buffers[0]) = (history, screen.into());
        let mut alternate: Vec<Row<P>> = self.buffers[1].drain(..).collect();
        let used = !alternate.is_empty();
        for row in alternate.iter_mut() {
            cut(&mut row.cells, columns);
            row.wrapped = false;
        }
        let mut other = if self.alternate { self.cursor } else { self.saved[1] };
        fit(&mut alternate, &mut other, rows, None);
        if used {
            self.buffers[1] = alternate.into();
        }
        if self.alternate {
            self.cursor = other;
        }
        (self.size, self.rows, self.cols, self.top, self.bottom) = (Some((rows, columns)), rows, columns, 0, rows - 1);
        self.tabs = None;
        let clamp = |cursor: Cursor| Cursor { r: cursor.r.min(rows - 1), c: cursor.c.min(columns - 1), pending: false, ..cursor };
        if self.alternate {
            (self.saved[1], self.cursor) = (clamp(main), clamp(self.cursor));
        } else {
            self.cursor = clamp(main);
        }
        self.saved[0] = clamp(self.saved[0]);
    }

    /// Feeds a piece (its byte i written at `at(i)`): each line it takes off the screen goes to `gone` as it goes (a
    /// piece can be megabytes); returns the lines it drew on.
    pub fn feed(&mut self, bytes: &[u8], at: &dyn Fn(usize) -> P, gone: &mut dyn FnMut(Line<P>)) -> Vec<Line<P>> {
        for (index, byte) in bytes.iter().enumerate() {
            self.step(*byte, &|| at(index));
            self.gone.drain(..).for_each(&mut *gone);
        }
        let mut out = Vec::new();
        let starts: Vec<usize> = (0..self.rows).filter(|row| self.rows()[*row].drawn).map(|row| self.start(row)).collect();
        for row in starts.iter().copied().collect::<std::collections::BTreeSet<_>>() {
            out.push(self.line(row));
        }
        for row in self.rows_mut() {
            row.drawn = false;
        }
        out
    }

    /// Every line of the shown buffer holding a written cell (tests).
    pub fn lines(&self) -> Vec<Line<P>> {
        (0..self.rows).filter(|row| *row == self.start(*row)).map(|row| self.line(row))
            .filter(|line| line.cells.iter().any(Option::is_some)).collect()
    }

    fn rows(&self) -> &VecDeque<Row<P>> {
        &self.buffers[usize::from(self.alternate)]
    }

    fn rows_mut(&mut self) -> &mut VecDeque<Row<P>> {
        &mut self.buffers[usize::from(self.alternate)]
    }

    /// The first row of the line holding `row`.
    fn start(&self, mut row: usize) -> usize {
        while row > 0 && self.rows()[row - 1].wrapped {
            row -= 1;
        }
        row
    }

    fn line(&self, row: usize) -> Line<P> {
        joined(self.rows().iter().skip(row), self.cols, Some(row))
    }

}

/// The cells a code point takes: 0 (combining, format), 2 (East Asian wide or full width) or 1.
pub fn columns(point: u32) -> usize {
    let inside = |table: &[(u32, u32)]| table.binary_search_by(|(first, last)| {
        if *last < point { std::cmp::Ordering::Less } else if *first > point { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }
    }).is_ok();
    if inside(width::ZERO) { 0 } else if inside(width::WIDE) { 2 } else { 1 }
}
