//! Independent reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/core/src/system/capture/screen.rs`.
//! Original source SHA256: 9122b60fc9093edf64d06b0633c18655819e833cd0851b78ed71cdac27575429.
use super::*;
impl<P:Clone> Screen<P> {
    /// Draws a character of `width` cells at the cursor (wrapping first when a row is full and autowrap is on). A screen
    /// of no size has no right edge: past its columns nothing is kept (a stream of long lines that is no terminal).
    pub(super) fn print(&mut self, byte: u8, writer: Option<P>, width: usize) {
        if width == 0 {
            return;
        }
        if self.size.is_none() && self.cursor.c + width > self.cols {
            self.cursor.c += width;
            return;
        }
        let wraps = self.autowrap && self.size.is_some();
        if self.cursor.pending && wraps || width == 2 && self.cursor.c + 1 == self.cols && wraps {
            let (r, cols) = (self.cursor.r, self.cols);
            if !self.cursor.pending {
                let cells = &mut self.rows_mut()[r].cells;
                cells.resize_with(cols, Cell::blank);
                cells[cols - 1] = Cell { wide: Wide::Spacer, ..Cell::blank() };
            }
            self.rows_mut()[r].wrapped = true;
            self.cursor.c = 0;
            self.index();
        }
        if width == 2 && self.cursor.c + 1 == self.cols {
            return;
        }
        let (r, c) = (self.cursor.r, self.cursor.c);
        if self.insert {
            self.shift(c, width, true);
        }
        let before = self.run.and_then(|(row, column)| {
            let cell = self.rows_mut().get_mut(row)?.cells.get_mut(column)?;
            cell.links.1 = Some(byte);
            Some(cell.byte)
        });
        let cells = &mut self.rows_mut()[r].cells;
        unsplit(cells, c, c + width);
        if cells.len() < c + width {
            cells.resize_with(c + width, Cell::blank);
        }
        let links = (before, None);
        cells[c] = Cell { byte, writer: writer.clone(), wide: if width == 2 { Wide::Head } else { Wide::No }, links };
        if width == 2 {
            cells[c + 1] = Cell { byte, writer: writer.clone(), wide: Wide::Tail, links };
        }
        self.run = Some((r, c));
        self.rows_mut()[r].drawn = true;
        self.last = Some((byte, writer, width));
        self.cursor.pending = c + width >= self.cols && wraps;
        self.cursor.c = if self.size.is_some() { (c + width).min(self.cols - 1) } else { c + width };
    }

    /// Line feed: down a row, scrolling the region at its bottom.
    pub(super) fn index(&mut self) {
        self.cursor.pending = false;
        if self.cursor.r == self.bottom {
            self.scroll(self.top, self.bottom, true, true);
        } else if self.cursor.r + 1 < self.rows {
            self.cursor.r += 1;
        }
    }

    pub(super) fn reverse(&mut self) {
        self.cursor.pending = false;
        if self.cursor.r == self.top {
            self.scroll(self.top, self.bottom, false, false);
        } else {
            self.cursor.r = self.cursor.r.saturating_sub(1);
        }
    }

    /// Rows `top..=bottom` move up (a blank row comes in at `bottom`) or down (at `top`); the row pushed out leaves.
    /// A line feed (`keep`) that scrolls the normal screen's whole-screen region puts its top row in the history.
    pub(super) fn scroll(&mut self, top: usize, bottom: usize, up: bool, keep: bool) {
        let buffer = usize::from(self.alternate);
        self.run = self.run.and_then(|(row, column)| match (up, row) {
            (_, row) if row < top || row > bottom => Some((row, column)),
            (true, row) if row > top => Some((row - 1, column)),
            (false, row) if row < bottom => Some((row + 1, column)),
            _ => None,
        });
        let out = if up { top } else { bottom };
        self.leave(buffer, out);
        let row = self.buffers[buffer].remove(out).unwrap_or_else(Row::blank);
        if keep && buffer == 0 && top == 0 && bottom + 1 == self.rows && self.size.is_some() {
            self.history.push_back(Row { drawn: false, ..row });
            if self.history.len() > HISTORY {
                self.history.pop_front();
            }
        }
        self.buffers[buffer].insert(if up { bottom } else { top }, Row::blank());
    }

    /// Inserts (`insert`) or deletes `n` cells at `column` of the cursor's row; the row keeps its width.
    pub(super) fn shift(&mut self, column: usize, n: usize, insert: bool) {
        self.cursor.pending = false;
        let (r, cols) = (self.cursor.r, self.cols);
        let cells = &mut self.rows_mut()[r].cells;
        if column >= cells.len() {
            return;
        }
        unsplit(cells, column, column);
        if insert {
            let n = n.min(cols - column);
            cells.splice(column..column, (0..n).map(|_| Cell::blank()));
            cut(cells, cols);
        } else {
            let end = (column + n).min(cells.len());
            unsplit(cells, end, end);
            cells.drain(column..end);
        }
    }

    /// Forward `n` tab stops; at the last column the cursor stays and a pending wrap with it.
    pub(super) fn tab(&mut self, n: usize) {
        for _ in 0..n {
            let next = (self.cursor.c + 1..self.cols).find(|column| self.stop(*column)).unwrap_or(self.cols - 1);
            if next != self.cursor.c {
                self.cursor = Cursor { c: next, pending: false, ..self.cursor };
            }
        }
    }

    pub(super) fn tab_back(&mut self, n: usize) {
        for _ in 0..n {
            let previous = (0..self.cursor.c).rev().find(|column| self.stop(*column)).unwrap_or(0);
            self.cursor = Cursor { c: previous, pending: false, ..self.cursor };
        }
    }

    pub(super) fn erase_display(&mut self, mode: usize) {
        let row = self.cursor.r;
        match mode {
            0 => {
                self.erase_line(0);
                (row + 1..self.rows).for_each(|row| self.clear(usize::from(self.alternate), row));
            }
            1 => {
                self.erase_line(1);
                (0..row).for_each(|row| self.clear(usize::from(self.alternate), row));
            }
            2 => (0..self.rows).for_each(|row| self.clear(usize::from(self.alternate), row)),
            3 if !self.alternate => self.history.clear(),
            _ => {}
        }
    }

    pub(super) fn erase_line(&mut self, mode: usize) {
        self.cursor.pending = false;
        let (r, column) = (self.cursor.r, self.cursor.c);
        let row = &mut self.rows_mut()[r];
        match mode {
            0 => {
                unsplit(&mut row.cells, column, column);
                row.cells.truncate(column);
                row.wrapped = false;
            }
            1 => {
                unsplit(&mut row.cells, column + 1, column + 1);
                row.cells.iter_mut().take(column + 1).for_each(|cell| *cell = Cell::blank());
            }
            _ => {
                row.cells.clear();
                row.wrapped = false;
            }
        }
    }

    /// A row's content leaves the screen (returned if drawn since it was last returned) and the row is blank.
    pub(super) fn clear(&mut self, buffer: usize, row: usize) {
        self.leave(buffer, row);
        self.buffers[buffer][row] = Row::blank();
    }

    pub(super) fn leave(&mut self, buffer: usize, row: usize) {
        let rows = &self.buffers[buffer];
        if rows[row].drawn {
            let line = joined(rows.iter().skip(row), self.cols, None);
            if line.cells.iter().any(Option::is_some) {
                self.gone.push(line);
            }
            self.buffers[buffer][row].drawn = false;
        }
    }

    /// Both buffers blank, no history, the whole screen the scroll region, default modes and tab stops, the cursor home.
    pub(super) fn reset(&mut self) {
        self.run = None;
        // The alternate buffer is made when a program first shows it: most streams never do.
        self.buffers = [(0..self.rows).map(|_| Row::blank()).collect(), VecDeque::new()];
        self.history.clear();
        (self.alternate, self.top, self.bottom, self.autowrap, self.insert) = (false, 0, self.rows - 1, true, false);
        (self.cursor, self.saved) = (Cursor::default(), [Cursor::default(); 2]);
        self.tabs = None;
    }

    pub(super) fn stop(&self, column: usize) -> bool {
        self.tabs.as_ref().map_or(column > 0 && column % 8 == 0, |tabs| tabs[column])
    }

    pub(super) fn stops(&mut self) -> &mut Vec<bool> {
        let cols = self.cols;
        self.tabs.get_or_insert_with(|| (0..cols).map(|column| column > 0 && column % 8 == 0).collect())
    }
}

