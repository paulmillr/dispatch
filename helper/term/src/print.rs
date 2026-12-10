//! Printing (Ghostty's Terminal.print, graphemeAttach, printCell, printWrap): a character's width, joining a grapheme
//! cluster, wrapping at the right edge, overwriting half of a wide character; and the fast path for ASCII runs.

use crate::cell::{CLUSTER, Cell, Wide};
use crate::term::{Term, mode};
use crate::unicode::{EXTENDED_PICTOGRAPHIC, breaks, props};

/// DEC special graphics for 0x60..=0x7E (VT100 line drawing).
/// Code points one grapheme cluster holds at most (`attach` and `Line::join`).
pub(crate) const CLUSTER_POINTS: usize = 32;

const DEC: [u32; 31] = [
    0x25C6, 0x2592, 0x2409, 0x240C, 0x240D, 0x240A, 0x00B0, 0x00B1, 0x2424, 0x240B, 0x2518, 0x2510, 0x250C, 0x2514, 0x253C, 0x23BA,
    0x23BB, 0x2500, 0x23BC, 0x23BD, 0x251C, 0x2524, 0x2534, 0x252C, 0x2502, 0x2264, 0x2265, 0x03C0, 0x2260, 0x00A3, 0x00B7,
];

/// What a code point joining a cluster does to its width.
enum Effect {
    Ignore,
    Same,
    Wide,
    Narrow,
}

fn effect(last: u32, point: u32) -> Effect {
    match point {
        0xFE0E | 0xFE0F if !props(last).vs_base() => Effect::Ignore,
        0xFE0F => Effect::Wide,
        0xFE0E => Effect::Narrow,
        _ if props(point).zero_in_grapheme() => Effect::Same,
        _ => Effect::Wide,
    }
}

impl Term {
    /// The column past the last a character can take from the cursor: the right margin's, or past it the row's end.
    #[inline]
    fn limit(&self) -> usize {
        if self.cursor.x > self.right { self.cols } else { self.right + 1 }
    }

    pub(crate) fn print_char(&mut self, point: u32) {
        // While the status line is active (DECSASD), printing goes nowhere (Ghostty has no status line).
        if self.aside {
            return;
        }
        let (cluster, wrap, cols) = (self.get(mode::CLUSTER), self.get(mode::WRAP), self.limit());
        if point > 255 && cluster && self.cursor.x > 0 && self.attach(point) {
            return;
        }
        let width = crate::unicode::width(point, self.config.profile.wcwidth);
        if width == 0 {
            // Without clustering a zero-width code point still joins the cell before the cursor.
            let left = usize::from(!(wrap && self.cursor.pending));
            if cluster || self.cursor.x < left {
                return;
            }
            let (mut x, y) = (self.cursor.x - left, self.cursor.y);
            if self.line(y).cells[x].wide == Wide::Tail {
                x -= 1;
            }
            let cell = self.line(y).cells[x];
            let first = self.line(y).first(cell);
            if cell.text == 0 || matches!(point, 0xFE0E | 0xFE0F) && !self.config.profile.wcwidth && props(first).class() != EXTENDED_PICTOGRAPHIC {
                return;
            }
            self.line_mut(y).join(x, point);
            return;
        }
        self.previous = Some(point);
        if self.cursor.pending {
            if wrap {
                self.wrap();
            } else {
                self.cursor.pending = false;
            }
        }
        if self.get(mode::INSERT) && self.cursor.x + width < self.cols {
            self.insert_blanks(width);
        }
        if width == 1 {
            self.put(point, Wide::Narrow);
        } else if cols - self.left > 1 {
            if self.cursor.x == cols - 1 {
                if self.config.profile.overflow {
                    self.put(point, Wide::Narrow);
                    self.advance(cols);
                    self.cursor.over = 2;
                    return;
                }
                if !wrap {
                    return;
                }
                // A spacer head where the row ends, else (at a right margin) an empty cell.
                let y = self.cursor.y;
                if cols == self.cols {
                    self.line_mut(y).wrapped = true;
                }
                self.put(0, if cols == self.cols { Wide::Spacer } else { Wide::Narrow });
                self.wrap();
            }
            self.put(point, Wide::Wide);
            self.cursor.x += 1;
            self.put(0, Wide::Tail);
        } else {
            self.put(0, Wide::Narrow);
        }
        self.advance(cols);
    }

    /// After a character: the next column, or a pending wrap at the last before `limit` (and the column one past it,
    /// `overflow`).
    #[inline]
    fn advance(&mut self, limit: usize) {
        if self.cursor.x == limit - 1 {
            (self.cursor.pending, self.cursor.over) = (true, u8::from(self.config.profile.overflow));
        } else {
            (self.cursor.x, self.cursor.over) = (self.cursor.x + 1, 0);
        }
    }

    /// Printable ASCII: each byte a narrow character. Rows of plain cells take the run at once; anything that needs care
    /// (insert mode, no autowrap, a charset, wide or clustered cells in the way) goes through `print_char`.
    pub(crate) fn print_ascii(&mut self, run: &[u8]) {
        let plain = !self.get(mode::INSERT) && self.get(mode::WRAP) && self.charsets.single.is_none() && self.charsets.sets[self.charsets.gl] == 0 && !self.aside;
        let mut rest = run;
        while let Some(first) = rest.first() {
            if !plain {
                self.print_char(u32::from(*first));
                rest = &rest[1..];
                continue;
            }
            if self.cursor.pending {
                self.wrap();
            }
            let (x, y, limit) = (self.cursor.x, self.cursor.y, self.limit());
            let n = (limit - x).min(rest.len());
            if !self.line(y).plain(x..x + n) {
                self.print_char(u32::from(*first));
                rest = &rest[1..];
                continue;
            }
            let next = self.next();
            let row = &mut self.buffers[usize::from(self.alt)].rows[y];
            row.version = next;
            self.hint = row.line.intern(&self.cursor.pen, self.hint);
            row.line.fill(x, &rest[..n], self.hint);
            self.previous = Some(u32::from(rest[n - 1]));
            self.cursor.x = x + n - 1;
            self.advance(limit);
            rest = &rest[n..];
        }
    }

    /// Ghostty's printWrap: the row wraps (when the cursor is at its last column, not at a right margin), a line feed,
    /// the left margin.
    pub(crate) fn wrap(&mut self) {
        let y = self.cursor.y;
        if self.cursor.x == self.cols - 1 {
            self.line_mut(y).wrapped = true;
        }
        let (semantic, eol) = (self.cursor.pen.style.semantic(), self.cursor.eol);
        self.index();
        (self.cursor.x, self.cursor.over) = (self.left, 0);
        self.wrapped(semantic, eol);
    }

    /// Ghostty's printCell: writes the cursor's cell with the pen (charset applied); overwriting half of a wide
    /// character erases its other half.
    fn put(&mut self, point: u32, wide: Wide) {
        let slot = self.charsets.single.take().unwrap_or(self.charsets.gl);
        let point = match (self.charsets.sets[slot], point) {
            (0, point) => point,
            (_, 256..) => 0x20,
            (1, 0x60..=0x7E) => DEC[point as usize - 0x60],
            (2, 0x23) => 0xA3,
            (_, point) => point,
        };
        let (x, y) = (self.cursor.x, self.cursor.y);
        let old = self.line(y).cells[x].wide;
        if old != wide && (old == Wide::Wide && x + 1 < self.cols || old == Wide::Tail) {
            let other = if old == Wide::Wide { x + 1 } else { x - 1 };
            self.clear(y, other..other + 1);
            // A wide character at the start of a row that wrapped: the spacer head above goes.
            if y > 0 && x <= 1 && self.line(y - 1).cells[self.cols - 1].wide == Wide::Spacer {
                let last = self.cols - 1;
                self.line_mut(y - 1).cells[last].wide = Wide::Narrow;
            }
        }
        let next = self.next();
        let row = &mut self.buffers[usize::from(self.alt)].rows[y];
        row.version = next;
        self.hint = row.line.intern(&self.cursor.pen, self.hint);
        row.line.cells[x] = Cell { text: point, attr: self.hint, wide };
    }

    /// Ghostty's graphemeAttach (clustering on): `point` joins the cluster before the cursor when no break lies between;
    /// it may make that cluster wide (moving it to the next row when it was at the last column) or narrow.
    fn attach(&mut self, point: u32) -> bool {
        let (wrap, cols, y) = (self.get(mode::WRAP), self.limit(), self.cursor.y);
        let x = self.cursor.x;
        let mut left = if wrap {
            usize::from(!self.cursor.pending)
        } else {
            usize::from(x != cols - 1 || self.line(y).cells[x].text == 0)
        };
        if x.checked_sub(left).is_some_and(|at| self.line(y).cells[at].wide == Wide::Tail) {
            left += 1;
        }
        let Some(at) = x.checked_sub(left) else { return false };
        let cell = self.line(y).cells[at];
        if cell.text == 0 {
            return false;
        }
        // The cluster's last code point and the break state after it (a single code point: itself, state 0).
        let (mut last, mut state, mut points) = (cell.text, 0, 1);
        if cell.text & CLUSTER != 0 {
            let text = self.line(y).text(cell);
            let mut chars = text.chars().map(u32::from);
            last = chars.next().unwrap_or(0);
            for each in chars {
                breaks(last, each, &mut state);
                last = each;
                points += 1;
            }
        }
        if breaks(last, point, &mut state) {
            return false;
        }
        // A cluster holds at most CLUSTER_POINTS code points (Unicode's stream-safe bound is 30 non-starters; the longest
        // emoji sequences are far shorter): more that would join it are dropped, so no cluster grows (and is cloned and
        // read again for every code point) without end.
        if points >= CLUSTER_POINTS {
            return true;
        }
        let mut target = (at, y);
        match effect(last, point) {
            Effect::Ignore => return true,
            Effect::Wide if cell.wide != Wide::Wide => {
                self.cursor.x = at;
                if at == cols - 1 {
                    if !wrap {
                        return true;
                    }
                    // The cluster no longer fits: a spacer head stays (an empty cell at a right margin), the cluster goes
                    // to the next row.
                    let keep = if cell.text & CLUSTER != 0 { Some(cell.attr) } else { None };
                    let text = self.line(y).text(cell);
                    if cols == self.cols {
                        self.line_mut(y).wrapped = true;
                    }
                    self.put(0, if cols == self.cols { Wide::Spacer } else { Wide::Narrow });
                    if let Some(attr) = keep {
                        self.line_mut(y).cells[at].attr = attr;
                    }
                    self.wrap();
                    let mut chars = text.chars().map(u32::from);
                    self.put(chars.next().unwrap_or(0), Wide::Wide);
                    target = (self.cursor.x, self.cursor.y);
                    for each in chars {
                        self.line_mut(target.1).join(target.0, each);
                    }
                } else {
                    self.line_mut(y).cells[at].wide = Wide::Wide;
                }
                self.cursor.x += 1;
                self.put(0, Wide::Tail);
                self.advance(cols);
            }
            Effect::Narrow if cell.wide == Wide::Wide => {
                let line = self.line_mut(y);
                line.cells[at].wide = Wide::Narrow;
                if at + 1 < cols {
                    line.cells[at + 1].wide = Wide::Narrow;
                }
                (self.cursor.pending, self.cursor.x) = (false, (at + 1).min(cols - 1));
            }
            _ => {}
        }
        self.line_mut(target.1).join(target.0, point);
        true
    }
}

#[cfg(test)]
#[path = "print.test.rs"]
mod tests;
