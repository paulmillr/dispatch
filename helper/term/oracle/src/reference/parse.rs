//! Independent reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/core/src/system/capture/screen.rs`.
//! Original source SHA256: 9122b60fc9093edf64d06b0633c18655819e833cd0851b78ed71cdac27575429.
use super::*;
impl<P:Clone> Screen<P> {
    pub(super) fn step(&mut self, byte: u8, writer: &dyn Fn() -> P) {
        self.state = match (self.state, byte) {
            (State::Utf8, 0x80..=0xbf) => {
                self.utf8.0.push(byte);
                if self.utf8.0.len() < utf8_length(self.utf8.0[0]) {
                    return;
                }
                self.character();
                State::Ground
            }
            (State::Utf8, _) => {
                self.character();
                self.state = State::Ground;
                return self.step(byte, writer);
            }
            (State::Ground | State::Csi, 0x1b) => {
                self.run = None;
                State::Esc
            }
            (State::Ground | State::Csi, 0..=0x1f) => {
                self.control(byte);
                self.state
            }
            (State::Ground, 0x7f) => State::Ground,
            (State::Ground, 0xc0..=0xff) => {
                self.utf8 = (vec![byte], Some(writer()));
                State::Utf8
            }
            // A byte that starts no character (a lone continuation) shows as one cell.
            (State::Ground, 0x80..=0xbf) => {
                self.print(b'?', Some(writer()), 1);
                State::Ground
            }
            (State::Ground, _) => {
                self.print(byte, Some(writer()), 1);
                State::Ground
            }
            (State::Esc, b'[') => {
                self.params.clear();
                State::Csi
            }
            (State::Esc, b']') => State::String { bell: true },
            (State::Esc, b'P' | b'_' | b'^' | b'X') => State::String { bell: false },
            (State::Esc, b'(' | b')' | b'*' | b'+') => State::Designate,
            (State::Esc | State::Intermediate, 0x20..=0x2f) => State::Intermediate,
            (State::Esc, _) => {
                self.escape(byte);
                State::Ground
            }
            (State::Intermediate | State::Designate, _) => State::Ground,
            (State::Csi, 0x20..=0x3f) => {
                self.params.push(byte);
                State::Csi
            }
            (State::Csi, 0x40..=0x7e) => {
                self.csi(byte);
                State::Ground
            }
            (State::Csi, _) => State::Ground,
            (State::String { bell: true }, 0x07) => State::Ground,
            (State::String { bell }, 0x1b) => State::StringEsc { bell },
            (State::String { bell }, _) => State::String { bell },
            (State::StringEsc { .. }, b'\\') => State::Ground,
            (State::StringEsc { bell }, _) => State::String { bell },
        };
    }

    /// The UTF-8 character read so far, drawn as '?' in as many cells as the terminal gives it.
    pub(super) fn character(&mut self) {
        let (bytes, writer) = std::mem::take(&mut self.utf8);
        let width = std::str::from_utf8(&bytes).ok().and_then(|text| text.chars().next()).map_or(1, |char| columns(char as u32));
        self.print(b'?', writer, width);
    }

    pub(super) fn control(&mut self, byte: u8) {
        self.run = None;
        match byte {
            b'\r' => self.cursor = Cursor { c: 0, pending: false, ..self.cursor },
            b'\n' | 0x0b | 0x0c => self.index(),
            0x08 => self.cursor = Cursor { c: self.cursor.c.saturating_sub(1), pending: false, ..self.cursor },
            b'\t' => self.tab(1),
            _ => {}
        }
    }

    pub(super) fn escape(&mut self, byte: u8) {
        match byte {
            b'7' => self.saved[usize::from(self.alternate)] = self.cursor,
            b'8' => self.cursor = self.saved[usize::from(self.alternate)],
            b'D' => self.index(),
            b'E' => {
                self.cursor.c = 0;
                self.index();
            }
            b'M' => self.reverse(),
            b'H' if self.cursor.c < self.cols => {
                let column = self.cursor.c;
                self.stops()[column] = true;
            }
            b'c' => {
                for buffer in 0..2 {
                    for row in 0..self.buffers[buffer].len() {
                        self.leave(buffer, row);
                    }
                }
                self.reset();
            }
            _ => {}
        }
    }

    pub(super) fn csi(&mut self, last: u8) {
        let params = std::mem::take(&mut self.params);
        // Private sequences other than modes, and any with intermediates (DECSTR, DECSCUSR, ...), draw nothing.
        let private = params.first() == Some(&b'?');
        if params.iter().any(|byte| (0x20..=0x2f).contains(byte)) || matches!(params.first(), Some(b'>' | b'<' | b'=')) {
            return;
        }
        let numbers: Vec<usize> = params[usize::from(private)..].split(|byte| *byte == b';')
            .map(|part| std::str::from_utf8(part).ok().and_then(|text| text.parse().ok()).unwrap_or(0)).collect();
        let at = |index: usize| numbers.get(index).copied().filter(|number| *number > 0).unwrap_or(1);
        if private {
            if matches!(last, b'h' | b'l') {
                for mode in &numbers {
                    self.mode(*mode, last == b'h');
                }
            }
            return;
        }
        let (n, cursor) = (at(0), self.cursor);
        let (rows, cols) = (self.rows, self.cols);
        let (top, bottom) = if (self.top..=self.bottom).contains(&cursor.r) { (self.top, self.bottom) } else { (0, rows - 1) };
        let r#move = |r: usize, c: usize| Cursor { r, c: c.min(cols - 1), pending: false, ..cursor };
        match last {
            b'@' => self.shift(cursor.c, n, true),
            b'A' => self.cursor = r#move(cursor.r.saturating_sub(n).max(top), cursor.c),
            b'B' | b'e' => self.cursor = r#move((cursor.r + n).min(bottom), cursor.c),
            b'C' | b'a' => self.cursor = r#move(cursor.r, cursor.c + n),
            b'D' => self.cursor = r#move(cursor.r, cursor.c.saturating_sub(n)),
            b'E' => self.cursor = r#move((cursor.r + n).min(bottom), 0),
            b'F' => self.cursor = r#move(cursor.r.saturating_sub(n).max(top), 0),
            b'G' | b'`' => self.cursor = r#move(cursor.r, n - 1),
            b'H' | b'f' => self.cursor = r#move(self.row(at(0)), at(1) - 1),
            b'd' => self.cursor = r#move(self.row(n), cursor.c),
            b'I' => self.tab(n),
            b'Z' => self.tab_back(n),
            b'J' => self.erase_display(numbers.first().copied().unwrap_or(0)),
            b'K' => self.erase_line(numbers.first().copied().unwrap_or(0)),
            b'L' | b'M' if (self.top..=self.bottom).contains(&cursor.r) => {
                for _ in 0..n.min(self.bottom + 1 - cursor.r) {
                    self.scroll(cursor.r, self.bottom, last == b'M', false);
                }
                self.cursor = r#move(cursor.r, 0);
            }
            b'P' => self.shift(cursor.c, n, false),
            b'S' => (0..n).for_each(|_| self.scroll(self.top, self.bottom, true, false)),
            b'T' if numbers.len() <= 1 => (0..n).for_each(|_| self.scroll(self.top, self.bottom, false, false)),
            b'X' => {
                self.cursor.pending = false;
                let end = (cursor.c + n).min(cols);
                let cells = &mut self.rows_mut()[cursor.r].cells;
                unsplit(cells, cursor.c, end);
                for column in cursor.c..end.min(cells.len()) {
                    cells[column] = Cell::blank();
                }
            }
            b'b' => {
                if let Some((byte, writer, width)) = self.last.clone() {
                    (0..n).for_each(|_| self.print(byte, writer.clone(), width));
                }
            }
            b'g' => match numbers.first().copied().unwrap_or(0) {
                0 if cursor.c < cols => self.stops()[cursor.c] = false,
                3 => self.stops().iter_mut().for_each(|stop| *stop = false),
                _ => {}
            },
            b'h' | b'l' if numbers.contains(&4) => self.insert = last == b'h',
            b'r' => {
                let (first, last) = (at(0) - 1, numbers.get(1).copied().filter(|n| *n > 0).unwrap_or(rows).min(rows) - 1);
                if first < last {
                    (self.top, self.bottom) = (first, last);
                    self.cursor = Cursor { r: if cursor.origin { first } else { 0 }, c: 0, pending: false, ..cursor };
                }
            }
            b's' => self.saved[usize::from(self.alternate)] = cursor,
            b'u' => self.cursor = self.saved[usize::from(self.alternate)],
            _ => {}
        }
    }

    /// The screen row of a CUP/VPA row (1-based): inside the scroll region in origin mode.
    pub(super) fn row(&self, number: usize) -> usize {
        if self.cursor.origin {
            (self.top + number - 1).min(self.bottom)
        } else {
            (number - 1).min(self.rows - 1)
        }
    }

    pub(super) fn mode(&mut self, mode: usize, on: bool) {
        match mode {
            6 => {
                self.cursor.origin = on;
                self.cursor = Cursor { r: if on { self.top } else { 0 }, c: 0, pending: false, ..self.cursor };
            }
            7 => self.autowrap = on,
            47 | 1047 | 1049 if on != self.alternate => {
                if mode == 1049 && on {
                    self.saved[1] = self.cursor;
                }
                let rows = self.rows;
                self.buffers[1].resize_with(rows, Row::blank);
                for row in 0..self.rows {
                    self.leave(usize::from(self.alternate), row);
                }
                if on && mode == 1049 || !on && mode == 1047 {
                    for row in 0..self.rows {
                        self.clear(1, row);
                    }
                }
                (self.alternate, self.run) = (on, None);
                if mode == 1049 && !on {
                    self.cursor = self.saved[1];
                }
            }
            1048 if on => self.saved[usize::from(self.alternate)] = self.cursor,
            1048 => self.cursor = self.saved[usize::from(self.alternate)],
            _ => {}
        }
    }

}
fn utf8_length(lead: u8) -> usize {
    match lead {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

