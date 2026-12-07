//! Kitty graphics as state (Ghostty's graphics_storage.zig and graphics_image.zig as the app's port, KittyGraphics.swift,
//! has them): each screen buffer holds images by id and their placements. An image is its bytes as the program sent
//! them (named by their SHA-256, held once however many images show them) and how to read them; a placement is where
//! and how one shows: on a row (moving with it, into the scrollback too), relative to another placement, or virtual (for
//! unicode placeholder cells). Placements are units of the state; the bytes are not (`Term::image`).

use crate::hash::Hash;
use crate::sync::{Frame, Row, Snapshot};
use crate::term::Term;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Upstream's image geometry/loading ceilings; collection counts are bounded separately.
pub(crate) const SIDE: u32 = 10000;
pub(crate) const BYTES: usize = 400 << 20;
const COUNT: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Format {
    Rgb,
    Rgba,
    Png,
}

/// An image as a placement names it: the program's id, its bytes' hash and length, how to read them (format, zlib),
/// its size in pixels.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Image {
    pub id: u32,
    pub hash: Hash,
    pub format: Format,
    pub zlib: bool,
    pub width: u32,
    pub height: u32,
    pub size: u32,
}

/// Where a placement is: at a column of a row of its buffer (by the row's identity), of a scrollback row (by position),
/// virtual (unicode placeholder cells show it), or offset in cells from another placement (by its identity).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum At {
    Cell { row: u64, x: u16 },
    History { position: u64, x: u16 },
    Virtual,
    Parent { id: u64, h: i32, v: i32 },
}

/// A placement: a unit of the state (an identity it keeps while it is replaced in place, the version it last changed),
/// its image, the program's placement id (`internal`: none was given, Ghostty's own number), where it is, the pixel
/// offset in its first cell, the source rectangle and the columns and rows the program gave (0: from the image), z.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Placement {
    pub id: u64,
    pub version: u64,
    pub image: Image,
    pub placement: u32,
    pub internal: bool,
    pub at: At,
    pub offset: (u32, u32),
    pub crop: [u32; 4],
    pub size: (u32, u32),
    pub z: i32,
}

/// `v * num / den`, rounded (KittyPlacement.scale).
fn scale(v: u32, num: u32, den: u32) -> u32 {
    if den == 0 { 0 } else { ((u64::from(v) * u64::from(num) + u64::from(den) / 2) / u64::from(den)).min(u64::from(u32::MAX)) as u32 }
}

impl Placement {
    /// The source rectangle drawn: the crop, inside the image (0: to its edge).
    pub fn drawn(&self) -> [u32; 4] {
        let (width, height) = (self.image.width, self.image.height);
        let [x, y, w, h] = self.crop;
        let (x, y) = (x.min(width), y.min(height));
        [x, y, if w > 0 { w } else { width }.min(width - x), if h > 0 { h } else { height }.min(height - y)]
    }

    /// The offset in its first cell, inside a cell of `cell` pixels.
    fn inside(&self, cell: (u16, u16)) -> (u32, u32) {
        (self.offset.0.min(u32::from(cell.0).saturating_sub(1)), self.offset.1.min(u32::from(cell.1).saturating_sub(1)))
    }

    /// Its size in pixels for cells of `cell` pixels: the source's, or the columns and rows given (one of them: the
    /// other by the source's aspect), less the offset.
    pub fn pixels(&self, cell: (u16, u16)) -> (u32, u32) {
        let [_, _, width, height] = self.drawn();
        let (columns, rows, offset) = (self.size.0, self.size.1, self.inside(cell));
        let along = |cell: u16, count: u32, offset: u32| (u32::from(cell).saturating_mul(count)).saturating_sub(offset);
        match (columns, rows) {
            (0, 0) => (width, height),
            (0, _) => {
                let h = along(cell.1, rows, offset.1);
                (scale(h, width, height), h)
            }
            (_, 0) => {
                let w = along(cell.0, columns, offset.0);
                (w, scale(w, height, width))
            }
            _ => (along(cell.0, columns, offset.0), along(cell.1, rows, offset.1)),
        }
    }

    /// The cells it covers (columns, rows) for cells of `cell` pixels.
    pub fn cells(&self, cell: (u16, u16)) -> (u32, u32) {
        if self.size.0 > 0 && self.size.1 > 0 {
            return self.size;
        }
        let ((width, height), offset) = (self.pixels(cell), self.inside(cell));
        let up = |a: u32, b: u16| if b == 0 { 0 } else { (u64::from(a) + u64::from(b) - 1) as u32 / u32::from(b) };
        (up(width.saturating_add(offset.0), cell.0), up(height.saturating_add(offset.1), cell.1))
    }

    /// The rows above the screen cut off its top (KittyPlacement.clipTop): false when nothing is left.
    pub(crate) fn clip_top(&mut self, cell: (u16, u16), count: u32, span: u32) -> bool {
        let [x, y, width, height] = self.drawn();
        let crop = if self.size.1 > 0 { (u64::from(height) * u64::from(count) / u64::from(span)) as u32 } else { u32::from(cell.1).saturating_mul(count) };
        if crop >= height {
            return false;
        }
        self.crop = [x, y + crop, width, height - crop];
        if self.size.1 > 0 {
            self.size.1 -= count;
        }
        true
    }

    /// The rows below the region cut off its bottom (KittyPlacement.clipBottom).
    pub(crate) fn clip_bottom(&mut self, cell: (u16, u16), count: u32, span: u32) -> bool {
        let [x, y, width, height] = self.drawn();
        if height == 0 {
            return false;
        }
        let height = if self.size.1 > 0 {
            let crop = (u64::from(height) * u64::from(count) / u64::from(span)) as u32;
            if crop >= height {
                return false;
            }
            self.size.1 -= count;
            height - crop
        } else {
            let (visible, offset) = (u32::from(cell.1).saturating_mul(span - count), self.inside(cell).1);
            if visible <= offset {
                return false;
            }
            height.min(visible - offset)
        };
        self.crop = [x, y, width, height];
        true
    }
}

/// An image a buffer holds and what its bookkeeping needs: the number the program gave, transient (eviction goes for
/// these first), an implicit id (no reply names it), how many placements show it, when it came (generation).
#[derive(Clone, Debug)]
pub(crate) struct Held {
    pub image: Image,
    pub number: u32,
    pub transient: bool,
    pub implicit: bool,
    pub count: u32,
    pub generation: u64,
}

impl Held {
    /// Its format's pixels (opaque PNG conservatively as RGBA), or its original bytes when more.
    pub fn weight(&self) -> usize {
        let bpp = if self.image.format == Format::Rgb { 3 } else { 4 };
        (self.image.width as usize * self.image.height as usize * bpp).max(self.image.size as usize)
    }
}

/// A placement's key (KittyPlacementKey): its image, external (the program gave its id) or internal, the id.
pub(crate) type Key = (u32, bool, u32);

/// An image being received in chunks (LoadingImage): what it will be, the bytes so far, the placement to make once it is
/// whole (a=T), the quiet mode and reply it ends with.
#[derive(Clone, Debug)]
pub(crate) struct Loading {
    pub held: Held,
    pub data: Vec<u8>,
    pub show: Option<crate::kitty::Controls>,
    pub quiet: crate::kitty::Quiet,
    pub response: crate::kitty::Response,
}

/// One buffer's images and placements (ImageStorage), the image being received, the bytes counted, the ids to give.
#[derive(Clone, Debug)]
pub(crate) struct Graphics {
    pub images: BTreeMap<u32, Held>,
    pub placements: BTreeMap<Key, Placement>,
    pub loading: Option<Box<Loading>>,
    pub total: usize,
    pub next_image: u32,
    pub next_internal: u32,
    pub generation: u64,
    /// A placement went since the terminal last looked (its buffer's layout changes).
    pub removed: bool,
}

impl Default for Graphics {
    fn default() -> Graphics {
        Graphics { images: BTreeMap::new(), placements: BTreeMap::new(), loading: None, total: 0, next_image: 2147483647, next_internal: 0, generation: 0, removed: false }
    }
}

impl Graphics {
    /// An id for a new image: implicit ones count on from 2^31 - 1, others take the first free from 1.
    pub fn next_id(&mut self, implicit: bool) -> u32 {
        let mut id = if implicit { self.next_image } else { 1 };
        for _ in 0..self.images.len() + 2 {
            if id != 0 && !self.images.contains_key(&id) {
                break;
            }
            id = id.wrapping_add(1);
        }
        id = id.max(1);
        if implicit {
            self.next_image = id.wrapping_add(1);
        }
        id
    }

    /// The newest image with this number.
    pub fn by_number(&self, number: u32) -> Option<&Held> {
        self.images.values().filter(|held| held.number == number).max_by_key(|held| held.generation)
    }

    /// The image an id or (when 0) a number names.
    pub fn named(&self, id: u32, number: u32) -> Option<u32> {
        if id != 0 { self.images.contains_key(&id).then_some(id) } else { self.by_number(number).map(|held| held.image.id) }
    }

    pub fn remove(&mut self, key: &Key) -> Option<Placement> {
        let placement = self.placements.remove(key)?;
        self.removed = true;
        if let Some(held) = self.images.get_mut(&key.0) {
            held.count -= 1;
        }
        Some(placement)
    }

    pub fn remove_image_placements(&mut self, id: u32) {
        let keys: Vec<Key> = self.placements.range((id, false, 0)..=(id, true, u32::MAX)).map(|(key, _)| *key).collect();
        for key in keys {
            self.remove(&key);
        }
    }

    pub fn delete_if_unused(&mut self, id: u32) {
        if self.images.get(&id).is_some_and(|held| held.count == 0) {
            self.total -= self.images.remove(&id).unwrap().weight();
        }
    }

    /// Relative placements whose parent is gone go too, until none is left (images left unused with them when `unused`).
    pub fn remove_orphans(&mut self, unused: bool) {
        loop {
            let orphans: Vec<Key> = self.placements.iter().filter(|(_, placement)| match placement.at {
                At::Parent { id, .. } => !self.placements.values().any(|parent| parent.id == id),
                _ => false,
            }).map(|(key, _)| *key).collect();
            if orphans.is_empty() {
                return;
            }
            for key in orphans {
                self.remove(&key);
                if unused {
                    self.delete_if_unused(key.0);
                }
            }
        }
    }

    /// Room for `need` more bytes by evicting images (other than `except`): transient ones first, then those without
    /// placements, then the oldest; false when that is not enough.
    pub fn evict(&mut self, need: usize, except: u32) -> bool {
        let (before, mut freed) = (self.images.len(), 0);
        while freed < need {
            let rank = |held: &Held| (u8::from(!held.transient) + if held.count > 0 { 2 } else { 0 }, held.generation, held.image.id);
            let Some(id) = self.images.values().filter(|held| held.image.id != except).min_by_key(|held| rank(held)).map(|held| held.image.id) else {
                break;
            };
            self.remove_image_placements(id);
            let weight = self.images.remove(&id).unwrap().weight();
            (freed, self.total) = (freed + weight, self.total - weight);
        }
        if self.images.len() != before {
            self.remove_orphans(false);
        }
        freed >= need
    }

    /// An image stored (one with its id goes, with its placements); Err when it cannot fit.
    pub fn add(&mut self, mut held: Held, limit: usize) -> Result<(), &'static str> {
        let id = held.image.id;
        if !self.images.contains_key(&id) && self.images.len() >= COUNT {
            return Err("ENOMEM: out of memory");
        }
        let weight = held.weight();
        let total = self.total - self.images.get(&id).map_or(0, Held::weight) + weight;
        if weight > limit || total > limit && !self.evict(total - limit, id) {
            return Err("ENOMEM: out of memory");
        }
        if let Some(previous) = self.images.get(&id).map(Held::weight) {
            self.remove_image_placements(id);
            self.remove_orphans(false);
            self.total -= previous;
        }
        self.generation += 1;
        (held.count, held.generation) = (0, self.generation);
        self.total += weight;
        self.images.insert(id, held);
        Ok(())
    }

    /// The parent a relative placement of `child` (None: a new internal one) names: an image, its placement (0: its
    /// first, those with the program's ids first), not the child itself or one below it, at most 8 deep.
    pub fn parent(&self, child: Option<Key>, image: u32, placement: u32) -> Result<Key, &'static str> {
        if !self.images.contains_key(&image) {
            return Err("ENOPARENT: parent image not found");
        }
        let parent = if placement > 0 {
            Some((image, true, placement)).filter(|key| self.placements.contains_key(key))
        } else {
            self.placements.range((image, false, 0)..=(image, true, u32::MAX)).map(|(key, _)| *key).min_by_key(|key| (!key.1, key.2))
        }.ok_or("ENOPARENT: parent placement not found")?;
        if Some(parent) == child {
            return Err("EINVAL: placement cannot be its own parent");
        }
        let (mut key, mut depth) = (parent, 1);
        loop {
            if Some(key) == child {
                return Err("ECYCLE: parent chain creates a cycle");
            }
            let At::Parent { id, .. } = self.placements.get(&key).ok_or("ENOENT: parent chain ancestor not found")?.at else { break };
            if depth >= 8 {
                return Err("ETOODEEP: parent chain too deep");
            }
            key = self.key(id).ok_or("ENOENT: parent chain ancestor not found")?;
            depth += 1;
        }
        Ok(parent)
    }

    /// The key of the placement with this identity.
    pub fn key(&self, id: u64) -> Option<Key> {
        self.placements.iter().find(|(_, placement)| placement.id == id).map(|(key, _)| *key)
    }
}

impl Placement {
    /// As bytes (a unit's, after its tag): identity, version, the image (id, hash, a byte with its format, zlib, the
    /// placement's internal flag and its kind of place, size, byte length), the placement id, the place, offset, crop,
    /// columns and rows, z.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        use crate::wire::{varint, zigzag};
        let image = &self.image;
        let kind = match self.at {
            At::Cell { .. } => 0,
            At::History { .. } => 1,
            At::Virtual => 2,
            At::Parent { .. } => 3,
        };
        for value in [self.id, self.version, image.id.into()] {
            varint(out, value);
        }
        out.extend(image.hash);
        out.push(image.format as u8 | u8::from(image.zlib) << 2 | u8::from(self.internal) << 3 | kind << 4);
        for value in [image.width, image.height, image.size, self.placement] {
            varint(out, value.into());
        }
        match self.at {
            At::Cell { row: place, x } | At::History { position: place, x } => [place, x.into()].iter().for_each(|value| varint(out, *value)),
            At::Virtual => {}
            At::Parent { id, h, v } => [id, zigzag(h.into()), zigzag(v.into())].iter().for_each(|value| varint(out, *value)),
        }
        for value in [self.offset.0, self.offset.1, self.crop[0], self.crop[1], self.crop[2], self.crop[3], self.size.0, self.size.1] {
            varint(out, value.into());
        }
        varint(out, zigzag(self.z.into()));
    }

    pub(crate) fn decode(r: &mut crate::wire::Reader) -> Option<Placement> {
        let number = |r: &mut crate::wire::Reader| r.number(u64::from(u32::MAX)).map(|value| value as u32);
        let signed = |r: &mut crate::wire::Reader| i32::try_from(crate::wire::unzigzag(r.varint()?)).ok();
        let (id, version, image) = (r.varint()?, r.varint()?, number(r)?);
        let hash: Hash = r.take(32)?.try_into().ok()?;
        let flags = r.byte()?;
        let format = *[Format::Rgb, Format::Rgba, Format::Png].get(usize::from(flags & 3))?;
        let [width, height, size, placement] = [number(r)?, number(r)?, number(r)?, number(r)?];
        let at = match flags >> 4 {
            0 => At::Cell { row: r.varint()?, x: r.number(u16::MAX.into())? as u16 },
            1 => At::History { position: r.varint()?, x: r.number(u16::MAX.into())? as u16 },
            2 => At::Virtual,
            3 => At::Parent { id: r.varint()?, h: signed(r)?, v: signed(r)? },
            _ => return None,
        };
        let [x, y, crop_x, crop_y, crop_w, crop_h, columns, rows] = [(); 8].map(|_| number(r));
        let image = Image { id: image, hash, format, zlib: flags & 4 != 0, width, height, size };
        Some(Placement {
            id,
            version,
            image,
            placement,
            internal: flags & 8 != 0,
            at,
            offset: (x?, y?),
            crop: [crop_x?, crop_y?, crop_w?, crop_h?],
            size: (columns?, rows?),
            z: signed(r)?,
        })
    }
}

/// What a placement's place and how it shows are read from: a state's frame, both buffers' rows and placements, the
/// images' bytes it has (a snapshot's, or a degraded one's being rendered).
pub(crate) struct Parts<'a> {
    pub frame: &'a Frame,
    pub rows: [&'a [Row]; 2],
    pub placements: [&'a [Placement]; 2],
    pub images: &'a BTreeMap<Hash, Arc<[u8]>>,
}

impl Parts<'_> {
    pub(crate) fn at(&self, placement: &Placement) -> Option<(i32, i32)> {
        let (mut placement, mut offset, mut depth) = (placement, (0i32, 0i32), 0);
        loop {
            let y = match placement.at {
                At::Cell { row, .. } => self.rows.iter().find_map(|rows| rows.iter().position(|each| each.id == row))? as i64,
                At::History { position, .. } => position as i64 - self.frame.scrollback.1 as i64,
                At::Virtual => return None,
                At::Parent { id, h, v } => {
                    depth += 1;
                    offset = (offset.0.saturating_add(h), offset.1.saturating_add(v));
                    placement = self.placements.iter().flat_map(|each| each.iter()).find(|each| each.id == id).filter(|_| depth <= 8)?;
                    continue;
                }
            };
            let (At::Cell { x, .. } | At::History { x, .. }) = placement.at else { unreachable!() };
            return Some((i32::from(x).saturating_add(offset.0), (y as i32).saturating_add(offset.1)));
        }
    }

    pub(crate) fn shown(&self, buffer: usize) -> Vec<Placement> {
        let display = &self.frame.display;
        let mut out: Vec<Placement> = self.placements[buffer].iter().filter(|placement| self.images.contains_key(&placement.image.hash)).filter_map(|placement| {
            let mut shown = Placement { id: 0, version: 0, placement: if placement.internal { 0 } else { placement.placement }, ..placement.clone() };
            if placement.at != At::Virtual {
                let ((x, y), (cols, rows)) = (self.at(placement)?, placement.cells(display.cell));
                if i64::from(y) + i64::from(rows) <= 0 || y >= i32::from(display.rows) || x < 0 || x >= i32::from(display.cols) || cols == 0 {
                    return None;
                }
                if y < 0 && !shown.clip_top(display.cell, y.unsigned_abs(), rows) {
                    return None;
                }
                shown.at = At::Cell { row: y.max(0) as u64, x: x as u16 };
            }
            Some(shown)
        }).collect();
        out.sort();
        out
    }
}

impl Snapshot {
    pub(crate) fn parts(&self) -> Parts<'_> {
        Parts { frame: &self.frame, rows: [&self.buffers[0], &self.buffers[1]], placements: [&self.placements[0], &self.placements[1]], images: &self.images }
    }

    /// A placement's first cell (column, row from the screen's top: scrollback rows above it are negative), when it is on
    /// a row (relative ones where their parents, at most 8 up, put them); None for a virtual one (its unicode
    /// placeholder cells show it) or one whose parent is not here.
    pub fn at(&self, placement: &Placement) -> Option<(i32, i32)> {
        self.parts().at(placement)
    }

    /// A buffer's placements as they show (what a receiver of this state draws, and what a terminal that was sent it
    /// holds): virtual ones, and those on the screen at their first cell (relative ones where their parents put them;
    /// those begun above the screen cut at its top, as a scroll cuts them), whose image's bytes are here; without
    /// identities and versions, with the program's placement ids only (not Ghostty's own numbers); in order.
    pub fn shown(&self, buffer: usize) -> Vec<Placement> {
        self.parts().shown(buffer)
    }
}

impl Term {
    /// The images and placements a receiver shows `snapshot` with (`Snapshot::shown`): what `Term::restore` keeps.
    pub(crate) fn restore_graphics(&mut self, snapshot: &Snapshot) {
        for buffer in 0..2 {
            for mut placement in snapshot.shown(buffer) {
                let graphics = &mut self.buffers[buffer].graphics;
                let image = placement.image.id;
                if !graphics.images.contains_key(&image) {
                    graphics.generation += 1;
                    let held = Held { image: placement.image.clone(), number: 0, transient: false, implicit: false, count: 0, generation: graphics.generation };
                    graphics.total += held.weight();
                    graphics.images.insert(image, held);
                    self.blobs.insert(placement.image.hash, snapshot.images[&placement.image.hash].clone());
                }
                let key = if placement.placement == 0 {
                    graphics.next_internal += 1;
                    (image, false, graphics.next_internal - 1)
                } else {
                    (image, true, placement.placement)
                };
                graphics.images.get_mut(&image).unwrap().count += 1;
                if let At::Cell { row, x } = placement.at {
                    placement.at = At::Cell { row: self.buffers[buffer].rows[row as usize].id, x };
                }
                self.ids += 1;
                (placement.id, placement.placement, placement.internal) = (self.ids, key.2, !key.1);
                self.buffers[buffer].graphics.placements.insert(key, placement);
            }
        }
    }
}

#[cfg(test)]
#[path = "graphics.test.rs"]
mod tests;
