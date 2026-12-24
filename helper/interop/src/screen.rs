//! Dispatch's terminal (helper/term) as the protocol's screen model, and the form screens are compared in.

use crate::capture::Shot;
use std::cell::OnceCell;
use std::rc::Rc;
use term::{Answers, Config, Profile, Snapshot, Style, Target, Term, Wide, degrade, render};

/// A terminal shared until changed: the protocol keeps many states and compares them often. A state never changes
/// once shared (changing copies it), so its snapshot, and that snapshot as a stock client shows it, are made once.
#[derive(Clone)]
pub struct Screen(Rc<Inner>);

#[derive(Clone)]
struct Inner {
    term: Term,
    snapshot: OnceCell<Snapshot>,
    shown: OnceCell<Snapshot>,
}

impl Screen {
    fn new(config: Config) -> Screen {
        Screen(Rc::new(Inner { term: Term::new(config), snapshot: OnceCell::new(), shown: OnceCell::new() }))
    }

    /// A stock server's screen as a stock client models it (helper/protocol/ssp/spec.md 8.6): blank at this size.
    pub fn client(cols: u16, rows: u16) -> Screen {
        Screen::new(Config { cols, rows, scrollback: 0, profile: Profile::MOSH, ..Config::default() })
    }

    /// Dispatch's own terminal for a server's pty, blank at this size, reading program output as a stock server's
    /// does (`Profile::MOSH_SERVER`, helper/protocol/ssp/spec.md 8.6): every code point in a cell of its own with a stock
    /// server's widths, no grapheme clusters, so a stock client gets every code point the program printed where it
    /// expects it. It answers its program as a stock server does (`Answers::MOSH`): a program that learned of more
    /// would turn on what a stock client cannot follow.
    pub fn server(cols: u16, rows: u16) -> Screen {
        Screen::new(Config { cols, rows, scrollback: 0, answers: Answers::MOSH, profile: Profile::MOSH_SERVER, ..Config::default() })
    }

    pub fn term(&self) -> &Term {
        &self.0.term
    }

    /// The terminal, to change it (copied first while another state shares it).
    pub fn term_mut(&mut self) -> &mut Term {
        let inner = Rc::make_mut(&mut self.0);
        (inner.snapshot, inner.shown) = (OnceCell::new(), OnceCell::new());
        &mut inner.term
    }

    pub fn snapshot(&self) -> &Snapshot {
        self.0.snapshot.get_or_init(|| self.0.term.snapshot())
    }

    /// The snapshot as a stock client shows it.
    fn shown(&self) -> &Snapshot {
        self.0.shown.get_or_init(|| degrade(self.snapshot(), &Target::MOSH, &term::Colors::default().palette))
    }

    pub fn grid(&self) -> Grid {
        grid(self.snapshot())
    }
}

/// The same state shared, or the same version and content. A terminal's version moves on with every change it shows,
/// so other versions count as other states (a change undone costs at most one empty diff).
impl PartialEq for Screen {
    fn eq(&self, other: &Screen) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
            || self.0.term.version() == other.0.term.version() && self.snapshot().view() == other.snapshot().view()
    }
}

impl ssp::mosh::Screen for Screen {
    fn size(&self) -> (u16, u16) {
        let display = self.0.term.frame().display;
        (display.cols, display.rows)
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.term_mut().resize(cols, rows);
    }

    /// A client's copy answers nothing: the server's own terminal answered its program.
    fn feed(&mut self, host: &[u8]) {
        self.term_mut().feed(host);
    }

    /// For a stock client. The renderer models the receiver from what that client shows of the base: the base degraded
    /// to it (no alternate screen, ...), not the base itself, else the model and the client part ways on a resize and
    /// later bytes land elsewhere (pair.test.rs). The model takes a stock client's rules (`Profile::MOSH`).
    /// The same screen draws nothing (a state that only acknowledges input).
    fn draw(&self, base: Option<&Screen>, out: &mut Vec<u8>) {
        if base == Some(self) {
            return;
        }
        let config = Config { scrollback: 0, profile: Profile::MOSH, ..Config::default() };
        out.extend(render(base.map(Screen::shown), self.snapshot(), &Target::MOSH, &config));
    }
}

/// What a screen shows: per row of the shown buffer, each character's text (a blank cell as a space) and style; a wide
/// character once. With the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub rows: Vec<Vec<(String, Style)>>,
    pub cursor: (u16, u16),
}

impl Grid {
    /// A grid as text to read: each row that is not blank ("ROW: TEXT", trailing spaces left out) and its runs of
    /// styled characters ("ROW COLUMNS: STYLE"), then the cursor.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (y, row) in self.rows.iter().enumerate() {
            let text: String = row.iter().map(|c| c.0.as_str()).collect();
            if !text.trim_end().is_empty() {
                out.push(format!("{y}: {}", text.trim_end()));
            }
            let mut x = 0;
            while x < row.len() {
                let end = (x..row.len()).find(|&e| row[e].1 != row[x].1).unwrap_or(row.len());
                if row[x].1 != Style::default() {
                    out.push(format!("{y} {x}..{end}: {:?}", row[x].1));
                }
                x = end;
            }
        }
        out.push(format!("cursor {:?}", self.cursor));
        out
    }
}

pub fn grid(snapshot: &Snapshot) -> Grid {
    let display = &snapshot.frame.display;
    let rows = snapshot.buffers[usize::from(display.alt)].iter().map(|row| {
        let line = &row.line;
        line.cells.iter().filter(|c| !matches!(c.wide, Wide::Tail | Wide::Spacer)).map(|&c| {
            let text = line.text(c);
            (if text.is_empty() { " ".into() } else { text }, line.attr(c).style)
        }).collect()
    }).collect();
    Grid { rows, cursor: (display.x, display.y) }
}

/// A recorded screen as a grid, and how many characters of each row the recording holds (tmux leaves out trailing
/// spaces, whatever their style). The rows are one stream: tmux carries the pen from one row into the next. Read with a
/// stock client's rules: the screen is a mosh client's, and a row's text is its code points in order, which tmux may
/// lay out its own way (it joins some clusters a stock client keeps apart).
pub fn recorded(shot: &Shot) -> (Grid, Vec<usize>) {
    let (cols, rows) = shot.size;
    let config = Config { cols, rows, scrollback: 0, profile: Profile::MOSH, ..Config::default() };
    let mut term = Term::new(config.clone());
    term.feed(shot.rows.join("\r\n").as_bytes());
    let mut grid = grid(&term.snapshot());
    grid.cursor = shot.cursor;
    let lengths = shot.rows.iter().map(|row| {
        let mut one = Term::new(Config { rows: 1, ..config.clone() });
        one.feed(row.as_bytes());
        let line = &one.snapshot().buffers[0][0].line;
        let written = (0..line.cells.len()).rev().find(|&x| line.written(x)).map_or(0, |x| x + 1);
        line.cells[..written].iter().filter(|c| !matches!(c.wide, Wide::Tail | Wide::Spacer)).count()
    }).collect();
    (grid, lengths)
}
