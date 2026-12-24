//! What kitty graphics commands do to the terminal (graphics_exec.zig as the port's KittyGraphics.swift runs it):
//! transmitting (in chunks), placing (the cursor moving past), deleting, the replies; and what screen operations do to
//! placements (Ghostty's pins): a full-screen scroll carries them with their rows (into the scrollback), a scroll inside
//! margins moves and clips those inside, insert/delete lines leave them in place, erasing the screen removes the shown.

use crate::graphics::{At, BYTES, Format, Graphics, Held, Image, Loading, Placement, SIDE};
use crate::hash::hash;
use crate::image::{inflate, png};
use crate::kitty::{Action, Command, Controls, Quiet, Response};
use crate::term::Term;
use std::sync::Arc;

/// A transmission's controls (KittyTransmission): format (None: unknown), medium, size, ids, zlib, more chunks to come.
struct Transmission {
    format: Option<Format>,
    medium: u8,
    width: u32,
    height: u32,
    id: u32,
    number: u32,
    placement: u32,
    zlib: bool,
    more: bool,
    transient: bool,
}

fn transmission(c: &Controls) -> Transmission {
    let format = match c.get(b'f') {
        None | Some(0 | 32) => Some(Format::Rgba),
        Some(24) => Some(Format::Rgb),
        Some(100) => Some(Format::Png),
        _ => None,
    };
    let medium = c.get(b't').map_or(b'd', |medium| medium as u8);
    Transmission {
        format,
        medium,
        width: c.or(b's'),
        height: c.or(b'v'),
        id: c.or(b'i'),
        number: c.or(b'I'),
        placement: c.or(b'p'),
        zlib: c.get(b'o').is_some(),
        more: medium == b'd' && c.or(b'm') > 0,
        transient: c.or(b'N') & 1 != 0,
    }
}

/// An image received whole: its size read as geometry needs it, nothing more (README, Kitty graphics): a PNG's from its
/// header (a compressed PNG's from the header's bytes inflated), raw RGB or RGBA's as the command states it; within
/// the ceilings. The reply's error when the size cannot be read.
fn complete(loading: &Loading) -> Result<Held, &'static str> {
    let (data, mut held) = (&loading.data, loading.held.clone());
    let (width, height) = match held.image.format {
        Format::Png => {
            let header = if held.image.zlib { inflate(data, 24).ok_or("EINVAL: decompression failed")? } else { data[..data.len().min(24)].to_vec() };
            let (width, height) = png(&header).ok_or("EINVAL: invalid data")?;
            (width, height)
        }
        Format::Rgb | Format::Rgba => (held.image.width, held.image.height),
    };
    if width == 0 || height == 0 {
        return Err("EINVAL: dimensions required");
    }
    if width > SIDE || height > SIDE {
        return Err("EINVAL: dimensions too large");
    }
    (held.image.width, held.image.height, held.image.size, held.image.hash) = (width, height, data.len() as u32, hash(data));
    Ok(held)
}

impl Term {
    pub(crate) fn graphics(&mut self) -> &mut Graphics {
        &mut self.buffers[usize::from(self.alt)].graphics
    }

    /// A kitty graphics command: run, and its reply written back as the quiet mode lets it (answered only with the
    /// extended answers: a stock mosh server ignores the protocol).
    pub(crate) fn place(&mut self, command: Command) {
        let c = &command.controls;
        let (id, number, placement) = (c.or(b'i'), c.or(b'I'), c.or(b'p'));
        let mut quiet = command.quiet;
        let response = if id > 0 && number > 0 {
            Response { message: "EINVAL: image ID and number are mutually exclusive", ..Response::new(id, number, placement) }
        } else {
            match command.action {
                Action::Query => self.query(&command),
                Action::Place => self.show(&command.controls),
                Action::Delete => {
                    self.graphics().loading = None;
                    self.delete(&command.controls);
                    Response::default()
                }
                Action::Transmit | Action::Show => {
                    if let Some(loading) = &mut self.graphics().loading {
                        if command.quiet == Quiet::No { quiet = loading.quiet } else { loading.quiet = command.quiet }
                    }
                    self.transmit(command)
                }
            }
        };
        self.settle();
        if self.config.answers.extended && !matches!((quiet, response.ok()), (Quiet::Failures, _) | (Quiet::Ok, true)) {
            let text = response.encode();
            self.respond(&text);
        }
    }

    /// After a change to placements and images: the buffers' layouts change when placements went, bytes no image names
    /// any more go.
    pub(crate) fn settle(&mut self) {
        for buffer in 0..2 {
            if std::mem::take(&mut self.buffers[buffer].graphics.removed) {
                let next = self.next();
                self.buffers[buffer].moved = next;
            }
        }
        self.keep_blobs();
    }

    fn loading(&self, command: &Command, t: &Transmission) -> Result<Loading, &'static str> {
        let format = t.format.ok_or("EINVAL: unsupported format")?;
        if t.medium != b'd' {
            return Err("EINVAL: unsupported medium");
        }
        if command.data.len() > BYTES {
            return Err("EINVAL: invalid data");
        }
        let image = Image { id: t.id, hash: [0; 32], format, zlib: t.zlib, width: t.width, height: t.height, size: 0 };
        let held = Held { image, number: t.number, transient: t.transient, implicit: false, count: 0, generation: 0 };
        let show = (command.action == Action::Show).then(|| command.controls.clone());
        Ok(Loading { held, data: command.data.clone(), show, quiet: command.quiet, response: Response::new(t.id, t.number, t.placement) })
    }

    fn query(&mut self, command: &Command) -> Response {
        let t = transmission(&command.controls);
        if t.id == 0 {
            return Response { message: "EINVAL: image ID required", ..Response::default() };
        }
        let mut response = Response::new(t.id, t.number, t.placement);
        if let Err(message) = self.loading(command, &t).and_then(|loading| complete(&loading)) {
            response.message = message;
        }
        response
    }

    fn transmit(&mut self, command: Command) -> Response {
        let t = transmission(&command.controls);
        let limit = self.config.images;
        let mut response = self.graphics().loading.as_ref().map_or(Response::new(t.id, t.number, t.placement), |loading| loading.response.clone());
        let mut loading = match self.graphics().loading.take().map(|loading| *loading) {
            Some(mut loading) => {
                if loading.data.len() + command.data.len() > BYTES {
                    response.message = "EINVAL: invalid data";
                    return response;
                }
                // An image weighs at least its bytes (`Held::weight`): one past the quota is refused as its chunks come,
                // not once up to BYTES of them are held.
                if loading.data.len() + command.data.len() > limit {
                    response.message = "ENOMEM: out of memory";
                    return response;
                }
                loading.data.extend_from_slice(&command.data);
                loading
            }
            None => {
                if t.id > 0 {
                    self.delete_image(t.id, 0, true);
                }
                match self.loading(&command, &t).and_then(|loading| if loading.data.len() > limit { Err("ENOMEM: out of memory") } else { Ok(loading) }) {
                    Ok(loading) => loading,
                    Err(message) => {
                        response.message = message;
                        return response;
                    }
                }
            }
        };
        if loading.held.image.id == 0 {
            let implicit = loading.held.number == 0;
            (loading.held.image.id, loading.held.implicit) = (self.graphics().next_id(implicit), implicit);
        }
        if t.more {
            self.graphics().loading = Some(Box::new(loading));
            return Response::default();
        }
        let held = match complete(&loading).and_then(|held| self.graphics().add(held.clone(), limit).map(|_| held)) {
            Ok(held) => held,
            Err(message) => {
                response.message = message;
                return response;
            }
        };
        let image = &held.image;
        self.blobs.entry(image.hash).or_insert_with(|| Arc::from(std::mem::take(&mut loading.data)));
        if let Some(mut show) = loading.show {
            show.set(b'i', image.id);
            response = self.show(&show);
        }
        if held.implicit {
            return Response::default();
        }
        response.id = image.id;
        response
    }

    /// a=p (KittyDisplay at the cursor, relative to a parent, or virtual): placed, the cursor moved past it unless C=1.
    pub(crate) fn show(&mut self, c: &Controls) -> Response {
        let (id, number, key_id) = (c.or(b'i'), c.or(b'I'), c.or(b'p'));
        if id == 0 && number == 0 {
            return Response { message: "EINVAL: image ID or number required", ..Response::default() };
        }
        let mut response = Response::new(id, number, key_id);
        let (virtual_, parent) = (c.get(b'U').is_some_and(|u| u != 0), c.or(b'P'));
        if virtual_ && parent > 0 {
            response.message = "EINVAL: virtual placement cannot refer to a parent";
            return response;
        }
        let Some(image) = self.graphics().named(id, number) else {
            response.message = "ENOENT: image not found";
            return response;
        };
        response.id = image;
        let at = if virtual_ {
            At::Virtual
        } else if parent == 0 {
            At::Cell { row: self.buffers[usize::from(self.alt)].rows[self.cursor.y].id, x: self.cursor.x as u16 }
        } else {
            let child = (key_id > 0).then_some((image, true, key_id));
            match self.graphics().parent(child, parent, c.or(b'Q')) {
                Ok(key) => At::Parent { id: self.graphics().placements[&key].id, h: c.signed(b'H'), v: c.signed(b'V') },
                Err(message) => {
                    response.message = message;
                    return response;
                }
            }
        };
        let cell = self.config.cell;
        let image_record = self.graphics().images[&image].image.clone();
        let mut placement = Placement {
            id: 0,
            version: self.next(),
            image: image_record,
            placement: key_id,
            internal: key_id == 0,
            at,
            offset: (c.or(b'X'), c.or(b'Y')),
            crop: [c.or(b'x'), c.or(b'y'), c.or(b'w'), c.or(b'h')],
            size: (c.or(b'c'), c.or(b'r')),
            z: c.signed(b'z'),
        };
        if cell.0 > 0 {
            placement.offset.0 = placement.offset.0.min(u32::from(cell.0) - 1);
        }
        if cell.1 > 0 {
            placement.offset.1 = placement.offset.1.min(u32::from(cell.1) - 1);
        }
        let graphics = self.graphics();
        let key = if key_id == 0 { (image, false, graphics.next_internal) } else { (image, true, key_id) };
        if key_id == 0 {
            graphics.next_internal = graphics.next_internal.wrapping_add(1);
            placement.placement = key.2;
        }
        if !graphics.placements.contains_key(&key) && graphics.placements.len() >= 1024 {
            response.message = "ENOMEM: out of memory";
            return response;
        }
        match graphics.placements.get(&key) {
            Some(old) => placement.id = old.id,
            None => {
                graphics.images.get_mut(&image).unwrap().count += 1;
                self.ids += 1;
                placement.id = self.ids;
            }
        }
        let (cells, at) = (placement.cells(cell), placement.at);
        self.graphics().placements.insert(key, placement);
        if let (At::Cell { x, .. }, true) = (at, c.get(b'C') != Some(1)) {
            let target = usize::from(x) + cells.0 as usize;
            let wraps = target >= self.cols;
            let requested = cells.1.saturating_sub(1) as usize + usize::from(wraps);
            let before = if (self.top..=self.bottom).contains(&self.cursor.y) { self.bottom - self.cursor.y } else { 0 };
            for _ in 0..requested.min(before + self.rows) {
                self.index();
            }
            self.cursor.pending = false;
            self.cursor.x = if wraps { 0 } else { target.min(self.cols - 1) };
        }
        response
    }
}
