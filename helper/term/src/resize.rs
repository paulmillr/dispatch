//! A new size, as Ghostty resizes (its page list; the app's terminal ports it): the primary screen and its scrollback
//! are one list that rewraps when the width changes (autowrap on; else rows are cut); when rows shrink, blank rows at
//! the bottom go first, when they grow the scrollback comes back if the cursor is on the bottom row; the cursor and the
//! saved cursors keep their places; the alternate screen is cut. Every row is new, and the scrollback starts a new run
//! of positions.

use crate::cell::{Cell, Color, Line, Prompt, Semantic, Wide};
use crate::sync::Row;
use crate::term::{Cursor, Term, mode};
use std::collections::VecDeque;

pub const MAX_SIDE: u16 = 4096;
pub const MAX_CELLS: usize = 262_144;

/// Preserve the requested width where possible so wrapping stays predictable.
pub fn grid(cols: u16, rows: u16) -> (u16, u16) {
    let cols = cols.clamp(1, MAX_SIDE);
    let rows = usize::from(rows.clamp(1, MAX_SIDE)).min(MAX_CELLS / usize::from(cols));
    (cols, rows as u16)
}

/// Ghostty's empty cell: no text and no attributes (an erased cell with a background is not empty).
fn empty(cell: Cell) -> bool {
    cell.text == 0 && cell.attr == 0 && cell.wide == Wide::Narrow
}

/// Places Ghostty tracks through a resize (its pins): the cursor first, then the saved cursor; each (row in the list:
/// scrollback then screen, column).
type Points = Vec<(usize, usize)>;

/// `rows` rewrapped to `cols` cells (Ghostty's reflow). The live cursor retains blanks before its next write; other
/// pins in trailing blanks first clamp to the destination's remaining width. All pins then follow their source cells.
fn rewrap(rows: &mut [Line], points: &[(usize, usize)], cols: usize) -> (Vec<Line>, Points) {
    let (mut out, mut places) = (Vec::new(), vec![(0, 0); points.len()]);
    let (mut line, mut x) = (Line::new(cols, Color::Default), 0);
    for index in 0..rows.len() {
        // fast-path: a line of one row that fits (no point on it, no spacer) stays as it is, only its width changes.
        let row = &rows[index];
        if (index == 0 || !rows[index - 1].wrapped) && !row.wrapped && row.used() <= cols && points.iter().all(|(y, _)| *y != index) && row.cells.iter().all(|cell| cell.wide != Wide::Spacer) {
            let mut line = std::mem::take(&mut rows[index]);
            line.cells.resize(cols, Cell::default());
            line.compact();
            out.push(line);
            continue;
        }
        let len = if row.wrapped { row.cells.len() } else {
            row.cells.iter().rposition(|cell| !empty(*cell)).map_or(usize::from(row.prompt != Prompt::None), |x| x + 1)
        };
        let dst = if x == cols { 0 } else { x };
        let pins: Vec<_> = points.iter().enumerate().filter(|(_, (y, _))| *y == index).map(|(point, (_, x))| {
            (point, if point != 0 && *x >= len { (*x).min(cols - 1 - dst) } else { *x })
        }).collect();
        let len = pins.iter().fold(len, |len, (_, x)| len.max(x + 1));
        // A row takes the prompt mark of the last row whose cells it holds (Ghostty's copyRowMetadata).
        line.prompt = row.prompt;
        let mut cells = row.cells.iter().copied().enumerate().take(len).peekable();
        while let Some((at, cell)) = cells.next() {
            let need = if cell.wide == Wide::Wide { 2 } else { 1 };
            if x == cols || need == 2 && cols > 1 && x + need > cols {
                if need == 2 && x + 1 == cols {
                    line.cells[x].wide = Wide::Spacer;
                }
                line.wrapped = true;
                out.push(std::mem::replace(&mut line, Line::new(cols, Color::Default)));
                x = 0;
            }
            let tail = if need == 2 { cells.next_if(|(_, cell)| cell.wide == Wide::Tail) } else { None };
            for (at, cell) in std::iter::once((at, cell)).chain(tail) {
                for (point, pin) in &pins {
                    if *pin == at {
                        places[*point] = (out.len(), x);
                    }
                }
                if cell.wide == Wide::Spacer || cell.wide == Wide::Tail && cols == 1 {
                    continue;
                }
                line.cells[x] = if need == 2 && cols == 1 { Cell::default() } else { line.adopt(row, cell) };
                line.prompt = row.prompt;
                x += 1;
            }
        }
        if !row.wrapped || index + 1 == rows.len() {
            out.push(std::mem::replace(&mut line, Line::new(cols, Color::Default)));
            x = 0;
        }
    }
    (out, places)
}

/// `all` (the scrollback, then the screen from row `top`) made `rows` tall (Ghostty's resize without reflow): fewer:
/// rows without text at the bottom, below every point, go first, then the top rows go to the scrollback; more: the
/// scrollback comes back when the cursor is on the bottom row, then blank rows come in at the bottom.
fn fit(all: &mut Vec<Line>, top: &mut usize, points: &[(usize, usize)], rows: usize, cols: usize) {
    let (pull, floor) = (points[0].0 + 1 >= all.len(), points.iter().map(|(y, _)| y + 1).max().unwrap_or(0));
    while all.len() - *top > rows && all.len() > floor && all.last().is_some_and(|line| line.cells.iter().all(|cell| cell.text == 0)) {
        all.pop();
    }
    if pull {
        *top -= (rows + *top).saturating_sub(all.len()).min(*top);
    }
    all.resize_with(all.len().max(*top + rows), || Line::new(cols, Color::Default));
    *top = all.len() - rows;
}

/// `all` rewrapped to `cols` as Ghostty reflows its page list: scrollback and screen as one list, blank rows after the
/// last text and the last point left out; the screen is the last rows (blank rows added when too few), then as many
/// rows below the cursor as it had, less the rows its line now needs more.
fn reflow(all: &mut Vec<Line>, top: &mut usize, points: &mut Points, cols: usize) {
    let height = all.len() - *top;
    let continued = |rows: &[Line], from: usize, to: usize| (from.max(1)..=to).filter(|y| rows[y - 1].wrapped).count();
    let (below, before) = (all.len() - points[0].0 - 1, continued(all, *top, points[0].0));
    let end = all.iter().rposition(|line| line.wrapped || line.prompt != Prompt::None || line.cells.iter().any(|cell| !empty(*cell))).map_or(0, |y| y + 1);
    all.truncate(end.max(points.iter().map(|(y, _)| y + 1).max().unwrap_or(0)));
    let (mut lines, places) = rewrap(all, points, cols);
    lines.resize_with(lines.len().max(height), || Line::new(cols, Color::Default));
    let mut start = lines.len() - height;
    if places[0].0 >= start {
        let more = below.saturating_sub(continued(&lines, start, places[0].0).saturating_sub(before)).saturating_sub(lines.len() - places[0].0 - 1);
        lines.resize_with(lines.len() + more, || Line::new(cols, Color::Default));
        start += more;
    }
    (*all, *top, *points) = (lines, start, places);
}

impl Term {
    /// The terminal's new size (the program learns it from the pty; in-band size reports, mode 2048, are returned).
    pub fn resize(&mut self, cols: u16, rows: u16) -> Vec<u8> {
        let (cols, rows) = grid(cols, rows);
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        self.set(mode::SYNC, false);
        if (cols, rows) != (self.cols, self.rows) {
            self.reshape(cols, rows);
            if self.get(mode::SIZE_REPORTS) && self.config.answers.extended {
                self.size_report(48);
            }
        }
        self.commit();
        std::mem::take(&mut self.reply)
    }

    /// DECCOLM changes the live grids only. Keep history and its placement identities intact.
    pub(crate) fn deccolm(&mut self, cols: usize) {
        (self.top, self.bottom, self.left, self.right) = (0, self.rows - 1, 0, cols - 1);
        if self.cols == cols { return }
        self.cols = cols;
        self.reset_tabs();
        let next = self.next();
        let clamp = |cursor: &mut Cursor| {
            cursor.x = cursor.x.min(cols - 1);
            cursor.pending = false;
            cursor.over = 0;
        };
        clamp(&mut self.cursor);
        clamp(&mut self.other);
        for buffer in &mut self.buffers {
            if let Some(saved) = &mut buffer.saved { clamp(&mut saved.cursor); }
            for row in &mut buffer.rows {
                row.line = cut(std::mem::take(&mut row.line), cols);
                row.version = next;
            }
        }
    }

    pub(crate) fn reshape(&mut self, cols: usize, rows: usize) {
        let saved = |term: &Term, buffer: usize| term.buffers[buffer].saved.as_ref().map(|saved| (saved.cursor.y, saved.cursor.x));
        // Each buffer as one list with its independent live and saved cursors. The alternate screen has no scrollback
        // and is cut, not rewrapped.
        // Placements are points too (Ghostty tracks their pins), after the cursors.
        let floor = self.scrollback.range().0;
        let mut primary = self.scrollback.take_all();
        let top = primary.len();
        let anchors = [self.anchors(0, floor, top), self.anchors(1, 0, 0)];
        primary.extend(self.buffers[0].rows.iter().map(|row| row.line.clone()));
        let cursors = if self.alt { [&self.other, &self.cursor] } else { [&self.cursor, &self.other] };
        let [main, alt] = cursors.map(|cursor| (cursor.y, cursor.x));
        let alternate = self.buffers[1].rows.iter().map(|row| row.line.clone()).collect();
        let mut lists = [(primary, top, vec![main], self.get(mode::WRAP)), (alternate, 0, vec![alt], false)];
        for (buffer, (all, top, points, wrap)) in lists.iter_mut().enumerate() {
            points.extend(saved(self, buffer));
            for point in points.iter_mut() {
                point.0 += *top;
            }
            points.extend(anchors[buffer].iter().map(|(_, point)| *point));
            // Ghostty's order: when narrower and rewrapping, rows first; else columns first.
            let first = *wrap && cols < self.cols;
            if first {
                fit(all, top, points, rows, self.cols);
            }
            // History may still have the width it had before DECCOLM.
            let changed = cols != self.cols || all.iter().any(|line| line.cells.len() != cols);
            if changed && *wrap {
                reflow(all, top, points, cols);
            } else if changed {
                *all = std::mem::take(all).into_iter().map(|line| cut(line, cols)).collect();
            }
            if !first {
                fit(all, top, points, rows, cols);
            }
        }
        let next = self.next();
        let [(mut primary, top, points, _), (alternate, alt_top, alt_points, _)] = lists;
        // A prompt the shell redraws is cleared for it (the primary screen's cursor at a prompt or input).
        let pen = if self.alt { &self.other.pen } else { &self.cursor.pen };
        if pen.style.semantic() != Semantic::Output {
            crate::prompt::redraw(&mut primary, points[0].0, self.redraw);
        }
        let screen = primary.split_off(top);
        let start = self.scrollback.range().1;
        self.scrollback.set_batch(rows);
        for mut line in primary {
            self.scrollback.push(next, &mut line);
        }
        for (buffer, lines) in [(0, screen), (1, alternate.into_iter().skip(alt_top).collect())] {
            let rows: VecDeque<Row> = lines.into_iter().map(|line| {
                self.ids += 1;
                Row { id: self.ids, version: next, line }
            }).collect();
            (self.buffers[buffer].rows, self.buffers[buffer].moved) = (rows, next);
        }
        for ((buffer, (top, points)), anchors) in [(0, (top, &points)), (1, (alt_top, &alt_points))].into_iter().zip(anchors) {
            let count = anchors.len();
            self.reanchor(buffer, anchors.into_iter().map(|(key, _)| key).collect(), &points[points.len() - count..], top, start);
        }
        (self.cols, self.rows, self.top, self.bottom, self.left, self.right) = (cols, rows, 0, rows - 1, 0, cols - 1);
        if self.tabs.len() != cols {
            self.reset_tabs();
        }
        // Track the same character; pending wrap off the new right edge becomes the next cell (Ghostty).
        let place = |cursor: &mut Cursor, top: usize, (y, x): (usize, usize)| {
            (cursor.y, cursor.x) = if y >= top { (y - top, x.min(cols - 1)) } else { (0, 0) };
            cursor.over = 0;
            if cursor.pending && cursor.x != cols - 1 {
                (cursor.x, cursor.pending) = (cursor.x + 1, false);
            }
        };
        let positions = [(top, points[0]), (alt_top, alt_points[0])];
        for (cursor, buffer) in [(&mut self.cursor, usize::from(self.alt)), (&mut self.other, usize::from(!self.alt))] {
            let (top, point) = positions[buffer];
            place(cursor, top, point);
        }
        for (buffer, top, points) in [(0, top, points), (1, alt_top, alt_points)] {
            if let Some(saved) = self.buffers[buffer].saved.as_mut() {
                let cursor = &mut saved.cursor;
                cursor.pending &= points[1].0 >= top;
                place(cursor, top, points[1]);
            }
        }
        self.dropped();
    }
}

/// A line cut (or padded) to `cols` cells, not wrapping; a wide character cut in two goes.
fn cut(mut line: Line, cols: usize) -> Line {
    if line.cells.len() > cols && line.cells[cols - 1].wide == Wide::Wide {
        line.cells[cols - 1] = Cell::default();
    }
    line.cells.resize(cols, Cell::default());
    line.wrapped = false;
    line
}

#[cfg(test)]
#[path = "resize.test.rs"]
mod tests;
