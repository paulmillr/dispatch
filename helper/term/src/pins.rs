//! Placements on the screen (Ghostty's pins): where a placement's cells are (rows from the screen's top, scrollback
//! rows above it negative), the deletes that go by them (graphics_storage.zig delete as the port has it), and what
//! screen operations do to placements: a full-screen scroll carries them with their rows (into the scrollback, or for a
//! screen that keeps none to its new top row), a scroll inside margins moves and clips those wholly inside, insert and
//! delete lines leave them where they are, erasing the screen removes those shown, erasing the scrollback brings those
//! in it to the top left.

use crate::graphics::{At, Key, Placement};
use crate::kitty::Controls;
use crate::term::Term;

type Rect = ((i64, i64), (i64, i64));

/// Where a placement goes once rows moved (Ghostty's pins): onto the row then at a place, or, being on a row that left the
/// screen, into the scrollback with it (the position it was pushed to) or, when that is not kept, the top row.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    Row(usize),
    Left(Option<u64>),
}

/// Placements and where they go: key, place, column (for a row that left and is not kept, the top row's).
pub(crate) type Plan = Vec<(Key, Place, u16)>;

/// Shown on a screen of `rows` rows: on one of them, or reaching one from the scrollback (deleteVisible's test).
fn visible(placement: &Placement, rect: Option<Rect>, rows: i64) -> bool {
    matches!(placement.at, At::Cell { .. }) || rect.is_some_and(|((_, top), (_, bottom))| (0..rows).contains(&top) || (0..rows).contains(&bottom))
}

impl Term {
    fn shown(&self) -> &crate::term::Buffer {
        &self.buffers[usize::from(self.alt)]
    }

    /// The shown buffer has placements (all the rest here is only for when it does).
    #[inline]
    pub(crate) fn placed(&self) -> bool {
        !self.buffers[usize::from(self.alt)].graphics.placements.is_empty()
    }

    /// `op` (rows moving), the shown buffer's placements put where `plan` (made before it) says once it is done; just
    /// `op` when there are none.
    #[inline]
    pub(crate) fn pinned(&mut self, plan: impl FnOnce(&mut Term) -> Plan, op: impl FnOnce(&mut Term)) {
        if self.placed() {
            let pins = plan(self);
            op(self);
            self.repin(pins);
        } else {
            op(self);
        }
    }

    /// A placement's first cell (column, row), when it is on a row of the shown buffer or of the scrollback.
    pub(crate) fn origin(&self, placement: &Placement) -> Option<(i64, i64)> {
        match placement.at {
            At::Cell { row, x } => self.shown().rows.iter().position(|each| each.id == row).map(|y| (i64::from(x), y as i64)),
            At::History { position, x } => Some((i64::from(x), position as i64 - self.scrollback.range().1 as i64)),
            _ => None,
        }
    }

    /// The cells it covers, first and last (the last no further than the screen's last row and column); None without any.
    fn rect(&self, placement: &Placement) -> Option<Rect> {
        let ((cols, rows), (x, y)) = (placement.cells(self.config.cell), self.origin(placement)?);
        (cols > 0 && rows > 0).then(|| ((x, y), ((x + i64::from(cols) - 1).min(self.cols as i64 - 1), (y + i64::from(rows) - 1).min(self.rows as i64 - 1))))
    }


    /// The placements (with their images when `images` and nothing else shows them) that `hit` picks.
    fn remove_where(&mut self, images: bool, hit: impl Fn(&Placement, Option<Rect>) -> bool) {
        let keys: Vec<Key> = self.shown().graphics.placements.iter().filter(|(_, placement)| hit(placement, self.rect(placement))).map(|(key, _)| *key).collect();
        for key in keys {
            self.graphics().remove(&key);
            if images {
                self.graphics().delete_if_unused(key.0);
            }
        }
    }

    /// d=i: an image's placements (all, or the one with the program's id `placement`), and the image when `images`.
    pub(crate) fn delete_image(&mut self, id: u32, placement: u32, images: bool) {
        let graphics = self.graphics();
        let matched = placement == 0 || graphics.remove(&(id, true, placement)).is_some();
        if placement == 0 {
            graphics.remove_image_placements(id);
        }
        if images && matched {
            graphics.delete_if_unused(id);
        }
        graphics.remove_orphans(images);
    }

    /// a=d: what `d` picks (a i n c p q x y z r f; uppercase: images nothing else shows go too).
    pub(crate) fn delete(&mut self, c: &Controls) {
        let what = c.get(b'd').map_or(b'a', |d| d as u8);
        let (images, (x, y), z) = (what.is_ascii_uppercase(), (c.or(b'x'), c.or(b'y')), c.signed(b'z'));
        let (cols, rows) = (self.cols as i64, self.rows as i64);
        // A cell named 1-based, on the screen.
        let cell = (x > 0 && y > 0).then(|| (i64::from(x) - 1, i64::from(y) - 1)).filter(|(x, y)| *x < cols && *y < rows);
        let inside = |(x, y): (i64, i64), rect: Option<Rect>| rect.is_some_and(|((left, top), (right, bottom))| (left..=right).contains(&x) && (top..=bottom).contains(&y));
        match what | 0x20 {
            b'a' => self.remove_where(images, |placement, rect| visible(placement, rect, rows)),
            b'i' => return self.delete_image(c.or(b'i'), c.or(b'p'), images),
            b'n' => {
                let Some(id) = self.graphics().by_number(c.or(b'I')).map(|held| held.image.id) else { return };
                return self.delete_image(id, c.or(b'p'), images);
            }
            b'c' => {
                let cursor = (self.cursor.x as i64, self.cursor.y as i64);
                self.remove_where(images, |_, rect| inside(cursor, rect));
            }
            b'p' | b'q' => {
                let Some(cell) = cell else { return };
                self.remove_where(images, |placement, rect| inside(cell, rect) && (what | 0x20 == b'p' || placement.z == z));
            }
            b'x' if x > 0 => self.remove_where(images, |_, rect| rect.is_some_and(|((left, _), (right, _))| (left..=right).contains(&(i64::from(x) - 1)))),
            b'y' if y > 0 && i64::from(y) <= rows => self.remove_where(images, |_, rect| rect.is_some_and(|((_, top), (_, bottom))| (top..=bottom).contains(&(i64::from(y) - 1)))),
            b'z' => self.remove_where(images, |placement, _| placement.z == z && placement.at != At::Virtual),
            b'r' if y != 0 && x <= y => {
                self.remove_where(false, |placement, _| (x..=y).contains(&placement.image.id));
                if images {
                    // The images held in the range, never every id it spans (up to 2^32 from one short command).
                    let held: Vec<u32> = self.graphics().images.range(x..=y).map(|(id, _)| *id).collect();
                    for id in held {
                        self.graphics().delete_if_unused(id);
                    }
                }
            }
            b'f' if images => {
                let graphics = self.graphics();
                let Some(id) = graphics.named(c.or(b'i'), c.or(b'I')).filter(|_| c.or(b'i') != 0 || c.or(b'I') != 0) else { return };
                graphics.remove_image_placements(id);
                graphics.total -= graphics.images.remove(&id).unwrap().weight();
            }
            _ => {}
        }
        self.graphics().remove_orphans(images);
    }

    /// ED 2, ED 22, the alternate screen erased (clearScreen): placements shown go with images left unused, then every
    /// image no placement shows.
    pub(crate) fn clear_placements(&mut self) {
        if self.shown().graphics.placements.is_empty() && self.shown().graphics.images.is_empty() {
            return;
        }
        let rows = self.rows as i64;
        self.remove_where(true, |placement, rect| visible(placement, rect, rows));
        let graphics = self.graphics();
        graphics.remove_orphans(false);
        let ids: Vec<u32> = graphics.images.keys().copied().collect();
        for id in ids {
            graphics.delete_if_unused(id);
        }
        self.settle();
    }

    /// The shown buffer's placements on its rows staying where they are: key, row, column.
    #[cold]
    pub(crate) fn pins(&self) -> Plan {
        let buffer = self.shown();
        buffer.graphics.placements.iter().filter_map(|(key, placement)| match placement.at {
            At::Cell { row, x } => buffer.rows.iter().position(|each| each.id == row).map(|y| (*key, Place::Row(y), x)),
            _ => None,
        }).collect()
    }

    /// The `count` top rows of the whole screen leave it (a scroll, into the scrollback when `history`): placements on
    /// them go with them, or (none kept) to the new top row, at column 0 unless `keep` (SU keeps it; a line feed not).
    #[cold]
    pub(crate) fn leaving(&self, count: usize, history: bool, keep: bool) -> Plan {
        let end = self.scrollback.range().1;
        self.pins().into_iter().filter_map(|(key, place, x)| match place {
            Place::Row(y) if y < count => Some((key, Place::Left(history.then_some(end + y as u64)), if keep { x } else { 0 })),
            _ => None,
        }).collect()
    }

    /// Each placement of `plan` put where it goes, now that the rows moved; placements on scrollback rows no longer kept go.
    #[cold]
    pub(crate) fn repin(&mut self, plan: Plan) {
        let (next, floor, top) = (self.next(), self.scrollback.range().0, self.shown().rows[0].id);
        for (key, place, x) in plan {
            let at = match place {
                Place::Row(y) => At::Cell { row: self.shown().rows[y].id, x },
                Place::Left(Some(position)) if position >= floor => {
                    let At::Cell { x, .. } = self.shown().graphics.placements[&key].at else { unreachable!() };
                    At::History { position, x }
                }
                Place::Left(_) => At::Cell { row: top, x },
            };
            if let Some(placement) = self.graphics().placements.get_mut(&key).filter(|placement| placement.at != at) {
                (placement.at, placement.version) = (at, next);
            }
        }
        self.dropped();
    }

    /// Scrollback rows dropped (past the budget): placements on them go.
    pub(crate) fn dropped(&mut self) {
        let floor = self.scrollback.range().0;
        let graphics = &mut self.buffers[0].graphics;
        let gone: Vec<Key> = graphics.placements.iter().filter(|(_, placement)| matches!(placement.at, At::History { position, .. } if position < floor)).map(|(key, _)| *key).collect();
        for key in gone {
            graphics.remove(&key);
        }
        graphics.remove_orphans(false);
        self.settle();
    }

    /// Where each placement of a buffer on a row is in a resize's list (the scrollback from `floor`, then the screen from
    /// `top`): key, row in the list, column.
    pub(crate) fn anchors(&self, buffer: usize, floor: u64, top: usize) -> Vec<(Key, (usize, usize))> {
        let b = &self.buffers[buffer];
        b.graphics.placements.iter().filter_map(|(key, placement)| match placement.at {
            At::Cell { row, x } => b.rows.iter().position(|each| each.id == row).map(|y| (*key, (top + y, usize::from(x)))),
            At::History { position, x } => Some((*key, ((position - floor) as usize, usize::from(x)))),
            _ => None,
        }).collect()
    }

    /// After a resize: each placement on the row (or scrollback row, numbered from `start`) its point moved to; on the
    /// alternate screen, which keeps no scrollback, those on rows gone above its top go to its first cell (as Ghostty
    /// moves pins of erased rows).
    pub(crate) fn reanchor(&mut self, buffer: usize, anchors: Vec<Key>, points: &[(usize, usize)], top: usize, start: u64) {
        let (next, rows) = (self.next(), &self.buffers[buffer].rows);
        let places: Vec<At> = points.iter().map(|(y, x)| match (*y >= top, buffer) {
            (true, _) => At::Cell { row: rows[y - top].id, x: *x as u16 },
            (false, 0) => At::History { position: start + *y as u64, x: *x as u16 },
            _ => At::Cell { row: rows[0].id, x: 0 },
        }).collect();
        for (key, at) in anchors.into_iter().zip(places) {
            if let Some(placement) = self.buffers[buffer].graphics.placements.get_mut(&key) {
                (placement.at, placement.version) = (at, next);
            }
        }
    }

    /// ED 3: placements in the scrollback go to the screen's first cell.
    pub(crate) fn history_cleared(&mut self) {
        if self.buffers[0].graphics.placements.is_empty() {
            return;
        }
        let (next, top) = (self.next(), self.buffers[0].rows[0].id);
        for placement in self.buffers[0].graphics.placements.values_mut() {
            if let At::History { .. } = placement.at {
                (placement.at, placement.version) = (At::Cell { row: top, x: 0 }, next);
            }
        }
    }

    /// A scroll of the region by `delta` rows (KittyGraphics.swift scrollMarginsBegin): the region is the whole screen:
    /// nothing (placements go with their rows); else each placement wholly inside it moves with its rows, clipped at
    /// the margins (gone when nothing is left), the others stay (those outside the region untouched when `in_place`).
    /// What to `repin` once the rows moved.
    #[cold]
    pub(crate) fn margins(&mut self, delta: i64, in_place: bool) -> Plan {
        if self.whole() {
            return Vec::new();
        }
        let (top, bottom, cell, next) = (self.top as i64, self.bottom as i64, self.config.cell, self.next());
        let mut out = Vec::new();
        for (key, place, x) in self.pins() {
            let Place::Row(y) = place else { continue };
            let y = y as i64;
            if in_place && (y < top || y > bottom) {
                continue;
            }
            let mut placement = self.shown().graphics.placements[&key].clone();
            let (cols, rows) = placement.cells(cell);
            let (cols, rows) = (i64::from(cols), i64::from(rows));
            let mut place = y;
            // Wholly inside the region (left and right margins too: Ghostty's generalization of kitty's) it moves.
            let inside = usize::from(x) >= self.left && (i64::from(x) + cols - 1).min(self.cols as i64 - 1) <= self.right as i64;
            if rows > 0 && cols > 0 && y >= top && y + rows - 1 <= bottom && inside {
                let moved = y + delta;
                let (above, below) = ((top - moved).max(0), (moved + rows - 1 - bottom).max(0));
                let mut visible = above < rows && below < rows;
                if visible && above > 0 {
                    visible = placement.clip_top(cell, above as u32, rows as u32);
                    place = top;
                } else if visible {
                    visible = below == 0 || placement.clip_bottom(cell, below as u32, rows as u32);
                    place = moved;
                }
                if !visible {
                    self.graphics().remove(&key);
                    continue;
                }
                if placement != self.shown().graphics.placements[&key] {
                    placement.version = next;
                    self.graphics().placements.insert(key, placement);
                }
            }
            out.push((key, Place::Row(place as usize), x));
        }
        self.graphics().remove_orphans(false);
        self.settle();
        out
    }
}
