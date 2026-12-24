//! Independent reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/core/src/system/capture/screen.rs`.
//! Original source SHA256: 9122b60fc9093edf64d06b0633c18655819e833cd0851b78ed71cdac27575429.
use super::*;
/// A wide character the cells `start..end` cut in two is blank on both sides.
pub(super) fn unsplit<P>(cells: &mut [Cell<P>], start: usize, end: usize) {
    if cells.get(start).is_some_and(|cell| cell.wide == Wide::Tail) {
        cells[start - 1] = Cell::blank();
        cells[start] = Cell::blank();
    }
    if end > 0 && cells.get(end - 1).is_some_and(|cell| cell.wide == Wide::Head) && end <= cells.len() {
        cells[end - 1] = Cell::blank();
        if let Some(tail) = cells.get_mut(end) {
            *tail = Cell::blank();
        }
    }
}

/// A row cut to `columns` cells (a wide character cut in two goes).
pub(super) fn cut<P>(cells: &mut Vec<Cell<P>>, columns: usize) {
    if cells.len() > columns {
        unsplit(cells, columns, columns);
        cells.truncate(columns);
    }
}

/// The line starting at the first of `rows` (it and the rows it wraps into): wrapped rows give `cols` cells each.
pub(super) fn joined<'a, P: Clone + 'a>(rows: impl Iterator<Item = &'a Row<P>>, cols: usize, row: Option<usize>) -> Line<P> {
    let (mut text, mut cells, mut links) = (Vec::new(), Vec::new(), Vec::new());
    for each in rows {
        let width = if each.wrapped { cols } else { each.cells.len() };
        for column in 0..width {
            let cell = each.cells.get(column).cloned().unwrap_or_else(Cell::blank);
            text.push(cell.byte);
            cells.push(cell.writer);
            links.push(cell.links);
        }
        if !each.wrapped {
            break;
        }
    }
    while text.last() == Some(&b' ') && cells.last().is_some_and(Option::is_none) {
        text.pop();
        cells.pop();
        links.pop();
    }
    Line { row, text, cells, links }
}

/// `screen` made `rows` rows: fewer go blank rows below the cursor first, then rows above it (into `history` if any);
/// more come back from `history`, then blank rows at the bottom. The cursor stays on its row.
pub(super) fn fit<P>(screen: &mut Vec<Row<P>>, cursor: &mut Cursor, rows: usize, mut history: Option<&mut VecDeque<Row<P>>>) {
    while screen.len() > rows && screen.len() > cursor.r + 1 && screen.last().is_some_and(|row| row.cells.iter().all(|cell| cell.writer.is_none())) {
        screen.pop();
    }
    while screen.len() > rows {
        let row = screen.remove(0);
        if let Some(history) = history.as_deref_mut() {
            history.push_back(row);
        }
        cursor.r = cursor.r.saturating_sub(1);
    }
    while screen.len() < rows {
        match history.as_deref_mut().and_then(VecDeque::pop_back) {
            Some(row) => {
                screen.insert(0, row);
                cursor.r += 1;
            }
            None => screen.push(Row::blank()),
        }
    }
}

/// `rows` (`old` cells wide) rewrapped to `new` cells: wrapped rows join into a line and every line is cut again (a
/// wide character never split; spacers dropped, trailing blanks too); the cursor (its row an index into `rows`) keeps
/// its place in its line.
pub(super) fn rewrap<P: Clone>(rows: Vec<Row<P>>, cursor: Option<Cursor>, old: usize, new: usize) -> (Vec<Row<P>>, Option<Cursor>) {
    let (mut out, mut place, mut index) = (Vec::new(), None, 0);
    while index < rows.len() {
        let (mut line, mut offset): (Vec<Cell<P>>, Option<usize>) = (Vec::new(), None);
        loop {
            let row = &rows[index];
            if let Some(cursor) = cursor.filter(|cursor| cursor.r == index) {
                offset = Some(line.len() + cursor.c);
            }
            let width = if row.wrapped { old } else { row.cells.len() };
            line.extend((0..width).map(|column| row.cells.get(column).cloned().unwrap_or_else(Cell::blank)).filter(|cell| cell.wide != Wide::Spacer));
            index += 1;
            if !row.wrapped || index == rows.len() {
                break;
            }
        }
        while line.last().is_some_and(|cell| cell.writer.is_none()) && offset.is_none_or(|offset| line.len() > offset) {
            line.pop();
        }
        let (first, mut current, mut cells) = (out.len(), Row::blank(), line.into_iter());
        while let Some(cell) = cells.next() {
            let need = if cell.wide == Wide::Head { 2 } else { 1 };
            if current.cells.len() + need > new {
                if need == 2 && current.cells.len() + 1 == new {
                    current.cells.push(Cell { wide: Wide::Spacer, ..Cell::blank() });
                }
                current.wrapped = true;
                out.push(std::mem::replace(&mut current, Row::blank()));
            }
            current.cells.push(cell);
            if need == 2 {
                current.cells.extend(cells.next());
            }
        }
        out.push(current);
        if let (Some(offset), Some(cursor)) = (offset, cursor) {
            let r = first + offset / new;
            out.resize_with(out.len().max(r + 1), Row::blank);
            place = Some(Cursor { r, c: offset % new, pending: false, ..cursor });
        }
    }
    (out, place)
}

