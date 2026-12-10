//! Kitty's drag and drop protocol (OSC 72; Ghostty's kitty/dnd_*.zig): a program registers to take drops (the types
//! it takes) and answers a drag over it (the operation it would do, the types it wants): both in the meta. A drag the
//! viewer has over the terminal reaches the program as bytes the host writes (`Term::drag`, `drop`, `leave`); a drop
//! brings its data, which the program then asks for by index. As Ghostty: every client is local (remote transfers are
//! refused), the terminal never starts a drag (offers are refused), the program's concluding operation only frees the
//! held data (the native drag ended at the drop); replies end as the request did, the terminal's own messages with ST.

use crate::sync::{Drops, Operation};
use crate::term::Term;

/// Bytes of a list of types; dropped items held; bytes of a reply's chunk (plain, and before base64).
const LIST: usize = 1 << 20;
const ITEMS: usize = 16;
const PLAIN: usize = 4096;
const RAW: usize = 3072;

/// An OSC 72 command's metadata (`key=value` by `:`; t: its type, m: more chunks follow, i: the client's id, o: an
/// operation, x y X Y: cells, pixels, or a request's indexes).
#[derive(Clone, Copy, Default)]
struct Fields {
    kind: Option<u8>,
    more: bool,
    client: u32,
    operation: u32,
    x: i32,
    y: i32,
    pixel_x: i32,
    pixel_y: i32,
}

impl Fields {
    /// Ghostty's Metadata.parse: None for an unknown key, a missing `=` or value, a number past 10 digits or u32.
    fn parse(raw: &[u8]) -> Option<Fields> {
        let mut out = Fields::default();
        let pairs: Vec<&[u8]> = raw.split(|byte| *byte == b':').collect();
        for (at, pair) in pairs.iter().enumerate() {
            // One empty pair may end it (a trailing `:`).
            let [key, b'=', value @ ..] = pair else {
                return (pair.is_empty() && at + 1 == pairs.len()).then_some(out);
            };
            let (negative, digits) = match value {
                [b'-', rest @ ..] if b"xyXY".contains(key) => (true, rest),
                _ => (false, value),
            };
            let number = || (digits.len() <= 10 && !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)).then(|| digits.iter().fold(0u64, |n, d| n * 10 + u64::from(d - b'0'))).and_then(|n| u32::try_from(n).ok());
            match key {
                b't' if value.len() == 1 && b"aAmMrRopPeEkq".contains(&value[0]) => out.kind = Some(value[0]),
                b'm' => out.more = number()? != 0,
                b'i' => out.client = number()?,
                b'o' => out.operation = number()?,
                b'x' | b'y' | b'X' | b'Y' => {
                    let magnitude = number()? as i32;
                    let value = if negative { magnitude.wrapping_neg() } else { magnitude };
                    *[&mut out.x, &mut out.y, &mut out.pixel_x, &mut out.pixel_y][b"xyXY".iter().position(|each| each == key).unwrap()] = value;
                }
                _ => return None,
            }
        }
        Some(out)
    }
}

/// A drop target's state (Ghostty's State): a chunked command's first metadata, the client's id, the types it takes,
/// the drag over it (entered, dropped), its answer (being received, the operation, the types it wants), the types
/// offered last, the items dropped.
#[derive(Clone, Default)]
pub(crate) struct Dnd {
    chunk: Option<Fields>,
    client: u32,
    registered: Vec<u8>,
    hovered: bool,
    dropped: bool,
    answering: bool,
    answer: Option<Operation>,
    wanted: Vec<u8>,
    offered: Option<Vec<String>>,
    items: Option<Vec<(String, Vec<u8>)>>,
}

impl Dnd {
    /// Ghostty's Chunking.apply: a continuation takes the first chunk's metadata.
    fn chunked(&mut self, fields: Fields) -> Fields {
        if let Some(first) = self.chunk {
            self.chunk = fields.more.then_some(first);
            return Fields { more: fields.more, ..first };
        }
        self.chunk = fields.more.then_some(fields);
        fields
    }

    /// A new drag (or drop) over the terminal: what the last one left goes.
    fn reset(&mut self) {
        (self.offered, self.items, self.hovered, self.dropped, self.answer, self.answering) = (None, None, false, false, None, false);
        self.wanted.clear();
    }
}

fn operation(value: u32) -> Operation {
    match value {
        1 => Operation::Copy,
        2 => Operation::Move,
        _ => Operation::None,
    }
}

/// An OSC 72 message: `header`, the client's id, `data` in chunks (base64 or plain), each ending as `bell` says; with
/// no data, one message.
fn message(header: &str, client: u32, data: &[u8], base64: bool, bell: bool) -> String {
    let (id, end) = (if client != 0 { format!(":i={client}") } else { String::new() }, if bell { "\x07" } else { "\x1b\\" });
    if data.is_empty() {
        return format!("\x1b]72;{header}{id}{end}");
    }
    let chunks: Vec<&[u8]> = data.chunks(if base64 { RAW } else { PLAIN }).collect();
    chunks.iter().enumerate().map(|(at, chunk)| {
        let text = if base64 {
            crate::base64::encode(chunk)
        } else {
            String::from_utf8_lossy(chunk).chars().filter(|c| !c.is_control()).collect()
        };
        format!("\x1b]72;{header}{id}:m={};{text}{end}", u8::from(at + 1 < chunks.len()))
    }).collect()
}

/// An error reply (`t=R` for a drop's data, `t=E` for a drag), its keys, `ERRNO:why`.
fn error(kind: u8, keys: &str, client: u32, why: &str, bell: bool) -> String {
    message(&format!("t={}{keys}", char::from(kind)), client, why.as_bytes(), false, bell)
}

/// A request's keys as replies carry them (each one not 0).
fn keys(x: i32, y: i32, pixel_y: i32) -> String {
    [("x", x), ("y", y), ("Y", pixel_y)].iter().filter(|(_, value)| *value != 0).map(|(key, value)| format!(":{key}={value}")).collect()
}

impl Term {
    /// OSC 72: `METADATA[;PAYLOAD]` (Ghostty's handleCommand); `bell`: it ended with BEL.
    pub(crate) fn kitty_drop(&mut self, data: &[u8], bell: bool) {
        let at = data.iter().position(|byte| *byte == b';');
        let (raw, payload) = (&data[..at.unwrap_or(data.len())], at.map_or(&[][..], |at| &data[at + 1..]));
        let Some(raw) = Fields::parse(raw) else { return };
        let continuation = self.dnd.as_ref().is_some_and(|dnd| dnd.chunk.is_some());
        let fields = self.dnd.as_mut().map_or(raw, |dnd| dnd.chunked(raw));
        let Some(kind) = fields.kind else { return };
        let mut reply = String::new();
        match kind {
            b'a' if fields.x != 1 => {
                let dnd = self.dnd.get_or_insert_with(|| {
                    let mut dnd = Box::<Dnd>::default();
                    dnd.chunked(raw);
                    dnd
                });
                dnd.client = fields.client;
                if !continuation {
                    dnd.registered.clear();
                }
                if dnd.registered.len() + payload.len() <= LIST {
                    dnd.registered.extend_from_slice(payload);
                }
            }
            b'A' => self.dnd = None,
            b'm' => {
                let Some(dnd) = self.dnd.as_mut() else { return };
                if !dnd.answering {
                    dnd.wanted.clear();
                    (dnd.answering, dnd.answer) = (true, Some(operation(fields.operation)));
                }
                if dnd.wanted.len() + payload.len() > LIST {
                    return;
                }
                dnd.wanted.extend_from_slice(payload);
                dnd.answering = fields.more;
            }
            b'r' => reply = self.request(fields, bell),
            b'o' if fields.x != 0 => {}
            b'o' | b'p' | b'P' => reply = error(b'E', "", fields.client, "EPERM:drag out is not supported by this terminal", bell),
            b'q' => reply = message("t=q", fields.client, b"", false, bell),
            _ => {}
        }
        self.respond(&reply);
        self.shown_drops();
    }

    /// A request for a drop's data (`x`: the item, from 1; with `y` or `Y` a remote transfer, refused), or (none) the
    /// program's concluding operation, which frees the held items.
    fn request(&mut self, fields: Fields, bell: bool) -> String {
        let client = self.dnd.as_ref().map_or(0, |dnd| dnd.client);
        let refuse = |keys: String| error(b'R', &keys, client, "EINVAL:remote drop data is not supported", bell);
        let x = fields.x;
        match (fields.pixel_y, fields.y, x) {
            (1.., _, _) | (..=-1, _, _) => refuse(keys(x, 0, fields.pixel_y)),
            (_, 1.., _) | (_, ..=-1, _) => refuse(keys(x, fields.y, 0)),
            (_, _, 0) => {
                if let Some(dnd) = self.dnd.as_mut() {
                    dnd.reset();
                }
                String::new()
            }
            _ => {
                let header = format!("t=r{}", keys(x, 0, 0));
                match self.dnd.as_ref().and_then(|dnd| dnd.items.as_ref()) {
                    None => error(b'R', &keys(x, 0, 0), client, "ENOENT:no drop data available", bell),
                    Some(items) if x < 1 || x as usize > items.len() => error(b'R', &keys(x, 0, 0), client, "ENOENT:drop data request index out of bounds", bell),
                    // The bytes (none: no chunk), then an empty message ends them.
                    Some(items) => {
                        let data = &items[x as usize - 1].1;
                        (if data.is_empty() { String::new() } else { message(&header, client, data, true, bell) }) + &message(&header, client, b"", false, bell)
                    }
                }
            }
        }
    }

    /// The meta's drop target as the state has it: the types the program takes, its answer once whole.
    fn shown_drops(&mut self) {
        let words = |list: &[u8]| String::from_utf8_lossy(list).split(' ').filter(|word| !word.is_empty()).map(str::to_string).collect();
        let drops = self.dnd.as_ref().map(|dnd| Drops { mimes: words(&dnd.registered), answer: dnd.answer.filter(|_| !dnd.answering).map(|answer| (answer, words(&dnd.wanted))) });
        if self.meta.drops != drops {
            self.meta.drops = drops;
            self.meta_version = self.next();
        }
    }

    /// A drag over the terminal (the viewer's): its cell and pixel, the operations it allows (1 copy, 2 move), the types
    /// it carries; the bytes for the program (none when it takes no drops). `leave`: the drag left.
    pub fn drag(&mut self, cell: (u32, u32), pixel: (i32, i32), operations: u8, mimes: &[&str]) -> Vec<u8> {
        self.hover(cell, pixel, operations, mimes.iter().map(|mime| mime.to_string()).collect(), None)
    }

    /// A drop on the terminal: as `drag`, with the items dropped (type, bytes; the first 16), which the program may then
    /// ask for.
    pub fn drop(&mut self, cell: (u32, u32), pixel: (i32, i32), operations: u8, mut items: Vec<(String, Vec<u8>)>) -> Vec<u8> {
        items.truncate(ITEMS);
        self.hover(cell, pixel, operations, items.iter().map(|(mime, _)| mime.clone()).collect(), Some(items))
    }

    pub fn leave(&mut self) -> Vec<u8> {
        let Some(dnd) = self.dnd.as_mut().filter(|dnd| !dnd.dropped) else { return Vec::new() };
        let hovered = std::mem::take(&mut dnd.hovered);
        dnd.offered = None;
        let out = if hovered { message("t=m:x=-1:y=-1", dnd.client, b"", false, false) } else { String::new() };
        self.shown_drops();
        self.commit();
        out.into_bytes()
    }

    fn hover(&mut self, cell: (u32, u32), pixel: (i32, i32), operations: u8, mimes: Vec<String>, items: Option<Vec<(String, Vec<u8>)>>) -> Vec<u8> {
        let Some(dnd) = self.dnd.as_mut() else { return Vec::new() };
        if !dnd.hovered {
            dnd.reset();
            dnd.hovered = true;
        }
        if items.is_some() {
            (dnd.dropped, dnd.hovered) = (true, false);
        }
        let list: String = mimes.iter().map(|mime| format!("{mime} ")).collect();
        dnd.offered = Some(mimes);
        let kind = if items.is_some() { 'M' } else { 'm' };
        let header = format!("t={kind}:x={}:y={}:X={}:Y={}:o={}", cell.0, cell.1, pixel.0, pixel.1, operations & 3);
        let out = message(&header, dnd.client, list.as_bytes(), false, false);
        if items.is_some() {
            dnd.items = items;
        }
        self.shown_drops();
        self.commit();
        out.into_bytes()
    }
}

/// The receiver's drop target made the meta's: what it had gone (`OSC 72 ; t=A`), then `OSC 72 ; t=a ; TYPES` and the
/// answer (`OSC 72 ; t=m : o=N ; TYPES`).
pub(crate) fn send(have: &Option<Drops>, want: &Option<Drops>) -> String {
    if have == want {
        return String::new();
    }
    let mut out = if have.is_some() { message("t=A", 0, b"", false, false) } else { String::new() };
    if let Some(want) = want {
        out += &message("t=a", 0, want.mimes.join(" ").as_bytes(), false, false);
        if let Some((answer, mimes)) = &want.answer {
            out += &message(&format!("t=m:o={}", *answer as u8), 0, mimes.join(" ").as_bytes(), false, false);
        }
    }
    out
}

/// The state a receiver that took `send`'s bytes for `drops` has.
pub(crate) fn restored(drops: &Drops) -> Box<Dnd> {
    let (answer, wanted) = drops.answer.clone().map_or((None, Vec::new()), |(answer, mimes)| (Some(answer), mimes.join(" ").into_bytes()));
    Box::new(Dnd { registered: drops.mimes.join(" ").into_bytes(), answer, wanted, ..Dnd::default() })
}

impl Term {
    /// RIS: a chunked command being received ends; the registration stays (as kitty and Ghostty).
    pub(crate) fn reset_drops(&mut self) {
        if let Some(dnd) = self.dnd.as_mut() {
            dnd.chunk = None;
        }
    }
}

#[cfg(test)]
#[path = "dnd.test.rs"]
mod tests;
