//! Clipboards (Ghostty's handling of OSC 52 and of kitty's OSC 5522, kitty/clipboard_*.zig): what a program writes is
//! an event whose bytes are blobs; what it asks to read is an event the viewer answers (`answer`, the bytes Ghostty's
//! reply would be); a paste for a program that asked for paste events (mode 5522) is an offer (`offer`) it then reads.

use crate::base64::{Stream, decode, encode};
use crate::notes::{Note, Notes};
use crate::sync::{Ask, Content, Event, Paste};
use std::sync::Arc;

/// Kitty's limits: bytes of a write, types of a write, aliases, types a read is answered for, bytes a data packet
/// carries, an id's, a type's, a name's and a password's lengths. A write's bytes are Dispatch's copy limit (8 MiB, as
/// an OSC 52 copy's; kitty's own is 64 MiB), its aliases included: every copy is carried to the app whole.
const WRITE: usize = 8 << 20;
const MIMES: usize = 64;
const ALIASES: usize = 64;
const READ: usize = 4;
const CHUNK: usize = 4096;
const ID: usize = 512;
const MIME: usize = 256;
const PASSWORD: usize = 128;

/// A kitty clipboard write being received (Ghostty's WriteState): where it goes, its id, the program's name and
/// password, each type's bytes (the one being written last), aliases (type, the type it copies), the base64 of the
/// type being written, the bytes taken so far.
#[derive(Clone, Default)]
pub(crate) struct Write {
    location: u8,
    ask: Ask,
    entries: Vec<(String, Vec<u8>)>,
    current: Option<usize>,
    aliases: Vec<(String, String)>,
    stream: Stream,
    size: usize,
}

/// A kitty clipboard packet's metadata (`key=value` by `:`; every record has an `=`): its type, and (Err: a value that
/// is not base64 of UTF-8, or too long, which aborts a write being received) its `loc`, the id cleaned (kitty's
/// characters, 512 at most), the base64 values decoded (`mime`; `name`; `pw`, which past 128 bytes is none).
fn metadata(raw: &[u8]) -> Option<(Vec<u8>, Result<(u8, Ask, String), ()>)> {
    let (mut kind, mut location, mut ask) = (None, b'c', Ask::default());
    let mut values: [&[u8]; 3] = [b"", b"", b""];
    for record in raw.split(|byte| *byte == b':') {
        let at = record.iter().position(|byte| *byte == b'=')?;
        let (key, value) = (&record[..at], &record[at + 1..]);
        match key {
            b"type" => kind = Some(value.to_vec()),
            b"loc" => location = if value == b"primary" { b'p' } else { b'c' },
            b"id" => ask.id = value.iter().filter(|byte| byte.is_ascii_alphanumeric() || b"-_+.".contains(byte)).take(ID).map(|byte| *byte as char).collect(),
            b"mime" => values[0] = value,
            b"name" => values[1] = value,
            b"pw" => values[2] = value,
            _ => {}
        }
    }
    let kind = kind.filter(|kind| [&b"read"[..], b"write", b"wdata", b"walias"].contains(&kind.as_slice()))?;
    // A value's text: None when not base64 of UTF-8, Some(None) when longer than `max`.
    let text = |value: &[u8], max: usize| -> Option<Option<String>> {
        if value.len() > max.div_ceil(3) * 4 {
            return Some(None);
        }
        let text = String::from_utf8(decode(value, true, false)?).ok()?;
        Some((text.len() <= max).then_some(text))
    };
    let checked = (|| Some((text(values[0], MIME)??, text(values[1], MIME)??, text(values[2], PASSWORD)?.unwrap_or_default())))();
    Some((kind, checked.map(|(mime, name, password)| (location, Ask { name, password, ..ask }, mime)).ok_or(())))
}

/// A kitty clipboard reply packet: `OSC 5522 ; type=TYPE:status=STATUS[:loc=primary][:id=ID][:mime=B64][:pw=B64]`,
/// its payload (`;B64`) when any, the request's terminator.
#[derive(Default)]
struct Packet<'a> {
    kind: &'a str,
    status: &'a str,
    primary: bool,
    id: &'a str,
    mime: Option<&'a str>,
    password: Option<&'a str>,
    payload: &'a [u8],
    bell: bool,
}

impl Packet<'_> {
    fn text(&self) -> String {
        let mut out = format!("\x1b]5522;type={}:status={}", self.kind, self.status);
        if self.primary {
            out += ":loc=primary";
        }
        if !self.id.is_empty() {
            out += &format!(":id={}", self.id);
        }
        for (key, value) in [("mime", self.mime), ("pw", self.password)] {
            if let Some(value) = value {
                out += &format!(":{key}={}", encode(value.as_bytes()));
            }
        }
        if !self.payload.is_empty() {
            out += &format!(";{}", encode(self.payload));
        }
        out + if self.bell { "\x07" } else { "\x1b\\" }
    }
}

impl Notes {
    /// A clipboard written: an event naming its bytes as blobs, which go with it.
    fn copy(&mut self, location: u8, contents: Vec<(String, Vec<u8>)>) {
        let mut blobs = Vec::new();
        let contents = contents.into_iter().map(|(mime, bytes)| {
            let (hash, length) = (crate::hash::hash(&bytes), bytes.len() as u64);
            blobs.push((hash, Arc::from(bytes)));
            Content { mime, hash, length }
        }).collect();
        self.out.push(Note::Event(Event::Copy { location, contents }, blobs));
    }

    /// OSC 52 (and iTerm2's `1337;Copy=:`): `KIND;DATA`, a kind `c` (or none) the clipboard, `p` primary, `s` the selection
    /// (others the clipboard); `?` asks for it, nothing clears it, else base64 (padding optional; not base64: ignored).
    pub(crate) fn clipboard(&mut self, kind: u8, data: &[u8], bell: bool) {
        let location = if matches!(kind, b'p' | b's') { kind } else { b'c' };
        match data {
            b"?" => self.event(Event::Paste(Paste { location, mimes: vec!["text/plain".into()], list: false, kitty: None, bell })),
            b"" => self.copy(location, Vec::new()),
            _ => {
                if let Some(bytes) = decode(data, false, false) {
                    self.copy(location, vec![("text/plain".into(), bytes)]);
                }
            }
        }
    }

    /// OSC 5522: `METADATA[;PAYLOAD]`. A read becomes an event; a write gathers each type's bytes (`wdata` packets, base64
    /// streams per type; `walias` makes types copies of one) until a `wdata` without a type commits it (an event, and
    /// `DONE`), or fails with its status.
    pub(crate) fn kitty_clipboard(&mut self, data: &[u8], bell: bool) {
        if !self.extended {
            return;
        }
        let at = data.iter().position(|byte| *byte == b';').unwrap_or(data.len());
        let (raw, payload) = (&data[..at], data.get(at + 1..).unwrap_or_default());
        let Some((kind, fields)) = metadata(raw) else { return };
        let Ok((location, ask, mime)) = fields else {
            if matches!(kind.as_slice(), b"wdata" | b"walias") {
                self.finish("EINVAL", bell);
            }
            return;
        };
        match kind.as_slice() {
            b"read" => {
                // The types asked for (whitespace between them; `.` the list of types), at most four served.
                let Some(text) = decode(payload, true, false).and_then(|bytes| String::from_utf8(bytes).ok()) else { return };
                let names: Vec<&str> = text.split_ascii_whitespace().collect();
                let mimes = names.iter().filter(|name| **name != ".").take(READ).map(|name| name.to_string()).collect();
                self.event(Event::Paste(Paste { location, mimes, list: names.contains(&"."), kitty: Some(ask), bell }));
            }
            b"write" => self.write = Some(Box::new(Write { location, ask, ..Write::default() })),
            b"wdata" => {
                let Some(write) = self.write.as_mut() else { return };
                // Another type than the one being written (none: the commit): that one's base64 must have ended.
                if write.current.is_none_or(|at| write.entries[at].0 != mime) && write.current.take().is_some() && !write.stream.finish() {
                    return self.finish("EINVAL", bell);
                }
                if mime.is_empty() {
                    let (mut contents, aliases, location) = (std::mem::take(&mut write.entries), std::mem::take(&mut write.aliases), write.location);
                    for (alias, target) in aliases {
                        let Some(data) = contents.iter().find(|(each, _)| *each == target).map(|(_, data)| data) else { continue };
                        // An alias's copy counts against the write's bytes too: past them, the write fails as one too large.
                        let replaced = contents.iter().find(|(each, _)| *each == alias).map_or(0, |(_, old)| old.len());
                        if contents.iter().map(|(_, data)| data.len()).sum::<usize>() - replaced + data.len() > WRITE {
                            return self.finish("EFBIG", bell);
                        }
                        let data = data.clone();
                        match contents.iter_mut().find(|(each, _)| *each == alias) {
                            Some((_, old)) => *old = data,
                            None => contents.push((alias, data)),
                        }
                    }
                    self.copy(location, contents);
                    return self.finish("DONE", bell);
                }
                if write.current.is_none() {
                    // A type written again starts over; past kitty's count of types, the packet is dropped.
                    match write.entries.iter().position(|(each, _)| *each == mime) {
                        Some(at) => {
                            write.entries[at].1.clear();
                            write.current = Some(at);
                        }
                        None if write.entries.len() >= MIMES => return,
                        None => {
                            write.entries.push((mime, Vec::new()));
                            write.current = Some(write.entries.len() - 1);
                        }
                    }
                }
                let Some(bytes) = write.stream.feed(payload) else { return self.finish("EINVAL", bell) };
                if bytes.len() > WRITE.saturating_sub(write.size) {
                    return self.finish("EFBIG", bell);
                }
                write.size += bytes.len();
                let at = write.current.unwrap();
                write.entries[at].1.extend(bytes);
            }
            _ => {
                // walias: the types the payload names (whitespace between them) become copies of `mime`.
                let Some(write) = self.write.as_mut() else { return };
                if mime.is_empty() {
                    return self.finish("EINVAL", bell);
                }
                let Some(text) = decode(payload, true, false).and_then(|bytes| String::from_utf8(bytes).ok()) else { return self.finish("EINVAL", bell) };
                for name in text.split_ascii_whitespace().filter(|name| name.len() <= MIME) {
                    match write.aliases.iter().position(|(alias, _)| alias == name) {
                        Some(at) => write.aliases[at].1.clone_from(&mime),
                        None if write.aliases.len() >= ALIASES => return,
                        None => write.aliases.push((name.to_string(), mime.clone())),
                    }
                }
            }
        }
    }

    /// A write ends with `status` (`DONE`, or why it failed), answered with the id it began with.
    fn finish(&mut self, status: &str, bell: bool) {
        let Some(write) = self.write.take() else { return };
        self.respond(&Packet { kind: "write", status, id: &write.ask.id, bell, ..Packet::default() }.text());
    }
}

/// The OK, the list of types (when asked), each type's bytes in chunks, DONE: a successful read's answer, a paste
/// event's offer (`password`: the one-time one it is read with).
fn success(primary: bool, id: &str, password: Option<&str>, list: Option<&[&str]>, contents: &[(&str, &[u8])], bell: bool) -> Vec<u8> {
    // The types by spaces and a newline, as many as fit a chunk.
    let mut listing = String::new();
    for name in list.unwrap_or_default() {
        if listing.len() + usize::from(!listing.is_empty()) + name.len() + 1 > CHUNK {
            break;
        }
        listing += &format!("{}{name}", if listing.is_empty() { "" } else { " " });
    }
    if list.is_some_and(|types| !types.is_empty()) {
        listing.push('\n');
    }
    let packet = |status, mime, payload| Packet { kind: "read", status, id, mime, password, payload, bell, ..Packet::default() }.text();
    let mut out = Packet { kind: "read", status: "OK", primary, id, password, bell, ..Packet::default() }.text();
    if list.is_some() {
        out += &packet("DATA", Some("."), listing.as_bytes());
    }
    for (mime, data) in contents {
        for chunk in data.chunks(CHUNK) {
            out += &packet("DATA", Some(mime), chunk);
        }
    }
    out += &packet("DONE", None, b"");
    out.into_bytes()
}

/// The viewer's answer to a clipboard request (`Event::Paste`), as Ghostty's reply: the bytes of the types asked for
/// that it has, in the order asked, and the types it has (for the list), or why not (`Err`: kitty's status, `EPERM`,
/// `ENOSYS`, `EBUSY`, `EIO`; OSC 52's answer is then empty).
pub fn answer(paste: &Paste, reply: Result<(&[(&str, &[u8])], &[&str]), &str>) -> Vec<u8> {
    let Some(ask) = &paste.kitty else {
        // OSC 52 carries text (Ghostty's text types).
        let text = |mime: &str| ["text/plain", "text/plain;charset=utf-8", "UTF8_STRING", "TEXT", "STRING"].contains(&mime);
        let data = reply.ok().and_then(|(contents, _)| contents.iter().find(|(mime, _)| text(mime)).map(|(_, data)| *data)).unwrap_or_default();
        return format!("\x1b]52;{};{}{}", paste.location as char, encode(data), if paste.bell { "\x07" } else { "\x1b\\" }).into_bytes();
    };
    match reply {
        Err(status) => Packet { kind: "read", status, id: &ask.id, bell: paste.bell, ..Packet::default() }.text().into_bytes(),
        Ok((contents, types)) => {
            let served: Vec<(&str, &[u8])> = paste.mimes.iter().filter_map(|mime| contents.iter().find(|(each, _)| each == mime).copied()).collect();
            success(paste.location == b'p', &ask.id, None, paste.list.then_some(types), &served, paste.bell)
        }
    }
}

/// A paste for a program that asked for paste events (mode 5522, `Modes::paste_events`): the types on offer and the
/// one-time password it reads them with (the viewer answers that read without asking).
pub fn offer(primary: bool, password: &str, types: &[&str]) -> Vec<u8> {
    success(primary, "", Some(password), Some(types), &[], false)
}
