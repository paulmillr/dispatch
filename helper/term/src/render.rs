//! State back to bytes: `render(a, b, target)` gives what turns a terminal showing `a` (None: a new terminal) into one
//! showing `degrade(b, target)`, using only sequences the target draws as this crate does.
//!
//! The renderer drives a model of the receiver (a `Term` restored from `a`) and feeds it every byte it emits, so each
//! choice is made on the receiver's exact state, side effects included. It assumes, and leaves, the receiver's
//! unreplicated state as a new terminal has it (default pen, whole-screen scroll region, origin off, autowrap on, insert
//! off, G0 ASCII, no hyperlink open, grapheme clustering on).
//!
//! Sequences emitted (all of them; the `Target` flags pick among the optional ones):
//! - text (UTF-8; a wrapped row continues by printing past its last column; plain characters shown already may be
//!   printed again where that is shorter than moving past them), moves: CR, LF (never at the bottom margin), `CSI n C`,
//!   `CSI n G`, `CSI n d`, `CSI row;col H` (the shortest that gets there);
//!   `CSI ? 2027 l` / `h` around a character a clustering receiver would join to the one before (option `clusters`)
//! - `CSI Ps m` (from `0`: 1 2 3 4 4:k 5 7 8 9 53, 30-37 90-97 38;5;n 38;2;r;g;b, the same for 40/100/48, 58;5;n 58;2;r;g;b),
//!   `CSI 1 " q` / `CSI 0 " q` (protected cells)
//! - `OSC 8 ; id=ID ; URI ST`, `OSC 8 ; ; ST` (links)
//! - `CSI K` (to the end of the row), `CSI @` (the empty last cell of a wrapped row), `CSI 2 J` (when the size
//!   changed), `CSI n X` (option `erase_chars`)
//! - `CSI t;b r` + `CSI n S` / `CSI n T` (option `scroll`), `CSI n b` (option `repeat`)
//! - `CSI ? 47 h/l` (the other buffer), `CSI ? Pm h/l` (modes 1 5 25 66 67 1007 1035 1036 2004 1004 2026 5522, mouse 9 1000
//!   1002 1003, formats 1005 1006 1015 1016), `CSI = flags ; 1 u` (kitty keyboard), `CSI > 4 ; 2 m` / `CSI > 4 m`,
//!   `CSI > 1 s` / `CSI > 0 s` (shift with clicks), `CSI n SP q`
//! - `OSC 2 ; title ST`, `OSC 1 ; icon ST`, `OSC 7 ; url ST`, `OSC 4 ; i ; rgb:… ST`, `OSC 104 ; i ST`, `OSC 10/11/12 ; rgb:… ST`,
//!   `OSC 110/111/112 ST`, `OSC 22 ; NAME ST` (option `pointer`), `OSC 72 ; t=A ST`, `OSC 72 ; t=a ; TYPES ST`,
//!   `OSC 72 ; t=m : o=N ; TYPES ST` (option `drops`: a program's drop target and its answer)
//! - semantic prompts (option `prompts`): `OSC 133 ; P ; k=i ST` / `k=s` (a row's mark, and a pen writing a prompt),
//!   `OSC 133 ; C ST` (a row no longer one), `OSC 133 ; B ST` / `D ST` (a pen writing input / output),
//!   `OSC 133 ; A ; cl=… ST` / `click_events=… ST` (how a click in the prompt moves the cursor)
//! - the status apart (`Status::render`): `OSC 9 ; 4 ; STATE ; VALUE ST`, `OSC 7501 ; state=clear ST` and each record
//! - kitty graphics (option `graphics`): `APC G a=t,i,f,s,v,o,q=2,m ; base64 ST` (4096 characters a chunk),
//!   `APC G a=p,i,p,x,y,w,h,X,Y,c,r,z,U,C=1,q=2 ST`, `APC G a=d,d=i|I,i,q=2 ST`

use crate::cell::{Attr, CLUSTER, Cell, Color, DEFAULT, Line, Semantic, Style, Wide, flag, words};
use crate::degrade::{Shown, degraded};
use crate::graphics::Parts;
use crate::input::{MouseEvents, MouseFormat};
use crate::sync::{Display, Event, Meta, Replica, Row, Snapshot};
use crate::term::{Colors, Config, Term};

/// What a receiving terminal draws as this crate does: what it can show (state the renderer degrades to) and the
/// sequences it may be sent beyond the required ones.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Target {
    /// Colors: 0 the 16 named only, 1 the 256 palette, 2 direct (24-bit).
    pub colors: u8,
    /// Style flags it shows (`flag::*`, underline kinds as `flag::UNDERLINE`'s values it shows: `underlines`).
    pub flags: u16,
    /// Underline kinds beyond single (double, curly, dotted, dashed); single when not.
    pub underlines: bool,
    pub underline_color: bool,
    pub links: bool,
    pub alternate: bool,
    pub title: bool,
    pub icon: bool,
    pub cwd: bool,
    pub palette: bool,
    pub cursor_shape: bool,
    /// The replicated modes it keeps (a mask over `Modes` fields: `MODE_*`).
    pub modes: u32,
    /// SGR-pixels mouse reports (1016); without, SGR (1006).
    pub pixels: bool,
    /// A wide character meeting the last column leaves a spacer there and wraps (Ghostty); without, such rows are drawn
    /// with the last cell empty.
    pub spacer: bool,
    /// Longest title and icon name it keeps, in characters.
    pub title_limit: usize,
    /// It joins grapheme clusters as Ghostty does (mode 2027); without, it gives each code point its own width (from
    /// this crate's table) and a cluster whose code points add up to another width than its cell is degraded.
    pub clusters: bool,
    /// Its widths are a C library's wcwidth (`unicode::width`): a regional indicator takes one cell.
    pub wcwidth: bool,
    pub scroll: bool,
    pub erase_chars: bool,
    pub repeat: bool,
    /// It shows kitty graphics (images and placements); without, an image's area shows a label (`degrade`).
    pub graphics: bool,
    /// It keeps semantic prompts (OSC 133: cells' semantic content, rows' prompt marks, the pen's, prompt clicks).
    pub prompts: bool,
    /// It shows the pointer shape a program asks for (OSC 22).
    pub pointer: bool,
    /// It shows the progress (OSC 9;4) and status records (OSC 7501) programs report (`Status::render`).
    pub status: bool,
    /// It takes drops for programs (kitty's drag and drop protocol, OSC 72).
    pub drops: bool,
}

pub const MODE_CURSOR_KEYS: u32 = 1;
pub const MODE_KEYPAD: u32 = 2;
pub const MODE_BACKARROW: u32 = 4;
pub const MODE_ALT_ESC: u32 = 8;
pub const MODE_PASTE: u32 = 16;
pub const MODE_FOCUS: u32 = 32;
pub const MODE_MOUSE: u32 = 64;
pub const MODE_KITTY: u32 = 128;
pub const MODE_OTHER_KEYS: u32 = 256;
pub const MODE_REVERSE: u32 = 512;
pub const MODE_SYNC: u32 = 1024;
pub const MODE_VISIBLE: u32 = 2048;
pub const MODE_SCROLL: u32 = 4096;
pub const MODE_SHIFT: u32 = 8192;
pub const MODE_PASTE_EVENTS: u32 = 16384;
pub const MODE_NUMLOCK: u32 = 32768;

impl Target {
    /// This crate's parser (and Ghostty): everything.
    pub const FULL: Target = Target {
        colors: 2,
        flags: u16::MAX,
        underlines: true,
        underline_color: true,
        links: true,
        alternate: true,
        title: true,
        icon: true,
        cwd: true,
        palette: true,
        cursor_shape: true,
        modes: u32::MAX,
        pixels: true,
        spacer: true,
        title_limit: 1024,
        clusters: true,
        wcwidth: false,
        scroll: true,
        erase_chars: true,
        repeat: true,
        graphics: true,
        prompts: true,
        pointer: true,
        status: true,
        drops: true,
    };

    /// A stock mosh client (helper/protocol/ssp/spec.md 8.7, release 1.4.0): its emulator's colors, renditions and modes, no
    /// alternate screen, no hyperlinks; scroll regions, SU/SD and ECH but not REP. Application cursor keys are not
    /// synchronized (the server applies them to input).
    pub const MOSH: Target = Target {
        colors: 2,
        flags: flag::BOLD | flag::ITALIC | flag::UNDERLINE | flag::BLINK | flag::INVERSE | flag::INVISIBLE,
        underlines: false,
        underline_color: false,
        links: false,
        alternate: false,
        title: true,
        icon: true,
        cwd: false,
        palette: false,
        cursor_shape: false,
        modes: MODE_PASTE | MODE_FOCUS | MODE_MOUSE | MODE_REVERSE | MODE_VISIBLE,
        pixels: false,
        spacer: false,
        title_limit: 254,
        clusters: false,
        wcwidth: true,
        scroll: true,
        erase_chars: true,
        repeat: false,
        graphics: false,
        prompts: false,
        pointer: false,
        status: false,
        drops: false,
    };
}

/// The SGR sequence that sets the pen to `style`, from a reset.
fn sgr(style: &Style) -> String {
    let mut out = String::from("\x1b[0");
    for (bit, code) in [(flag::BOLD, "1"), (flag::FAINT, "2"), (flag::ITALIC, "3"), (flag::BLINK, "5"), (flag::INVERSE, "7"), (flag::INVISIBLE, "8"), (flag::STRIKE, "9"), (flag::OVERLINE, "53")] {
        if style.flags & bit != 0 {
            out += &format!(";{code}");
        }
    }
    match style.flags >> 8 & 7 {
        0 => {}
        1 => out += ";4",
        kind => out += &format!(";4:{kind}"),
    }
    for (value, base, bright, direct) in [(style.fg, 30, 90, 38), (style.bg, 40, 100, 48), (style.underline_color, 0, 0, 58)] {
        out += &match value {
            Color::Default => String::new(),
            Color::Index(index) if index < 8 && base > 0 => format!(";{}", base + u16::from(index)),
            Color::Index(index) if index < 16 && base > 0 => format!(";{}", bright + u16::from(index) - 8),
            Color::Index(index) => format!(";{direct};5;{index}"),
            Color::Rgb(r, g, b) => format!(";{direct};2;{r};{g};{b}"),
        };
    }
    out + "m"
}

/// An erased cell (no text, not part of a wide character).
fn empty(cell: Cell) -> bool {
    cell.text == 0 && cell.wide == Wide::Narrow
}

/// Cell `x` of `a` and cell `y` of `b` show the same (text, width, attributes).
fn same(a: &Line, x: usize, b: &Line, y: usize) -> bool {
    let (one, two) = (a.cells[x], b.cells[y]);
    one.wide == two.wide && a.attr(one) == b.attr(two) && (one.text == two.text && one.text & CLUSTER == 0 || a.text(one) == b.text(two))
}

/// Lines of the same width show the same. fast-path: equal tables, so equal cells (as words) are equal content.
fn same_line(a: &Line, b: &Line) -> bool {
    a.wrapped == b.wrapped
        && (a.attrs == b.attrs && a.clusters == b.clusters && words(&a.cells) == words(&b.cells) || (0..a.cells.len()).all(|x| same(a, x, b, x)))
}

/// Rows show the same and carry the same prompt marks.
fn same_rows<'a>(a: impl ExactSizeIterator<Item = &'a Row>, b: impl ExactSizeIterator<Item = &'a Row>) -> bool {
    a.len() == b.len() && a.zip(b).all(|(a, b)| a.line.prompt == b.line.prompt && same_line(&a.line, &b.line))
}

/// Two states show the same (identities and versions aside; the same placements).
fn same_state(a: &Snapshot, b: &Shown) -> bool {
    a.frame.display == b.frame.display
        && a.meta == b.meta
        && a.buffers.iter().zip(b.buffers.iter()).all(|(a, b)| same_rows(a.iter(), b.iter()))
        && a.placements.iter().zip(b.placements.iter()).all(|(a, b)| *a == **b)
}

/// The receiver's model and the bytes so far: every emitted byte goes through the model.
pub(crate) struct Out<'a> {
    pub model: Term,
    bytes: Vec<u8>,
    target: &'a Target,
}

impl Out<'_> {
    pub(crate) fn emit(&mut self, bytes: &[u8]) {
        self.model.feed(bytes);
        self.bytes.extend_from_slice(bytes);
    }

    pub(crate) fn goto(&mut self, x: usize, y: usize) {
        let motion = self.motion(x, y);
        self.emit(motion.as_bytes());
    }

    /// The fewest bytes that put the cursor on (x, y) with no wrap pending: CR, LF, CR LF, CUF, CHA, VPA or CUP. LF only
    /// where it moves down without scrolling (outside `scroll` the region is the whole screen); CUF, CHA and VPA only
    /// with no wrap pending (a receiver may keep one through them).
    fn motion(&self, x: usize, y: usize) -> String {
        let (cursor, bottom) = (&self.model.cursor, self.model.bottom);
        if (cursor.x, cursor.y, cursor.pending) == (x, y, false) {
            return String::new();
        }
        let right = |n: usize| match n {
            0 => String::new(),
            1 => "\x1b[C".into(),
            n => format!("\x1b[{n}C"),
        };
        let mut best = format!("\x1b[{};{}H", y + 1, x + 1);
        let mut consider = |text: String| {
            if text.len() < best.len() {
                best = text;
            }
        };
        if y == cursor.y {
            consider(format!("\r{}", right(x)));
        }
        // A line feed marks the row it reaches while the pen writes a prompt or input (OSC 133).
        let feeds = self.model.cursor.pen.style.semantic() == Semantic::Output;
        if y == cursor.y + 1 && cursor.y != bottom && feeds {
            consider(format!("\r\n{}", right(x)));
            if x == cursor.x {
                consider("\n".into());
            }
        }
        if !cursor.pending {
            if y == cursor.y && x > cursor.x {
                consider(right(x - cursor.x));
            }
            if y == cursor.y {
                consider(format!("\x1b[{}G", x + 1));
            }
            if x == cursor.x {
                consider(format!("\x1b[{}d", y + 1));
            }
        }
        best
    }

    /// The pen set to `attr` (its link and what it writes for a shell too).
    fn pen(&mut self, attr: &Attr) {
        let drawn = |style: &Style| Style { flags: style.flags & flag::DRAWN, ..*style };
        if drawn(&self.model.cursor.pen.style) != drawn(&attr.style) {
            self.emit(sgr(&attr.style).as_bytes());
        }
        let protected = attr.style.flags & flag::PROTECTED;
        if self.model.cursor.pen.style.flags & flag::PROTECTED != protected {
            self.emit(if protected != 0 { b"\x1b[1\"q" } else { b"\x1b[0\"q" });
        }
        crate::prompt::pen(self, attr.style.semantic());
        if self.model.cursor.pen.link != attr.link {
            let text = match &attr.link {
                Some(link) => format!("\x1b]8;{};{}\x1b\\", link.id.as_ref().map(|id| format!("id={}", osc_text(id))).unwrap_or_default(), osc_text(&link.uri)),
                None => "\x1b]8;;\x1b\\".into(),
            };
            self.emit(text.as_bytes());
        }
    }

    /// Cells `from..to` of `line` written on row `y`: characters printed, runs of empty cells erased (those the row's
    /// first erase already left right are skipped).
    fn cells(&mut self, line: &Line, y: usize, from: usize, to: usize) {
        let mut x = from;
        while x < to {
            let cell = line.cells[x];
            if empty(cell) {
                let end = (x..to).find(|end| line.cells[*end] != cell).unwrap_or(to);
                if !(x..end).all(|at| same(self.model.line(y), at, line, at)) {
                    self.goto(x, y);
                    self.pen(line.attr(cell));
                    self.emit(if self.target.erase_chars { format!("\x1b[{}X", end - x) } else { "\x1b[K".into() }.as_bytes());
                }
                x = end;
                continue;
            }
            self.goto(x, y);
            self.pen(line.attr(cell));
            let text = line.text(cell);
            let is_ctrl = |c: char| { let n = c as u32; n < 0x20 || (0x80..=0x9F).contains(&n) };
            let text = if text.chars().any(is_ctrl) {
                std::borrow::Cow::Owned(text.chars().map(|c| if is_ctrl(c) { '\u{FFFD}' } else { c }).collect())
            } else {
                std::borrow::Cow::Borrowed(text.as_str())
            };
            let repeats = (x + 1..to).take_while(|next| line.cells[*next] == cell).count();
            if self.target.repeat && repeats >= 8 && cell.wide == Wide::Narrow && cell.text & CLUSTER == 0 {
                self.emit(format!("{text}\x1b[{repeats}b").as_bytes());
                x += repeats + 1;
                continue;
            }
            self.print(y, x, &text);
            x += if cell.wide == Wide::Wide { 2 } else { 1 };
        }
    }

    /// Prints `text` at column `x` of row `y` (the cursor is there, or pending at the end of the row before when `x` is
    /// the row's width). A receiver that clusters would join it to the character before when no break lies between
    /// (a state made with clustering off keeps them apart): then clustering is off while it prints.
    fn print(&mut self, y: usize, x: usize, text: &str) {
        let first = text.chars().next().map_or(0, u32::from);
        let joins = self.target.clusters && x > 0 && {
            let line = self.model.line(y);
            let at = if line.cells[x - 1].wide == Wide::Tail { x - 2 } else { x - 1 };
            let (cell, mut state) = (line.cells[at], 0);
            let mut chars = line.text(cell).chars().map(u32::from).collect::<Vec<_>>().into_iter();
            let mut last = chars.next().unwrap_or(0);
            for each in chars {
                crate::unicode::breaks(last, each, &mut state);
                last = each;
            }
            cell.text != 0 && !crate::unicode::breaks(last, first, &mut state)
        };
        if joins {
            self.emit(b"\x1b[?2027l");
        }
        self.emit(text.as_bytes());
        if joins {
            self.emit(b"\x1b[?2027h");
        }
    }

    /// Row `y` of the shown buffer made `line` (`next`: the row below, which a wrapped row runs into). From the first cell
    /// that differs: erase to the end with the trailing blank's attributes (which also drops a wrap flag), write the
    /// cells up to the trailing blanks; a wrapped row then prints the next row's first character past its last column.
    fn row(&mut self, y: usize, line: &Line, next: Option<&Line>) {
        let cols = line.cells.len();
        let wraps = line.wrapped && next.is_some();
        let joined = !wraps || self.model.line(y).wrapped && next.is_some_and(|next| same(self.model.line(y + 1), 0, next, 0));
        if same_line(self.model.line(y), line) && joined {
            return;
        }
        // A wrapped row ends in a spacer (a wide character did not fit), or a character; an empty last cell is printed
        // (for the wrap) and then made empty by ICH, which keeps the flag (ECH and EL drop it).
        let spacer = wraps && line.cells[cols - 1].wide == Wide::Spacer;
        let hole = wraps && empty(line.cells[cols - 1]);
        let mut tail = cols;
        while !wraps && tail > 0 && empty(line.cells[tail - 1]) && line.cells[tail - 1] == line.cells[cols - 1] {
            tail -= 1;
        }
        let content = if spacer || hole { cols - 1 } else { tail };
        let mut first = (0..cols).find(|x| !same(self.model.line(y), *x, line, *x)).unwrap_or(cols);
        if self.model.line(y).wrapped != line.wrapped || !joined {
            // The flag changes (or the join is redone): from the last character on.
            let last = (0..content).rev().find(|x| line.cells[*x].wide != Wide::Tail).unwrap_or(content);
            first = first.min(last);
        }
        if first < cols && line.cells[first].wide == Wide::Tail {
            first -= 1;
        }
        let blank = line.attr(line.cells[cols - 1]).clone();
        // Erased to the end first, unless the model's row already ends as this one does (and has no wrap flag to drop).
        let model = self.model.line(y);
        let erase = wraps || model.wrapped || (content.max(first)..cols).any(|x| !same(model, x, line, x));
        if !erase && first > 0 && first < content {
            // Plain characters before `first` the receiver shows already, in the pen `first` needs, are printed again
            // when that is cheaper than moving past them (from the row's start: CR, CR LF).
            let attr = line.attr(line.cells[first]);
            let plain = |x: usize| line.cells[x].wide == Wide::Narrow && (0x20..0x7F).contains(&line.cells[x].text) && line.attr(line.cells[x]) == attr;
            if (0..first).all(plain) && self.motion(0, y).len() + first < self.motion(first, y).len() {
                first = 0;
            }
        }
        self.goto(first.min(cols - 1), y);
        if erase {
            self.pen(if wraps { &DEFAULT } else { &blank });
            self.emit(b"\x1b[K");
        }
        self.cells(line, y, first, content);
        if let (true, Some(next)) = (wraps, next) {
            if spacer || hole {
                self.goto(cols - 1, y);
            }
            if hole {
                self.pen(&DEFAULT);
                self.emit(b" ");
            }
            self.pen(next.attr(next.cells[0]));
            if empty(next.cells[0]) {
                // The wrap needs a character: one is printed, then erased.
                self.emit(b" ");
                self.goto(0, y + 1);
                self.emit(if self.target.erase_chars { b"\x1b[1X".as_slice() } else { b"\x1b[K".as_slice() });
            } else {
                self.print(y, cols, &next.text(next.cells[0]));
            }
            if hole {
                self.goto(cols - 1, y);
                self.pen(line.attr(line.cells[cols - 1]));
                self.emit(b"\x1b[@");
            }
        }
    }

    /// The shown buffer's rows made `lines`: a scroll first when rows of the target sit shifted in the model (by row
    /// identity), then each row that differs.
    fn buffer(&mut self, rows: &[crate::sync::Row]) {
        if self.target.scroll {
            self.scroll(rows);
        }
        // Writing can change a row already done (half of a wide character erased above): a second pass mends it.
        for _ in 0..2 {
            for (y, row) in rows.iter().enumerate() {
                self.row(y, &row.line, rows.get(y + 1).map(|row| &row.line));
            }
        }
    }

    fn scroll(&mut self, rows: &[crate::sync::Row]) {
        let model = &self.model.buffers[usize::from(self.model.alt)].rows;
        let at = |id: u64| model.iter().position(|row| row.id == id && id != 0);
        let mut counts = std::collections::BTreeMap::new();
        for (y, row) in rows.iter().enumerate() {
            if let Some(from) = at(row.id) {
                *counts.entry(from as isize - y as isize).or_insert(0) += 1;
            }
        }
        let Some((&shift, &count)) = counts.iter().filter(|(shift, _)| **shift != 0).max_by_key(|(_, count)| **count) else { return };
        // Worth it when more rows land in place than already are.
        let same = rows.iter().enumerate().filter(|(y, row)| same_line(&model[*y].line, &row.line)).count();
        if count <= same {
            return;
        }
        let matched: Vec<usize> = rows.iter().enumerate().filter(|(y, row)| at(row.id) == Some((*y as isize + shift) as usize)).map(|(y, _)| y).collect();
        let (low, high) = (matched[0], *matched.last().unwrap());
        let (top, bottom) = if shift > 0 { (low, high + shift as usize) } else { ((low as isize + shift) as usize, high) };
        let full = top == 0 && bottom + 1 == rows.len();
        if top >= bottom {
            return;
        }
        self.pen(&Attr::default());
        if !full {
            self.emit(format!("\x1b[{};{}r", top + 1, bottom + 1).as_bytes());
        }
        self.emit(format!("\x1b[{}{}", shift.unsigned_abs(), if shift > 0 { 'S' } else { 'T' }).as_bytes());
        if !full {
            self.emit(b"\x1b[r");
        }
    }
}

/// The bytes that turn a terminal showing `a` (None: a new terminal of `b`'s size) into one showing `b` as the target
/// can show it. `config`: the receiver's colors (for degrading to 16 colors).
/// Text from a program or host as one field of an OSC string this renderer emits: without C0 and C1 controls (ESC,
/// BEL, ST and the rest) and DEL, so it can neither end the string nor start another sequence in the terminal that
/// reads it.
pub fn osc_text(text: &str) -> std::borrow::Cow<'_, str> {
    let control = |c: char| c < ' ' || ('\u{7f}'..='\u{9f}').contains(&c);
    if text.contains(control) { text.chars().filter(|c| !control(*c)).collect::<String>().into() } else { text.into() }
}

/// An OSC 52 selection as a receiving terminal reads it: one of xterm's (`c`, `p`, `q`, `s`, `0`-`7`), else the
/// clipboard.
pub fn selection(location: u8) -> char {
    if matches!(location, b'c' | b'p' | b'q' | b's' | b'0'..=b'7') { char::from(location) } else { 'c' }
}

pub fn render(a: Option<&Snapshot>, b: &Snapshot, target: &Target, config: &Config) -> Vec<u8> {
    let images = &b.images;
    let b = degraded(b, target, &config.colors.as_ref().map_or(Colors::default().palette, |colors| colors.palette));
    if a.is_some_and(|a| same_state(a, &b)) {
        return Vec::new();
    }
    let display = &b.frame.display;
    // The model clusters as the receiver does, and shows images when it does.
    let profile = crate::term::Profile { clusters: target.clusters, overflow: false, wcwidth: target.wcwidth };
    let config = &Config { profile, images: if target.graphics { config.images.max(Config::IMAGES) } else { 0 }, ..config.clone() };
    let parts = Parts { frame: &b.frame, rows: [&b.buffers[0], &b.buffers[1]], placements: [&b.placements[0], &b.placements[1]], images };
    let want = [0, 1].map(|buffer| if target.graphics { parts.shown(buffer) } else { Vec::new() });
    let model = match a {
        Some(a) => Term::restore(config.clone(), a),
        None => Term::new(Config { cols: display.cols, rows: display.rows, ..config.clone() }),
    };
    let mut out = Out { model, bytes: Vec::new(), target };
    if (out.model.cols, out.model.rows) != (usize::from(display.cols), usize::from(display.rows)) {
        // The receiver rewrapped on its own: start from blank screens.
        out.model.resize(display.cols, display.rows);
        for _ in 0..2 {
            out.pen(&Attr::default());
            out.emit(b"\x1b[2J");
            if target.alternate {
                out.emit(if out.model.alt { b"\x1b[?47l" } else { b"\x1b[?47h" });
            }
        }
    }
    let order = if display.alt { [false, true] } else { [true, false] };
    for alt in order.into_iter().filter(|alt| target.alternate || !alt) {
        let (rows, have) = (&b.buffers[usize::from(alt)], &out.model.buffers[usize::from(alt)].rows);
        // A buffer the receiver shows as it should is left alone.
        let drawn = same_rows(rows.iter(), have.iter());
        let placed = want[usize::from(alt)].is_empty() && out.model.buffers[usize::from(alt)].graphics.placements.is_empty();
        if drawn && placed {
            continue;
        }
        if out.model.alt != alt {
            out.emit(if alt { b"\x1b[?47h" } else { b"\x1b[?47l" });
        }
        if !drawn {
            out.buffer(rows);
            crate::prompt::marks(&mut out, rows);
        }
        if target.graphics {
            crate::kitty::send(&mut out, &want[usize::from(alt)], images);
        }
    }
    if out.model.alt != display.alt {
        out.emit(if display.alt { b"\x1b[?47h" } else { b"\x1b[?47l" });
    }
    crate::prompt::send(&mut out, display, &b.buffers[usize::from(display.alt)]);
    let mut pen = Attr::default();
    pen.style.set_semantic(display.semantic);
    out.pen(&pen);
    out.goto(usize::from(display.x), usize::from(display.y));
    modes(&mut out, display);
    meta(&mut out, &b.meta);
    if out.model.pointer != display.pointer {
        let name = crate::sync::POINTERS.iter().find(|(_, each)| *each == display.pointer).unwrap().0;
        out.emit(format!("\x1b]22;{name}\x1b\\").as_bytes());
    }
    out.bytes
}

impl Event {
    /// An event as a receiving terminal is told it (what it shows of one: a bell, a desktop notification, a clipboard
    /// written, its text as OSC 52 once `replica` holds the bytes; nothing for the rest: a prompt's steps show in the
    /// frames, a clipboard asked for and a size asked for are the viewer's to answer).
    pub fn render(&self, replica: &Replica) -> Vec<u8> {
        match self {
            Event::Bell => b"\x07".to_vec(),
            Event::Notify { title, body } => format!("\x1b]777;notify;{};{}\x1b\\", osc_text(title), osc_text(body)).into_bytes(),
            Event::Copy { location, contents } => {
                let text = contents.iter().find(|content| content.mime == "text/plain").map(|content| replica.blob(&content.hash));
                match text {
                    None if contents.is_empty() => format!("\x1b]52;{};\x1b\\", selection(*location)).into_bytes(),
                    Some(Some(bytes)) => format!("\x1b]52;{};{}\x1b\\", selection(*location), crate::base64::encode(&bytes)).into_bytes(),
                    _ => Vec::new(),
                }
            }
            Event::Paste(_) | Event::Step(_) | Event::Resize { .. } => Vec::new(),
        }
    }
}

fn modes(out: &mut Out, want: &Display) {
    let have = out.model.display();
    let (m, h) = (want.modes, have.modes);
    let mut text = String::new();
    for (code, on, was) in [
        (1, m.cursor_keys, h.cursor_keys), (66, m.keypad, h.keypad), (67, m.backarrow, h.backarrow), (1036, m.alt_esc, h.alt_esc),
        (2004, m.bracketed_paste, h.bracketed_paste), (1004, m.focus, h.focus), (5, m.reverse, h.reverse), (25, want.visible, have.visible),
        (1007, m.alternate_scroll, h.alternate_scroll), (5522, m.paste_events, h.paste_events), (1035, m.numlock, h.numlock),
    ] {
        if on != was {
            text += &format!("\x1b[?{code}{}", if on { 'h' } else { 'l' });
        }
    }
    if m.mouse != h.mouse {
        text += &match m.mouse {
            MouseEvents::None => "\x1b[?1000l".into(),
            events => format!("\x1b[?{}h", [9, 1000, 1002, 1003][events as usize - 1]),
        };
    }
    if m.mouse_format != h.mouse_format {
        text += &match m.mouse_format {
            MouseFormat::X10 => "\x1b[?1006l".into(),
            format => format!("\x1b[?{}h", [1005, 1006, 1015, 1016][format as usize - 1]),
        };
    }
    if m.kitty != h.kitty {
        text += &format!("\x1b[={};1u", m.kitty);
    }
    if m.modify_other_keys != h.modify_other_keys {
        text += if m.modify_other_keys { "\x1b[>4;2m" } else { "\x1b[>4m" };
    }
    if m.shift != h.shift {
        text += if m.shift { "\x1b[>1s" } else { "\x1b[>0s" };
    }
    if (want.shape, want.blink) != (have.shape, have.blink) {
        text += &format!("\x1b[{} q", [1, 3, 5][want.shape as usize] + usize::from(!want.blink));
    }
    if m.sync != h.sync {
        text += if m.sync { "\x1b[?2026h" } else { "\x1b[?2026l" };
    }
    out.emit(text.as_bytes());
}

fn meta(out: &mut Out, want: &Meta) {
    let have = out.model.meta.clone();
    let hex = |(r, g, b): (u8, u8, u8)| format!("rgb:{r:02x}/{g:02x}/{b:02x}");
    let mut text = String::new();
    for (code, now, was) in [(2, &want.title, &have.title), (1, &want.icon, &have.icon), (7, &want.cwd, &have.cwd)] {
        if now != was {
            text += &format!("\x1b]{code};{}\x1b\\", osc_text(now));
        }
    }
    for (index, rgb) in &have.palette {
        if !want.palette.iter().any(|(each, _)| each == index) {
            text += &format!("\x1b]104;{index}\x1b\\");
        }
        let _ = rgb;
    }
    for (index, rgb) in &want.palette {
        if !have.palette.contains(&(*index, *rgb)) {
            text += &format!("\x1b]4;{index};{}\x1b\\", hex(*rgb));
        }
    }
    for (code, now, was) in [(10, want.foreground, have.foreground), (11, want.background, have.background), (12, want.cursor, have.cursor)] {
        match (now, now != was) {
            (Some(rgb), true) => text += &format!("\x1b]{code};{}\x1b\\", hex(rgb)),
            (None, true) => text += &format!("\x1b]{}\x1b\\", code + 100),
            _ => {}
        }
    }
    text += &crate::dnd::send(&have.drops, &want.drops);
    out.emit(text.as_bytes());
}

#[cfg(test)]
#[path = "render.test.rs"]
mod tests;
