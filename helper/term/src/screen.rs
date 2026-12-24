//! Screen operations: cursor movement, scrolling, inserting and deleting, erasing, the alternate screen (Ghostty's
//! Terminal.zig and Screen.zig as the Swift port has them). Every row an operation changes is stamped with the coming
//! version; rows that move keep their identity.

use crate::cell::{Attr, Color, Line, Prompt, Wide, flag};
use crate::input::{MouseEvents, MouseFormat};
use crate::sync::{Click, Meta, Row, Shape};
use crate::term::{Charsets, Cursor, MODES, Protection, Redraw, Saved, Term, mode};

impl Term {
    #[inline]
    pub(crate) fn line(&self, y: usize) -> &Line {
        &self.buffers[usize::from(self.alt)].rows[y].line
    }

    /// Row `y` of the shown buffer, stamped: it is about to change.
    #[inline]
    pub(crate) fn line_mut(&mut self, y: usize) -> &mut Line {
        let next = self.next();
        let row = &mut self.buffers[usize::from(self.alt)].rows[y];
        row.version = next;
        &mut row.line
    }

    /// A new row of blanks (`bg`: their background), in the memory of `old` (a line that left) when given.
    pub(crate) fn fresh(&mut self, bg: Color, old: Option<Line>) -> Row {
        self.ids += 1;
        let line = old.map_or_else(|| Line::new(self.cols, bg), |mut line| {
            line.reset(self.cols, bg);
            line
        });
        Row { id: self.ids, version: self.next(), line }
    }

    /// The shown buffer's rows moved.
    pub(crate) fn moved(&mut self) {
        let next = self.next();
        self.buffers[usize::from(self.alt)].moved = next;
    }

    /// Everything as a new terminal has it (RIS); the colors a program set stay, as in Ghostty.
    pub(crate) fn reset(&mut self) {
        self.checksum = self.config.checksum.unwrap_or(0) & 31;
        for buffer in 0..2 {
            let rows = (0..self.rows).map(|_| self.fresh(Color::Default, None)).collect();
            let next = self.next();
            let b = &mut self.buffers[buffer];
            (b.rows, b.saved, b.kitty, b.moved, b.graphics, b.click, b.protection) = (rows, None, ([0; 8], 0), next, Default::default(), Click::None, Protection::Off);
        }
        self.apc = None;
        (self.alt, self.cursor, self.other, self.charsets, self.aside) = (false, Cursor::default(), Cursor::default(), Charsets::default(), false);
        (self.top, self.bottom, self.left, self.right) = (0, self.rows - 1, 0, self.cols - 1);
        let clusters = self.config.profile.clusters;
        let defaults = MODES.iter().enumerate().fold(0, |bits, (index, (_, _, on))| bits | u64::from(if index == mode::CLUSTER { clusters } else { *on }) << index);
        (self.modes, self.saved_modes, self.mouse, self.mouse_format) = (defaults, defaults, MouseEvents::None, MouseFormat::X10);
        let redraw = if self.config.redraw { Redraw::All } else { Redraw::None };
        (self.modify_other_keys, self.shape, self.previous, self.redraw, self.shift) = (false, Shape::Block, None, redraw, false);
        self.forget();
        self.keep_blobs();
        self.reset_drops();
        self.next();
        self.scrollback.clear();
        self.reset_tabs();
    }

    /// The meta a reset clears: title, icon name, working directory, the palette a program set (Ghostty's fullReset;
    /// the foreground, background and cursor colors and the drop target stay).
    pub(crate) fn forget(&mut self) {
        let kept = Meta { foreground: self.meta.foreground, background: self.meta.background, cursor: self.meta.cursor, drops: self.meta.drops.clone(), ..Meta::default() };
        if self.meta != kept {
            self.meta = kept;
            self.meta_version = self.next();
        }
    }

    /// The palette a program set gone (DECSTR, RIS).
    pub(crate) fn plain_palette(&mut self) {
        if !self.meta.palette.is_empty() {
            self.meta.palette.clear();
            self.meta_version = self.next();
        }
    }

    pub(crate) fn reset_tabs(&mut self) {
        self.tabs = (0..self.cols).map(|x| x > 0 && x % 8 == 0 && x + 1 < self.cols).collect();
    }

    /// CUP: 1-based, inside the scroll region and margins in origin mode.
    pub(crate) fn goto(&mut self, row: isize, col: isize) {
        let origin = self.get(mode::ORIGIN);
        let ((top, bottom), (left, right)) = if origin { ((self.top, self.bottom + 1), (self.left, self.right + 1)) } else { ((0, self.rows), (0, self.cols)) };
        self.cursor.x = (col.max(1) as usize + left).min(right) - 1;
        self.cursor.y = (row.max(1) as usize + top).min(bottom) - 1;
        (self.cursor.pending, self.cursor.over) = (false, 0);
    }

    /// The cursor's place as CUP takes it and CPR reports it (1-based, from the scroll region's top left in origin mode).
    pub(crate) fn spot(&self) -> (isize, isize) {
        let origin = self.get(mode::ORIGIN);
        let from = |at: usize, start: usize| (at - if origin { start.min(at) } else { 0 }) as isize + 1;
        (from(self.cursor.y, self.top), from(self.cursor.x, self.left))
    }

    /// No left and right margins (mode 69 off, or set to the whole width).
    #[inline]
    pub(crate) fn wide(&self) -> bool {
        self.left == 0 && self.right + 1 == self.cols
    }

    /// The scroll region is the whole screen.
    pub(crate) fn whole(&self) -> bool {
        self.top == 0 && self.bottom + 1 == self.rows && self.wide()
    }

    pub(crate) fn up(&mut self, n: usize) {
        let room = if self.cursor.y >= self.top { self.cursor.y - self.top } else { self.cursor.y };
        self.cursor.y -= room.min(n.max(1));
        self.cursor.pending = false;
    }

    pub(crate) fn down(&mut self, n: usize) {
        let room = if self.cursor.y <= self.bottom { self.bottom - self.cursor.y } else { self.rows - self.cursor.y - 1 };
        self.cursor.y += room.min(n.max(1));
        self.cursor.pending = false;
    }

    /// CUF: up to the right margin (the last column when past it).
    pub(crate) fn right(&mut self, n: usize) {
        let limit = if self.cursor.x <= self.right { self.right } else { self.cols - 1 };
        self.cursor.x += (limit - self.cursor.x).min(n.max(1));
        (self.cursor.pending, self.cursor.over) = (false, 0);
    }

    /// CUB and BS (Ghostty's cursorLeft): up to the left margin (the first column when left of it); with autowrap and
    /// reverse wrap (45), on from the end of the row above when it wrapped, stopping at the region's top left; with
    /// extended reverse wrap (1045), up through any row, from the region's top to its bottom.
    pub(crate) fn left(&mut self, n: usize) {
        self.cursor.over = 0;
        let (wrap, extended) = (self.get(mode::WRAP) && self.get(mode::REVERSE_WRAP), self.get(mode::WRAP) && self.get(mode::REVERSE_WRAP_EXTENDED));
        let margin = if self.cursor.x < self.left { 0 } else { self.left };
        let mut n = n.max(1);
        if !wrap && !extended {
            self.cursor.x -= n.min(self.cursor.x - margin);
            self.cursor.pending = false;
            return;
        }
        // A pending wrap takes one of the moves (xterm).
        if std::mem::take(&mut self.cursor.pending) {
            n -= 1;
            if n == 0 {
                return;
            }
        }
        if self.cursor.x == margin && !extended && self.cursor.y <= self.top {
            (self.cursor.x, self.cursor.y) = (margin, self.top);
            return;
        }
        loop {
            let step = n.min(self.cursor.x - margin);
            (self.cursor.x, n) = (self.cursor.x - step, n - step);
            if n == 0 {
                break;
            }
            if self.cursor.y == self.top {
                if !extended {
                    break;
                }
                (self.cursor.x, self.cursor.y, n) = (self.right, self.bottom, n - 1);
                continue;
            }
            if self.cursor.y == 0 || !extended && !self.line(self.cursor.y - 1).wrapped {
                break;
            }
            (self.cursor.x, self.cursor.y, n) = (self.right, self.cursor.y - 1, n - 1);
        }
    }

    /// CR: to the left margin (in origin mode, or from on or past it), else the first column.
    pub(crate) fn carriage_return(&mut self) {
        let x = if self.get(mode::ORIGIN) || self.cursor.x >= self.left { self.left } else { 0 };
        (self.cursor.x, self.cursor.pending, self.cursor.over) = (x, false, 0);
    }

    /// HT n times: to the next stop, or the right margin (a pending wrap stays).
    pub(crate) fn tab(&mut self, n: usize) {
        self.cursor.over = 0;
        for _ in 0..n {
            let from = self.cursor.x;
            while self.cursor.x < self.right {
                self.cursor.x += 1;
                if self.tabs[self.cursor.x] {
                    break;
                }
            }
            if self.cursor.x == from {
                break;
            }
        }
    }

    /// CBT n times: to the stop before, or the first column (the left margin in origin mode).
    pub(crate) fn tab_back(&mut self, n: usize) {
        self.cursor.over = 0;
        let limit = if self.get(mode::ORIGIN) { self.left } else { 0 };
        for _ in 0..n {
            let from = self.cursor.x;
            while self.cursor.x > limit {
                self.cursor.x -= 1;
                if self.tabs[self.cursor.x] {
                    break;
                }
            }
            if self.cursor.x == from {
                break;
            }
        }
    }

    /// LF: down a row; at the region's bottom, inside the margins, the region scrolls (into the scrollback when it starts
    /// at the top of the primary screen, whole width).
    #[inline]
    pub(crate) fn index(&mut self) {
        self.cursor.pending = false;
        let (x, y) = (self.cursor.x, self.cursor.y);
        if y < self.top || y > self.bottom {
            if y + 1 < self.rows {
                self.cursor.y += 1;
            }
        } else if y == self.bottom && (self.left..=self.right).contains(&x) {
            if !self.wide() {
                self.scroll_up(1);
            } else {
                let (history, top, bottom) = (!self.alt && self.top == 0, self.top, self.bottom);
                let full = top == 0 && bottom + 1 == self.rows;
                self.pinned(|term| if full { term.leaving(1, history, false) } else { term.margins(-1, !history) }, |term| term.scroll_region(top, bottom, history));
            }
        } else if y < self.bottom {
            self.cursor.y += 1;
        }
        self.fed();
    }

    /// RI: up a row; at the region's top, inside the margins, the region scrolls down.
    pub(crate) fn reverse_index(&mut self) {
        if self.cursor.y == self.top && (self.left..=self.right).contains(&self.cursor.x) {
            self.scroll_down(1);
        } else {
            self.up(1);
        }
    }

    /// Rows `top..=bottom` move up one: the top one leaves (into the scrollback when `history`), a blank one (the pen's
    /// background) comes in at the bottom.
    pub(crate) fn scroll_region(&mut self, top: usize, bottom: usize, history: bool) {
        let (next, bg, cols) = (self.next(), self.cursor.pen.style.bg, self.cols);
        let rows = &mut self.buffers[usize::from(self.alt)].rows;
        // The row at `top` leaves, the rows below move up, it comes back new at `bottom` (all rows: the ring turns).
        if top == 0 && bottom + 1 == rows.len() {
            rows.rotate_left(1);
        } else {
            let row = rows.remove(top).unwrap();
            rows.insert(bottom, row);
        }
        let row = &mut rows[bottom];
        // Its line goes to the scrollback; the new one takes the memory of a line the scrollback no longer needs.
        if history {
            self.scrollback.push(next, &mut row.line);
        }
        self.ids += 1;
        (row.id, row.version) = (self.ids, next);
        row.line.reset(cols, bg);
        self.moved();
    }

    /// SU: like line feeds at the region's bottom (scrollback when the region starts at the top), else delete lines at
    /// the region's top; the cursor stays.
    pub(crate) fn scroll_up(&mut self, n: usize) {
        let keep = self.cursor.clone();
        let history = self.top == 0 && self.wide() && (!self.alt || self.bottom == self.rows - 1);
        let full = self.whole();
        let plan = |term: &mut Term| if full { term.leaving(n.min(term.rows), !term.alt, true) } else { term.margins(-(n.min(term.bottom - term.top + 1) as i64), !history) };
        self.pinned(plan, |term| {
            if history {
                for _ in 0..n.min(term.bottom + 1) {
                    term.scroll_region(0, term.bottom, !term.alt);
                }
            } else {
                (term.cursor.x, term.cursor.y) = (term.left, term.top);
                term.shift_lines(n, false);
            }
        });
        self.cursor = keep;
    }

    /// SD: insert lines at the region's top; the cursor stays. Placements move inside margins, else stay.
    pub(crate) fn scroll_down(&mut self, n: usize) {
        let keep = self.cursor.clone();
        let full = self.whole();
        self.pinned(|term| if full { term.pins() } else { term.margins(n.min(term.bottom - term.top + 1) as i64, true) }, |term| {
            (term.cursor.x, term.cursor.y) = (term.left, term.top);
            term.shift_lines(n, true);
        });
        self.cursor = keep;
    }

    /// IL (`insert`) or DL: rows from the cursor to the region's bottom move down (up) by `n`; blank rows come in; no row
    /// of the range stays wrapped; the cursor goes to the left margin. Inside left and right margins, only those columns
    /// move (the rows stay, wrap flags and marks too).
    pub(crate) fn shift_lines(&mut self, n: usize, insert: bool) {
        let (x, y) = (self.cursor.x, self.cursor.y);
        if n == 0 || y < self.top || y > self.bottom || x < self.left || x > self.right {
            return;
        }
        let n = n.min(self.bottom - y + 1);
        let bg = self.cursor.pen.style.bg;
        if !self.wide() {
            let (left, right) = (self.left, self.right);
            // Each row of the range takes the columns of the row `n` below (DL) or above (IL), sources first.
            let rows: Vec<usize> = if insert { (y..=self.bottom).rev().collect() } else { (y..=self.bottom).collect() };
            for row in rows {
                self.edges(row);
                let from = if insert { row.checked_sub(n).filter(|from| *from >= y) } else { Some(row + n).filter(|from| *from <= self.bottom) };
                match from {
                    Some(from) => {
                        self.edges(from);
                        let source = self.line(from).clone();
                        let line = self.line_mut(row);
                        for at in left..=right {
                            line.cells[at] = line.adopt(&source, source.cells[at]);
                        }
                    }
                    None => self.clear(row, left..right + 1),
                }
            }
        } else {
            for _ in 0..n {
                let (from, to) = if insert { (self.bottom, y) } else { (y, self.bottom) };
                let old = self.buffers[usize::from(self.alt)].rows.remove(from).unwrap().line;
                let fresh = self.fresh(bg, Some(old));
                self.buffers[usize::from(self.alt)].rows.insert(to, fresh);
            }
            self.moved();
            for row in y..=self.bottom {
                if self.line(row).wrapped {
                    self.line_mut(row).wrapped = false;
                }
                let last = self.cols - 1;
                if self.line(row).cells[last].wide == Wide::Spacer {
                    self.line_mut(row).cells[last].wide = Wide::Narrow;
                }
            }
        }
        (self.cursor.x, self.cursor.pending, self.cursor.over) = (self.left, false, 0);
    }

    /// Ghostty's rowWillBeShifted, before columns `left..=right` of row `y` move: a spacer head at the row's end goes
    /// (when the margins could reach it), and a wide character cut by either margin is erased.
    fn edges(&mut self, y: usize) {
        let (left, right, last) = (self.left, self.right, self.cols - 1);
        if (right == last || left < 2) && self.line(y).cells[last].wide == Wide::Spacer {
            self.line_mut(y).cells[last].wide = Wide::Narrow;
        }
        if left > 0 && self.line(y).cells[left].wide == Wide::Tail {
            self.clear(y, left - 1..left + 1);
        }
        if right < last && self.line(y).cells[right].wide == Wide::Wide {
            self.clear(y, right..right + 2);
        }
    }

    /// Cells `range` of row `y` erased with the pen's background.
    pub(crate) fn clear(&mut self, y: usize, range: std::ops::Range<usize>) {
        let bg = self.cursor.pen.style.bg;
        if !range.is_empty() {
            self.line_mut(y).erase(range, bg);
        }
    }

    /// Cells `range` of row `y` erased; `guarded`: protected ones stay (Ghostty's clearUnprotectedCells).
    fn erase(&mut self, y: usize, range: std::ops::Range<usize>, guarded: bool) {
        if !guarded {
            return self.clear(y, range);
        }
        let protected = |term: &Term, x: usize| term.line(y).attr(term.line(y).cells[x]).style.flags & flag::PROTECTED != 0;
        let mut x = range.start;
        while x < range.end {
            let end = (x..range.end).find(|at| protected(self, *at)).unwrap_or(range.end);
            self.clear(y, x..end);
            x = end + 1;
        }
    }

    /// Whether erases keep protected cells: always after SPA (ISO protection), else when asked (DECSED, DECSEL).
    fn guarded(&self, selective: bool) -> bool {
        selective || self.buffers[usize::from(self.alt)].protection == Protection::Iso
    }

    /// A whole row erased, its wrap flag and prompt mark too; `guarded`: its protected cells and those stay.
    fn clear_row(&mut self, y: usize, guarded: bool) {
        self.erase(y, 0..self.cols, guarded);
        if !guarded {
            let line = self.line_mut(y);
            (line.wrapped, line.prompt) = (false, Prompt::None);
        }
    }

    /// DECSCA (`dec`), SPA (`iso`): what the pen writes is protected from now on (and erases keep it, for ISO's), or
    /// no longer (EPA, DECSCA 0); the mode stays the last one used.
    pub(crate) fn protect(&mut self, protection: Protection) {
        let flags = &mut self.cursor.pen.style.flags;
        *flags = *flags & !flag::PROTECTED | if protection == Protection::Off { 0 } else { flag::PROTECTED };
        if protection != Protection::Off {
            self.buffers[usize::from(self.alt)].protection = protection;
        }
    }

    /// Ghostty's cursorResetWrap: the row no longer wraps (a spacer head at its end goes).
    fn unwrap(&mut self) {
        self.cursor.pending = false;
        let (y, last) = (self.cursor.y, self.cols - 1);
        if self.line(y).wrapped {
            self.line_mut(y).wrapped = false;
            if self.line(y).cells[last].wide == Wide::Spacer {
                self.clear(y, last..last + 1);
            }
        }
    }

    /// Ghostty's splitCellBoundary: a wide character cut by column `x` of the cursor's row is erased.
    fn split(&mut self, x: usize) {
        let y = self.cursor.y;
        if x == self.cols {
            if self.line(y).wrapped && self.line(y).cells[x - 1].wide == Wide::Spacer {
                self.clear(y, x - 1..x);
            }
            return;
        }
        if x <= 1 && y > 0 && self.line(y - 1).wrapped && self.line(y).cells[0].wide == Wide::Wide && self.line(y - 1).cells[self.cols - 1].wide == Wide::Spacer {
            self.clear(y - 1, self.cols - 1..self.cols);
        }
        if x > 0 && self.line(y).cells[x - 1].wide == Wide::Wide {
            self.clear(y, x - 1..x + 1);
        }
    }

    /// ICH: blanks at the cursor, the rest of the row up to the right margin moves right (cells pushed past it go).
    pub(crate) fn insert_blanks(&mut self, count: usize) {
        self.cursor.pending = false;
        let (x, y, cols) = (self.cursor.x, self.cursor.y, self.right + 1);
        if count == 0 || x < self.left || x >= cols {
            return;
        }
        if self.line(y).cells[x].wide == Wide::Tail {
            self.clear(y, x - 1..x + 1);
        }
        let room = cols - x;
        if self.line(y).cells[cols - 1].wide == Wide::Wide {
            self.clear(y, cols - 1..(cols + 1).min(self.cols));
        }
        let n = count.min(room);
        let kept = room - n;
        if kept > 0 && self.line(y).cells[x + kept - 1].wide == Wide::Wide {
            self.clear(y, x + kept - 1..x + kept + 1);
        }
        self.line_mut(y).cells[x..cols].rotate_right(n);
        self.clear(y, x..x + n);
    }

    /// DCH: cells at the cursor go, the rest of the row up to the right margin moves left, blanks come in there.
    pub(crate) fn delete_chars(&mut self, count: usize) {
        let (x, y, cols) = (self.cursor.x, self.cursor.y, self.right + 1);
        if count == 0 || x < self.left || x >= cols {
            return;
        }
        let n = count.min(cols - x);
        self.split(x);
        self.split(x + n);
        self.split(cols);
        self.line_mut(y).cells[x..cols].rotate_left(n);
        self.clear(y, cols - n..cols);
        self.unwrap();
    }

    /// DECSLRM (with mode 69): the left and right margins (invalid ones are ignored); the cursor goes home.
    pub(crate) fn columns(&mut self, left: u16, right: u16) {
        let (left, right) = (usize::from(left.max(1)), if right == 0 { self.cols } else { usize::from(right).min(self.cols) });
        if self.get(mode::MARGINS) && left < right {
            (self.left, self.right) = (left - 1, right - 1);
            self.goto(1, 1);
        }
    }

    /// ECH: cells from the cursor erased (a wide character at the end whole).
    pub(crate) fn erase_chars(&mut self, count: usize) {
        let (x, y) = (self.cursor.x, self.cursor.y);
        let rest = self.cols - x;
        let mut n = rest.min(count.max(1));
        if n != rest && self.line(y).cells[x + n - 1].wide == Wide::Wide {
            n += 1;
        }
        self.split(x);
        self.split(x + n);
        self.unwrap();
        let guarded = self.guarded(false);
        self.erase(y, x..x + n, guarded);
    }

    /// EL: 0 to the end (the row stops wrapping), 1 from the start, 2 all of it; `selective` (DECSEL): protected cells
    /// stay.
    pub(crate) fn erase_line(&mut self, kind: u16, selective: bool) {
        let (x, y) = (self.cursor.x, self.cursor.y);
        let range = match kind {
            0 => {
                let x = if x > 0 && self.line(y).cells[x].wide == Wide::Tail { x - 1 } else { x };
                self.unwrap();
                x..self.cols
            }
            1 => 0..(if self.line(y).cells[x].wide == Wide::Wide { x + 2 } else { x + 1 }).min(self.cols),
            2 => {
                self.unwrap();
                0..self.cols
            }
            _ => return,
        };
        self.cursor.pending = false;
        let guarded = self.guarded(selective);
        self.erase(y, range, guarded);
    }

    /// ED: 0 below, 1 above, 2 all, 3 the scrollback, 22 the screen's rows into the scrollback; `selective` (DECSED):
    /// protected cells stay.
    pub(crate) fn erase_display(&mut self, kind: u16, selective: bool) {
        let (y, guarded) = (self.cursor.y, self.guarded(selective));
        match kind {
            0 => {
                self.erase_line(0, selective);
                (y + 1..self.rows).for_each(|row| self.clear_row(row, guarded));
            }
            1 => {
                self.erase_line(1, selective);
                (0..y).for_each(|row| self.clear_row(row, guarded));
            }
            2 => {
                // At a shell's prompt on the primary screen, the screen goes into the scrollback first (Ghostty).
                if !self.alt && self.at_prompt() {
                    self.scroll_clear();
                }
                (0..self.rows).for_each(|row| self.clear_row(row, guarded));
                self.cursor.pending = false;
                self.clear_placements();
            }
            3 => {
                self.next();
                self.history_cleared();
                self.scrollback.clear();
            }
            22 => {
                self.scroll_clear();
                (0..self.rows).for_each(|row| self.clear_row(row, false));
                self.cursor.pending = false;
                self.clear_placements();
            }
            _ => {}
        }
    }

    /// Ghostty's scrollClear: the rows up to the last with text scroll up into the scrollback (placements with them);
    /// the cursor stays on its row, or goes home when its row went.
    fn scroll_clear(&mut self) {
        let (x, y) = (self.cursor.x, self.cursor.y);
        let count = (0..self.rows).rev().find(|row| (0..self.cols).any(|x| self.line(*row).written(x))).map_or(0, |last| last + 1);
        let (rows, history) = (self.rows, !self.alt);
        self.pinned(|term| term.leaving(count, history, true), |term| (0..count).for_each(|_| term.scroll_region(0, rows - 1, history)));
        (self.cursor.x, self.cursor.y) = if y >= count { (x, y - count) } else { (0, 0) };
    }

    /// DECSTR (Ghostty's softReset): modes a program may have left (cursor shown, insert, origin, autowrap, reverse
    /// wrap, keyboard, cursor keys, keypad, left/right margins) and the cursor's shape back to their defaults, the scroll
    /// region and margins whole, the pen plain and unprotected (what it writes for a shell stays), charsets, the saved
    /// cursor forgotten, the status line left, modifyOtherKeys off, the palette a program set gone.
    pub(crate) fn soft_reset(&mut self) {
        self.checksum = self.config.checksum.unwrap_or(0) & 31;
        for (value, ansi) in [(25, false), (4, true), (6, false), (7, false), (45, false), (1045, false), (2, true), (1, false), (66, false), (69, false)] {
            let index = crate::term::find(value, ansi).unwrap();
            self.set(index, MODES[index].2);
        }
        (self.top, self.bottom, self.left, self.right) = (0, self.rows - 1, 0, self.cols - 1);
        let style = &mut self.cursor.pen.style;
        *style = crate::cell::Style { flags: style.flags & flag::SEMANTIC, ..Default::default() };
        (self.charsets, self.aside, self.modify_other_keys, self.shape) = (Charsets::default(), false, false, Shape::Block);
        let buffer = &mut self.buffers[usize::from(self.alt)];
        (buffer.saved, buffer.protection) = (None, Protection::Off);
        self.set(mode::BLINK, true);
        self.plain_palette();
    }

    /// DECALN: the margins whole, origin off, every cell an `E` in the pen's colors (its other attributes go), home.
    pub(crate) fn decaln(&mut self) {
        let style = &mut self.cursor.pen.style;
        *style = crate::cell::Style { fg: style.fg, bg: style.bg, flags: style.flags & !flag::DRAWN, ..Default::default() };
        (self.top, self.bottom, self.left, self.right) = (0, self.rows - 1, 0, self.cols - 1);
        self.set(mode::ORIGIN, false);
        let attr = Attr { style: crate::cell::Style { fg: self.cursor.pen.style.fg, bg: self.cursor.pen.style.bg, ..Default::default() }, link: None };
        for y in 0..self.rows {
            self.clear_row(y, false);
            let line = self.line_mut(y);
            let attr = line.intern(&attr, 0);
            line.cells.fill(crate::cell::Cell { text: u32::from(b'E'), attr, wide: Wide::Narrow });
        }
        self.goto(1, 1);
    }

    /// DECSTBM: the scroll region (invalid ones are ignored); the cursor goes home.
    pub(crate) fn region(&mut self, top: u16, bottom: u16) {
        let (top, bottom) = (usize::from(top.max(1)), if bottom == 0 { self.rows } else { usize::from(bottom).min(self.rows) });
        if top < bottom {
            (self.top, self.bottom) = (top - 1, bottom - 1);
            self.goto(1, 1);
        }
    }

    /// DECSC: place, pen (without its hyperlink), pending wrap, origin mode, charsets.
    pub(crate) fn save_cursor(&mut self) {
        let cursor = Cursor { pen: Attr { link: None, ..self.cursor.pen.clone() }, ..self.cursor.clone() };
        self.buffers[usize::from(self.alt)].saved = Some(Saved { cursor, origin: self.get(mode::ORIGIN), charsets: self.charsets });
    }

    /// DECRC: what DECSC saved, but the hyperlink and what the pen writes for a shell (Ghostty saves neither).
    pub(crate) fn restore_cursor(&mut self) {
        let saved = self.buffers[usize::from(self.alt)].saved.clone().unwrap_or_default();
        let (link, semantic, eol) = (self.cursor.pen.link.take(), self.cursor.pen.style.semantic(), self.cursor.eol);
        self.cursor = Cursor { pen: Attr { link, ..saved.cursor.pen }, x: saved.cursor.x.min(self.cols - 1), y: saved.cursor.y.min(self.rows - 1), eol, ..saved.cursor };
        self.cursor.pen.style.set_semantic(semantic);
        self.charsets = saved.charsets;
        self.set(mode::ORIGIN, saved.origin);
    }

    /// Modes 47, 1047, 1049: the alternate screen on or off (1047 erases it when leaving, 1049 saves the cursor and erases
    /// it when entering, and restores the cursor when leaving). The cursor goes along; an open hyperlink ends.
    pub(crate) fn switch(&mut self, mode: u16, on: bool) {
        if mode == 1047 && !on && self.alt {
            self.erase_display(2, false);
        }
        if mode == 1049 && on {
            self.save_cursor();
        }
        if on != self.alt {
            self.cursor.pen.link = None;
            std::mem::swap(&mut self.cursor, &mut self.other);
            if mode != 1049 || on { self.cursor.clone_from(&self.other); }
            self.alt = on;
        }
        if mode == 1049 && on {
            self.erase_display(2, false);
        }
        if mode == 1049 && !on {
            self.restore_cursor();
        }
    }

    /// REP: the last character printed, again. A printable ASCII one goes to `print_ascii` in slices of up to 4096, so
    /// plain rows take the run path (upstream Terminal.printRepeat); `print_ascii` hands each character to
    /// `print_char` wherever the run path does not apply. One repeat, or another character, prints one at a time.
    pub(crate) fn repeat(&mut self, n: usize) {
        let Some(point) = self.previous else { return };
        let mut remaining = n.max(1);
        match u8::try_from(point) {
            Ok(byte @ 0x20..=0x7e) if remaining > 1 => {
                let slice = [byte; 4096];
                while remaining > 0 {
                    let count = remaining.min(slice.len());
                    self.print_ascii(&slice[..count]);
                    remaining -= count;
                }
            }
            _ => (0..remaining).for_each(|_| self.print_char(point)),
        }
    }
}
