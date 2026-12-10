//! Cells and lines. A line holds its own tables (attributes, grapheme clusters), so it needs nothing else: it is the unit
//! a receiver gets, and what it costs in memory is bounded by its width.

/// A color: the terminal's default, a palette entry, or direct.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Color {
    #[default]
    Default,
    Index(u8),
    Rgb(u8, u8, u8),
}

/// Style flags (`Style::flags`); the underline kind is bits 8..11 (`UNDERLINE` mask, values `Underline`). Bits 11..14
/// are not drawn: they say what a cell is for (Ghostty keeps them in its cells, beside the style): protected from
/// selective erase (DECSCA, SPA), and its semantic content (OSC 133): input, a prompt, else output.
pub mod flag {
    pub const BOLD: u16 = 1;
    pub const FAINT: u16 = 2;
    pub const ITALIC: u16 = 4;
    pub const BLINK: u16 = 8;
    pub const INVERSE: u16 = 16;
    pub const INVISIBLE: u16 = 32;
    pub const STRIKE: u16 = 64;
    pub const OVERLINE: u16 = 128;
    pub const UNDERLINE: u16 = 7 << 8;
    pub const PROTECTED: u16 = 1 << 11;
    /// `Semantic` as a number.
    pub const SEMANTIC: u16 = 3 << 12;
    /// The flags SGR sets (and SGR 0 clears).
    pub const DRAWN: u16 = (1 << 11) - 1;
}

/// What a cell is for (OSC 133): output (anything a shell did not mark), input, a prompt.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Semantic {
    #[default]
    Output,
    Input,
    Prompt,
}

/// A row's semantic prompt mark (OSC 133, Ghostty's `row.semantic_prompt`): a prompt starts on it, or it goes on with
/// one (a continuation line, or input that wrapped).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Prompt {
    #[default]
    None,
    Start,
    Continuation,
}

/// Underline kinds as SGR 4:n numbers them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Underline {
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Eq, Debug, Default, Hash)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub underline_color: Color,
    pub flags: u16,
}

impl PartialEq for Style {
    // fast-path: compared for every character printed (`Line::intern`'s hint); inlined, flags first.
    #[inline]
    fn eq(&self, other: &Style) -> bool {
        self.flags == other.flags && self.fg == other.fg && self.bg == other.bg && self.underline_color == other.underline_color
    }
}

impl Style {
    pub fn underline(&self) -> Underline {
        [Underline::None, Underline::Single, Underline::Double, Underline::Curly, Underline::Dotted, Underline::Dashed]
            [usize::from(self.flags >> 8 & 7).min(5)]
    }

    pub fn set_underline(&mut self, kind: Underline) {
        self.flags = self.flags & !flag::UNDERLINE | (kind as u16) << 8;
    }

    pub fn semantic(&self) -> Semantic {
        [Semantic::Output, Semantic::Input, Semantic::Prompt][usize::from(self.flags >> 12 & 3).min(2)]
    }

    pub fn set_semantic(&mut self, semantic: Semantic) {
        self.flags = self.flags & !flag::SEMANTIC | (semantic as u16) << 12;
    }
}

/// An OSC 8 hyperlink: its id when the program named one, and its URI.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct Link {
    pub id: Option<String>,
    pub uri: String,
}

/// What a cell shows besides its text.
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Attr {
    pub style: Style,
    pub link: Option<Box<Link>>,
}

impl Attr {
    /// No style and no link (`DEFAULT`), checked by tags only.
    #[inline]
    pub fn plain(&self) -> bool {
        let style = &self.style;
        self.link.is_none()
            && style.flags == 0
            && matches!(style.fg, Color::Default)
            && matches!(style.bg, Color::Default)
            && matches!(style.underline_color, Color::Default)
    }

    /// A number equal attributes share and unequal ones rarely do: a table search compares these first.
    fn key(&self) -> u64 {
        let color = |color: Color| match color {
            Color::Default => 0,
            Color::Index(index) => 1 << 8 | u64::from(index),
            Color::Rgb(r, g, b) => 1 << 24 | u64::from(r) << 16 | u64::from(g) << 8 | u64::from(b),
        };
        let style = &self.style;
        (color(style.fg) | color(style.bg) << 25 | u64::from(style.flags) << 50 | u64::from(self.link.is_some()) << 63)
            ^ color(style.underline_color).rotate_left(37)
    }
}

/// A cell's part in a character: one cell, the first or second of a wide one, or the last cell of a row a wide one did
/// not fit in (it wrapped). Two bytes, so a cell has no padding: whole cells are written and compared at once.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
#[repr(u16)]
pub enum Wide {
    #[default]
    Narrow,
    Wide,
    Tail,
    Spacer,
}

/// `text`: 0 for an empty cell, a code point, or (with `CLUSTER` set) a cluster of the line's `clusters`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
#[repr(C)]
pub struct Cell {
    pub text: u32,
    pub attr: u16,
    pub wide: Wide,
}

// A cell is two u32: its text, then its attr and wide (`words`); the default cell is all zeros.
const _: () = assert!(size_of::<Cell>() == 8 && align_of::<Cell>() == 4 && std::mem::offset_of!(Cell, wide) == 6 && Wide::Narrow as u16 == 0);

// fast-path: cells read and written as whole words (vector.rs).
pub(crate) fn words(cells: &[Cell]) -> &[[u32; 2]] {
    // SAFETY: a Cell is two u32 (checked above: repr(C), 8 bytes, align 4, no padding).
    unsafe { std::slice::from_raw_parts(cells.as_ptr().cast::<[u32; 2]>(), cells.len()) }
}

fn words_mut(cells: &mut [Cell]) -> &mut [[u32; 2]] {
    // SAFETY: as in `words`; writers put a valid Wide in the second word (`rest`).
    unsafe { std::slice::from_raw_parts_mut(cells.as_mut_ptr().cast::<[u32; 2]>(), cells.len()) }
}

/// A cell's second word: `attr` and `wide`.
pub(crate) fn rest(attr: u16, wide: Wide) -> u32 {
    let ([a, b], [c, d]) = (attr.to_ne_bytes(), (wide as u16).to_ne_bytes());
    u32::from_ne_bytes([a, b, c, d])
}

pub const CLUSTER: u32 = 1 << 31;

/// The attributes of a cell whose `attr` is 0.
pub static DEFAULT: Attr = Attr { style: Style { fg: Color::Default, bg: Color::Default, underline_color: Color::Default, flags: 0 }, link: None };

/// A row's content. Tables are rebuilt in first-use order by `compact` (units and snapshots hold compacted lines, so
/// equal content is equal lines).
#[derive(PartialEq, Eq, Debug, Default, Hash)]
pub struct Line {
    pub cells: Vec<Cell>,
    /// The attributes other than `DEFAULT`: a cell's `attr` n > 0 is `attrs[n - 1]`.
    pub attrs: Vec<Attr>,
    pub clusters: Vec<String>,
    /// The row's text goes on in the next row (it was wrapped at the right edge).
    pub wrapped: bool,
    pub prompt: Prompt,
    /// `attrs`' keys (`Attr::key`), in step with it (after changing `attrs` in place, `compact`).
    keys: Vec<u64>,
}

impl Clone for Line {
    fn clone(&self) -> Line {
        let mut line = Line::default();
        line.clone_from(self);
        line
    }

    /// A copy in this line's memory.
    fn clone_from(&mut self, from: &Line) {
        self.cells.clone_from(&from.cells);
        self.attrs.clone_from(&from.attrs);
        self.clusters.clone_from(&from.clusters);
        self.keys.clone_from(&from.keys);
        self.wrapped = from.wrapped;
        self.prompt = from.prompt;
    }
}

impl Line {
    /// `cols` erased cells with the background `bg`.
    pub fn new(cols: usize, bg: Color) -> Line {
        let mut line = Line::default();
        line.reset(cols, bg);
        line
    }

    /// The line made blank again (`cols` erased cells with the background `bg`), keeping its memory.
    pub fn reset(&mut self, cols: usize, bg: Color) {
        (self.wrapped, self.prompt) = (false, Prompt::None);
        if !self.attrs.is_empty() {
            self.attrs.clear();
            self.keys.clear();
        }
        if !self.clusters.is_empty() {
            self.clusters.clear();
        }
        self.cells.resize(cols, Cell::default());
        self.erase(0..cols, bg);
    }

    /// The `attr` of a cell with these attributes (added to the table when new; a table as long as the line is rebuilt
    /// first). `hint`: an `attr` to try first, maybe of another line (the one the pen got last).
    #[inline]
    pub fn intern(&mut self, attr: &Attr, hint: u16) -> u16 {
        if attr.plain() {
            return 0;
        }
        if hint > 0 && self.attrs.get(usize::from(hint) - 1) == Some(attr) {
            return hint;
        }
        self.add(attr)
    }

    /// `intern` past its first tries: found by key, else added.
    #[inline(never)]
    fn add(&mut self, attr: &Attr) -> u16 {
        let (key, mut from) = (attr.key(), 0);
        while let Some(found) = self.keys[from..].iter().position(|each| *each == key) {
            if self.attrs[from + found] == *attr {
                return (from + found) as u16 + 1;
            }
            from += found + 1;
        }
        if self.attrs.len() >= self.cells.len() {
            self.compact();
        }
        self.attrs.push(attr.clone());
        self.keys.push(key);
        self.attrs.len() as u16
    }

    pub fn attr(&self, cell: Cell) -> &Attr {
        match cell.attr {
            0 => &DEFAULT,
            attr => &self.attrs[usize::from(attr) - 1],
        }
    }

    /// The cell's text: nothing (empty), a code point, or a cluster.
    pub fn text(&self, cell: Cell) -> String {
        match cell.text {
            0 => String::new(),
            text if text & CLUSTER != 0 => self.clusters[(text & !CLUSTER) as usize].clone(),
            text => char::from_u32(text).map(String::from).unwrap_or_default(),
        }
    }

    /// The first code point of a cell's text (0 when empty).
    pub fn first(&self, cell: Cell) -> u32 {
        match cell.text {
            text if text & CLUSTER != 0 => self.clusters[(text & !CLUSTER) as usize].chars().next().map_or(0, u32::from),
            text => text,
        }
    }

    /// `point` joins the cluster of cell `x` (bounded to `CLUSTER_POINTS` code points).
    pub fn join(&mut self, x: usize, point: u32) {
        let mut text = self.text(self.cells[x]);
        if text.chars().count() >= crate::print::CLUSTER_POINTS {
            return;
        }
        text.extend(char::from_u32(point));
        if self.clusters.len() > self.cells.len() {
            self.compact();
        }
        self.clusters.push(text);
        self.cells[x].text = CLUSTER | (self.clusters.len() - 1) as u32;
    }

    /// Whether cells `range` are all narrow and none holds a cluster (so text can be written over them as is).
    #[inline]
    pub fn plain(&self, range: std::ops::Range<usize>) -> bool {
        !crate::vector::any(words(&self.cells[range]), [CLUSTER, rest(0, Wide::Tail) | rest(0, Wide::Spacer)])
    }

    /// Cells from `x` on: `bytes` (printable ASCII), narrow, with `attr` (interned).
    #[inline]
    pub fn fill(&mut self, x: usize, bytes: &[u8], attr: u16) {
        crate::vector::fill(words_mut(&mut self.cells[x..x + bytes.len()]), bytes, rest(attr, Wide::Narrow));
    }

    /// Cells `range` erased: no text, the background `bg` (an erased cell keeps the pen's background: Ghostty's blank
    /// cell).
    pub fn erase(&mut self, range: std::ops::Range<usize>, bg: Color) {
        let attr = match bg {
            Color::Default => 0,
            bg => self.intern(&Attr { style: Style { bg, ..Style::default() }, link: None }, 0),
        };
        let cells = &mut self.cells[range];
        if attr == 0 {
            // SAFETY: an all-zero cell is valid (no text, attr 0, `Wide::Narrow`: asserted above); memset is fast at
            // any opt-level.
            unsafe { std::ptr::write_bytes(cells.as_mut_ptr(), 0, cells.len()) };
        } else {
            words_mut(cells).fill([0, rest(attr, Wide::Narrow)]);
        }
    }

    /// How many cells from the start hold something: past them, cells are empty with default attributes.
    pub fn used(&self) -> usize {
        let words = words(&self.cells);
        // fast-path: empty cells skipped from the end 16 at a time (vector.rs), then the last chunk cell by cell.
        let mut end = words.len();
        while end > 0 && !crate::vector::any(&words[end.saturating_sub(16)..end], [!0, !0]) {
            end = end.saturating_sub(16);
        }
        words[..end].iter().rposition(|word| *word != [0, 0]).map_or(0, |last| last + 1)
    }

    /// Whether a cell holds text (a written space does; an erased cell doesn't).
    pub fn written(&self, x: usize) -> bool {
        self.cells[x].text != 0
    }

    /// Tables rebuilt from the cells, in order of first use: the canonical form of this content.
    pub fn compact(&mut self) {
        if self.attrs.is_empty() && self.clusters.is_empty() {
            return;
        }
        let (mut attrs, clusters) = (std::mem::take(&mut self.attrs), std::mem::take(&mut self.clusters));
        self.keys.clear();
        // Each old entry's new `attr`, found once (u16::MAX: not yet).
        let (mut small, mut large);
        let map: &mut [u16] = if attrs.len() < 64 {
            small = [u16::MAX; 64];
            &mut small
        } else {
            large = vec![u16::MAX; attrs.len() + 1];
            &mut large
        };
        map[0] = 0;
        for x in 0..self.cells.len() {
            let cell = self.cells[x];
            let old = usize::from(cell.attr);
            if map[old] == u16::MAX {
                let attr = std::mem::take(&mut attrs[old - 1]);
                let key = attr.key();
                map[old] = if attr.plain() {
                    0
                } else if let Some(index) = self.keys.iter().zip(&self.attrs).position(|(each, other)| *each == key && *other == attr) {
                    index as u16 + 1
                } else {
                    self.attrs.push(attr);
                    self.keys.push(key);
                    self.attrs.len() as u16
                };
            }
            self.cells[x].attr = map[old];
            if cell.text & CLUSTER != 0 {
                self.clusters.push(clusters[(cell.text & !CLUSTER) as usize].clone());
                self.cells[x].text = CLUSTER | (self.clusters.len() - 1) as u32;
            }
        }
    }

    /// A copy of cell `x` of `from`, its attributes and cluster moved into this line's tables.
    pub fn adopt(&mut self, from: &Line, cell: Cell) -> Cell {
        let attr = self.intern(from.attr(cell), 0);
        let text = if cell.text & CLUSTER != 0 {
            self.clusters.push(from.text(cell));
            CLUSTER | (self.clusters.len() - 1) as u32
        } else {
            cell.text
        };
        Cell { text, attr, wide: cell.wide }
    }
}
