//! Units as bytes (README "Wire"): one unit at a time, each on its own (a row needs no other unit to be read) and
//! self-delimiting, so a protocol packs units into datagrams as it likes. Numbers are LEB128 varints. A row is its
//! text, then its own table of attributes and the runs of cells using each; a layout is runs of consecutive ids and
//! runs of equal versions. Decoding takes any bytes: a unit and the bytes it took, or None.

use crate::cell::{Attr, CLUSTER, Cell, Color, DEFAULT, Line, Link, Prompt, Semantic, Style, Wide, flag};
use crate::input::{Modes, MouseEvents, MouseFormat};
use crate::sync::{Activity, Ask, Click, Content, Display, Drops, Event, Frame, Meta, Need, Operation, POINTERS, Paste, Progress, Record, Row, Shape, Status, Step, Unit};

/// Rows of a layout, cells of a line: what a terminal's size allows.
const MAX: u64 = u16::MAX as u64;

/// Clicks by their numbers.
pub(crate) const CLICKS: [Click; 7] = [Click::None, Click::Line, Click::Multiple, Click::Vertical, Click::Smart, Click::Absolute, Click::Relative];

pub(crate) fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn bytes(out: &mut Vec<u8>, data: &[u8]) {
    varint(out, data.len() as u64);
    out.extend(data);
}

pub(crate) struct Reader<'a> {
    pub data: &'a [u8],
    pub at: usize,
}

/// A signed number as an unsigned one (0, -1, 1, -2, ...: small either way) and back.
pub(crate) fn zigzag(value: i64) -> u64 {
    (value << 1 ^ value >> 63) as u64
}

pub(crate) fn unzigzag(value: u64) -> i64 {
    (value >> 1) as i64 ^ (value & 1).wrapping_neg() as i64
}

impl<'a> Reader<'a> {
    pub fn byte(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    pub fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    /// A varint no larger than `max`.
    pub fn number(&mut self, max: u64) -> Option<usize> {
        self.varint().filter(|value| *value <= max).map(|value| value as usize)
    }

    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let data = self.data.get(self.at..self.at.checked_add(count)?)?;
        self.at += count;
        Some(data)
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let count = self.number((self.data.len() - self.at) as u64)?;
        self.take(count)
    }

    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }

    fn rgb(&mut self) -> Option<(u8, u8, u8)> {
        let v = self.take(3)?;
        Some((v[0], v[1], v[2]))
    }
}

/// Runs of `values` that `joins` (previous, next) keeps together: (first value, length).
fn runs(values: impl Iterator<Item = u64>, joins: impl Fn(u64, u64) -> bool) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64, u64)> = Vec::new();
    for value in values {
        match out.last_mut() {
            Some((_, last, length)) if joins(*last, value) => (*last, *length) = (value, *length + 1),
            _ => out.push((value, value, 1)),
        }
    }
    out.into_iter().map(|(first, _, length)| (first, length)).collect()
}

impl Unit {
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Unit::Frame(frame) => {
                out.push(0);
                encode_frame(out, frame);
            }
            Unit::Layout { buffer, version, rows, placements } => {
                out.extend([1, *buffer as u8]);
                varint(out, *version);
                // Ids: runs of consecutive ones, each from where the one before ended. Versions: runs of equal ones.
                let ids = runs(rows.iter().map(|row| row.0), |last, next| last.wrapping_add(1) == next);
                varint(out, ids.len() as u64);
                let mut end = 0u64;
                for (first, length) in ids {
                    varint(out, zigzag(first.wrapping_sub(end) as i64));
                    varint(out, length);
                    end = first.wrapping_add(length);
                }
                let versions = runs(rows.iter().map(|row| row.1), |last, next| last == next);
                varint(out, versions.len() as u64);
                for (each, length) in versions {
                    varint(out, version.wrapping_sub(each));
                    varint(out, length);
                }
                // Placements (ids rising): each id from the one before, its version back from the layout's.
                varint(out, placements.len() as u64);
                let mut last = 0u64;
                for (id, each) in placements {
                    varint(out, id.wrapping_sub(last));
                    varint(out, version.wrapping_sub(*each));
                    last = *id;
                }
            }
            Unit::Row(row) => {
                out.push(2);
                varint(out, row.id);
                varint(out, row.version);
                encode_line(out, &row.line);
            }
            Unit::Meta { version, meta } => {
                out.push(3);
                varint(out, *version);
                for text in [&meta.title, &meta.icon, &meta.cwd] {
                    bytes(out, text.as_bytes());
                }
                varint(out, meta.palette.len() as u64);
                for (index, (r, g, b)) in &meta.palette {
                    out.extend([*index, *r, *g, *b]);
                }
                for color in [meta.foreground, meta.background, meta.cursor] {
                    match color {
                        Some((r, g, b)) => out.extend([1, r, g, b]),
                        None => out.push(0),
                    }
                }
                // The drop target: 0 none, else 1, or 2 + the answer's operation; its types, the answer's types.
                let Some(drops) = &meta.drops else { return out.push(0) };
                out.push(drops.answer.as_ref().map_or(1, |(operation, _)| 2 + *operation as u8));
                for list in std::iter::once(&drops.mimes).chain(drops.answer.as_ref().map(|(_, mimes)| mimes)) {
                    varint(out, list.len() as u64);
                    list.iter().for_each(|mime| bytes(out, mime.as_bytes()));
                }
            }
            Unit::Status { version, status } => {
                out.push(7);
                varint(out, *version);
                // Progress: a byte (0 none, 1 set, 2 error, 3 indeterminate, 4 paused), a percentage (255: none).
                let (state, value) = match status.progress {
                    None => (0, None),
                    Some(Progress::Set(value)) => (1, value),
                    Some(Progress::Error(value)) => (2, value),
                    Some(Progress::Indeterminate) => (3, None),
                    Some(Progress::Pause(value)) => (4, value),
                };
                out.extend([state, value.unwrap_or(255)]);
                // Status records: each id, activity, need (0 none), progress (255 none), app, title, message.
                varint(out, status.records.len() as u64);
                for record in &status.records {
                    bytes(out, record.id.as_bytes());
                    out.extend([record.activity as u8, record.need.map_or(0, |need| need as u8 + 1), record.progress.unwrap_or(255)]);
                    for text in [&record.app, &record.title, &record.message] {
                        bytes(out, text.as_bytes());
                    }
                    varint(out, record.serial);
                }
                out.push(u8::from(status.password_input));
                varint(out, status.bell);
            }
            Unit::Scrollback { position, version, line } => {
                out.push(4);
                varint(out, *position);
                varint(out, *version);
                encode_line(out, line);
            }
            Unit::Event { position, version, event } => {
                out.push(5);
                varint(out, *position);
                varint(out, *version);
                match event {
                    Event::Bell => out.push(0),
                    Event::Notify { title, body } => {
                        out.push(1);
                        bytes(out, title.as_bytes());
                        bytes(out, body.as_bytes());
                    }
                    Event::Copy { location, contents } => {
                        out.extend([2, *location]);
                        varint(out, contents.len() as u64);
                        for content in contents {
                            bytes(out, content.mime.as_bytes());
                            out.extend(content.hash);
                            varint(out, content.length);
                        }
                    }
                    Event::Paste(paste) => {
                        out.extend([5, paste.location, u8::from(paste.list) | u8::from(paste.bell) << 1 | u8::from(paste.kitty.is_some()) << 2]);
                        varint(out, paste.mimes.len() as u64);
                        for mime in &paste.mimes {
                            bytes(out, mime.as_bytes());
                        }
                        if let Some(ask) = &paste.kitty {
                            for text in [&ask.id, &ask.name, &ask.password] {
                                bytes(out, text.as_bytes());
                            }
                        }
                    }
                    Event::Resize { rows, cols } => {
                        out.push(4);
                        varint(out, u64::from(*rows));
                        varint(out, u64::from(*cols));
                    }
                    Event::Step(step) => {
                        out.push(3);
                        match step {
                            Step::Prompt(kind) => out.extend([0, *kind]),
                            Step::Input => out.push(1),
                            Step::Output(line) => {
                                out.push(2);
                                bytes(out, line.as_bytes());
                            }
                            Step::End(code, error) => {
                                out.push(3);
                                match code {
                                    Some(code) => {
                                        out.push(1);
                                        varint(out, zigzag(i64::from(*code)));
                                    }
                                    None => out.push(0),
                                }
                                bytes(out, error.as_bytes());
                            }
                        }
                    }
                }
            }
            Unit::Placement(placement) => {
                out.push(6);
                placement.encode(out);
            }
        }
    }

    /// The unit at the start of `data` and the bytes it took; None when they are not one (cut short, malformed).
    pub fn decode(data: &[u8]) -> Option<(Unit, usize)> {
        let r = &mut Reader { data, at: 0 };
        let unit = match r.byte()? {
            0 => Unit::Frame(decode_frame(r)?),
            1 => {
                let buffer = usize::from(r.byte().filter(|buffer| *buffer < 2)?);
                let version = r.varint()?;
                let mut ids = Vec::new();
                let mut end = 0u64;
                for _ in 0..r.number(MAX)? {
                    let first = end.wrapping_add(unzigzag(r.varint()?) as u64);
                    let length = r.number(MAX - ids.len() as u64)? as u64;
                    ids.extend((0..length).map(|offset| first.wrapping_add(offset)));
                    end = first.wrapping_add(length);
                }
                let mut versions = Vec::new();
                for _ in 0..r.number(MAX)? {
                    let each = version.wrapping_sub(r.varint()?);
                    let length = r.number((ids.len() - versions.len()) as u64)?;
                    versions.extend(std::iter::repeat_n(each, length));
                }
                (versions.len() == ids.len()).then_some(())?;
                let (mut placements, mut last) = (Vec::new(), 0u64);
                for _ in 0..r.number(MAX)? {
                    last = last.wrapping_add(r.varint()?);
                    placements.push((last, version.wrapping_sub(r.varint()?)));
                }
                Unit::Layout { buffer, version, rows: ids.into_iter().zip(versions).collect(), placements }
            }
            2 => Unit::Row(Row { id: r.varint()?, version: r.varint()?, line: decode_line(r)? }),
            3 => {
                let version = r.varint()?;
                let (title, icon, cwd) = (r.string()?, r.string()?, r.string()?);
                let count = r.number((data.len() / 4) as u64)?;
                let palette = (0..count).map(|_| Some((r.byte()?, r.rgb()?))).collect::<Option<_>>()?;
                let mut colors = [None; 3];
                for color in &mut colors {
                    *color = match r.byte()? {
                        0 => None,
                        1 => Some(r.rgb()?),
                        _ => return None,
                    };
                }
                let [foreground, background, cursor] = colors;
                fn list(r: &mut Reader) -> Option<Vec<String>> {
                    (0..r.number(r.data.len() as u64)?).map(|_| r.string()).collect()
                }
                let drops = match r.byte()? {
                    0 => None,
                    kind @ 1..=4 => {
                        let mimes = list(r)?;
                        let answer = match kind {
                            1 => None,
                            _ => Some(([Operation::None, Operation::Copy, Operation::Move][usize::from(kind - 2)], list(r)?)),
                        };
                        Some(Drops { mimes, answer })
                    }
                    _ => return None,
                };
                Unit::Meta { version, meta: Meta { title, icon, cwd, palette, foreground, background, cursor, drops } }
            }
            7 => {
                let version = r.varint()?;
                let percent = |value: u8| (value <= 100).then_some(value);
                let (state, value) = (r.byte()?, r.byte().filter(|value| *value <= 100 || *value == 255)?);
                let progress = match state {
                    0 => None,
                    1 => Some(Progress::Set(percent(value))),
                    2 => Some(Progress::Error(percent(value))),
                    3 => Some(Progress::Indeterminate),
                    4 => Some(Progress::Pause(percent(value))),
                    _ => return None,
                };
                let count = r.number(crate::sync::STATUS as u64)?;
                let activities = [Activity::Idle, Activity::Working, Activity::Done, Activity::Blocked, Activity::Error];
                let records = (0..count).map(|_| {
                    let id = r.string()?;
                    let (activity, need, progress) = (*activities.get(usize::from(r.byte()?))?, r.byte()?, r.byte().filter(|value| *value <= 100 || *value == 255)?);
                    let need = match need {
                        0 => None,
                        need => Some(*[Need::Permission, Need::Question, Need::Auth].get(usize::from(need) - 1)?),
                    };
                    Some(Record { id, activity, need, progress: percent(progress), app: r.string()?, title: r.string()?, message: r.string()?, serial: r.varint()? })
                }).collect::<Option<Vec<_>>>()?;
                let password_input = match r.byte()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                Unit::Status { version, status: Status { progress, records, password_input, bell: r.varint()? } }
            }
            4 => Unit::Scrollback { position: r.varint()?, version: r.varint()?, line: decode_line(r)? },
            5 => {
                let (position, version) = (r.varint()?, r.varint()?);
                let event = match r.byte()? {
                    0 => Event::Bell,
                    1 => Event::Notify { title: r.string()?, body: r.string()? },
                    2 => {
                        let location = r.byte()?;
                        let count = r.number((data.len() / 34) as u64)?;
                        let contents = (0..count).map(|_| Some(Content { mime: r.string()?, hash: r.take(32)?.try_into().ok()?, length: r.varint()? })).collect::<Option<_>>()?;
                        Event::Copy { location, contents }
                    }
                    5 => {
                        let (location, flags) = (r.byte()?, r.byte().filter(|flags| *flags < 8)?);
                        let count = r.number(data.len() as u64)?;
                        let mimes = (0..count).map(|_| r.string()).collect::<Option<_>>()?;
                        let kitty = if flags & 4 != 0 { Some(Ask { id: r.string()?, name: r.string()?, password: r.string()? }) } else { None };
                        Event::Paste(Paste { location, mimes, list: flags & 1 != 0, kitty, bell: flags & 2 != 0 })
                    }
                    3 => Event::Step(match r.byte()? {
                        0 => Step::Prompt(r.byte().filter(|kind| *kind < 4)?),
                        1 => Step::Input,
                        2 => Step::Output(r.string()?),
                        3 => {
                            let code = match r.byte()? {
                                0 => None,
                                1 => Some(i32::try_from(unzigzag(r.varint()?)).ok()?),
                                _ => return None,
                            };
                            Step::End(code, r.string()?)
                        }
                        _ => return None,
                    }),
                    4 => Event::Resize { rows: r.number(MAX)? as u16, cols: r.number(MAX)? as u16 },
                    _ => return None,
                };
                Unit::Event { position, version, event }
            }
            6 => Unit::Placement(crate::graphics::Placement::decode(r)?),
            _ => return None,
        };
        Some((unit, r.at))
    }
}

/// Version, size, cursor, flags (alt, cursor visible and blinking, the modes that are on or off), cursor shape and
/// mouse modes in a byte, kitty flags, (pointer | semantic << 6 | click << 8); the layouts', meta's and status's versions
/// as distances back from the frame's; the log ranges as (floor, length); a cell's pixels.
fn encode_frame(out: &mut Vec<u8>, frame: &Frame) {
    let (display, modes) = (&frame.display, &frame.display.modes);
    for value in [frame.version, display.cols.into(), display.rows.into(), display.x.into(), display.y.into()] {
        varint(out, value);
    }
    // Flags set less often last, alternate scroll and numlock as their opposites (on by default): a frame of defaults
    // stays in 2 bytes.
    let flags = [display.alt, display.visible, display.blink, modes.cursor_keys, modes.keypad, modes.backarrow, modes.alt_esc,
        modes.bracketed_paste, modes.focus, modes.modify_other_keys, modes.reverse, modes.sync, !modes.alternate_scroll, modes.shift, modes.paste_events, !modes.numlock];
    varint(out, flags.iter().rev().fold(0, |bits, flag| bits << 1 | u64::from(*flag)));
    out.extend([display.shape as u8 | (modes.mouse as u8) << 2 | (modes.mouse_format as u8) << 5, modes.kitty]);
    varint(out, display.pointer as u64 | (display.semantic as u64) << 6 | (display.click as u64) << 8);
    let (scrollback, events) = (frame.scrollback, frame.events);
    for value in [frame.layouts[0], frame.layouts[1], frame.meta, frame.status] {
        varint(out, frame.version.wrapping_sub(value));
    }
    for value in [scrollback.0, scrollback.1.wrapping_sub(scrollback.0), events.0, events.1.wrapping_sub(events.0)] {
        varint(out, value);
    }
    varint(out, display.cell.0.into());
    varint(out, display.cell.1.into());
}

fn decode_frame(r: &mut Reader) -> Option<Frame> {
    let version = r.varint()?;
    let [cols, rows, x, y] = [r.number(MAX)?, r.number(MAX)?, r.number(MAX)?, r.number(MAX)?].map(|value| value as u16);
    let flags = r.varint().filter(|flags| *flags >> 16 == 0)?;
    let on = |bit: u32| flags >> bit & 1 == 1;
    let (kinds, kitty) = (r.byte()?, r.byte()?);
    let shape = *[Shape::Block, Shape::Underline, Shape::Bar].get(usize::from(kinds & 3))?;
    let mouse = *[MouseEvents::None, MouseEvents::X10, MouseEvents::Normal, MouseEvents::Button, MouseEvents::Any].get(usize::from(kinds >> 2 & 7))?;
    let mouse_format =
        *[MouseFormat::X10, MouseFormat::Utf8, MouseFormat::Sgr, MouseFormat::Urxvt, MouseFormat::SgrPixels].get(usize::from(kinds >> 5))?;
    let modes = Modes {
        cursor_keys: on(3), keypad: on(4), backarrow: on(5), alt_esc: on(6), bracketed_paste: on(7), focus: on(8), mouse, mouse_format,
        kitty, modify_other_keys: on(9), reverse: on(10), sync: on(11), alternate_scroll: !on(12), shift: on(13), paste_events: on(14), numlock: !on(15),
    };
    let extras = r.varint()?;
    let pointer = POINTERS.iter().map(|(_, pointer)| *pointer).find(|pointer| *pointer as u64 == extras & 63)?;
    let semantic = *[Semantic::Output, Semantic::Input, Semantic::Prompt].get(usize::try_from(extras >> 6 & 3).ok()?)?;
    let click = *CLICKS.get(usize::try_from(extras >> 8).ok()?)?;
    let [primary, alternate, meta, status] = [r.varint()?, r.varint()?, r.varint()?, r.varint()?].map(|back| version.wrapping_sub(back));
    let (scrollback, after) = (r.varint()?, r.varint()?);
    let (events, more) = (r.varint()?, r.varint()?);
    let cell = (r.number(MAX)? as u16, r.number(MAX)? as u16);
    let display = Display { cols, rows, alt: on(0), x, y, visible: on(1), shape, blink: on(2), modes, cell, pointer, semantic, click };
    let ranges = ((scrollback, scrollback.wrapping_add(after)), (events, events.wrapping_add(more)));
    Some(Frame { version, display, layouts: [primary, alternate], meta, status, scrollback: ranges.0, events: ranges.1 })
}

/// Cells, (cells written << 2 | marked << 1 | wrapped) (past the last written one, cells are empty with default
/// attributes), the prompt mark when marked (1 a prompt starts, 2 it goes on), the written cells' text, their attributes as a table (each distinct one once, in first use order) and runs (length but
/// for the last, table index). Text per cell: a code point's UTF-8, or a marker: 0 erased, 1 cluster (length, UTF-8),
/// 2 a wide code point, 3 spacer, 4 a wide cluster, 5 a code point below 0x20; a wide character's second cell is
/// implied.
pub(crate) fn encode_line(out: &mut Vec<u8>, line: &Line) {
    let written = line.used();
    varint(out, line.cells.len() as u64);
    let marked = line.prompt != Prompt::None;
    varint(out, (written as u64) << 2 | u64::from(marked) << 1 | u64::from(line.wrapped));
    if marked {
        out.push(line.prompt as u8);
    }
    let cells = &line.cells[..written];
    if line.attrs.is_empty() {
        // fast-path: every cell has the default attributes: one entry, one run (none without cells).
        encode_text(out, line, cells);
        if written > 0 {
            out.push(1);
            encode_attr(out, &DEFAULT);
            out.extend([1, 0]);
        } else {
            out.extend([0, 0]);
        }
        return;
    }
    // The text, run by run of one attr; the runs kept (attr, length) for the table and spans after it.
    let (mut small, mut large, mut count, mut x) = ([(0u16, 0u16); 64], Vec::new(), 0, 0);
    while x < written {
        let attr = cells[x].attr;
        let end = x + cells[x..].iter().position(|cell| cell.attr != attr).unwrap_or(written - x);
        encode_text(out, line, &cells[x..end]);
        let run = (attr, (end - x) as u16);
        if count < small.len() {
            small[count] = run;
        } else {
            if count == small.len() {
                large.extend_from_slice(&small);
            }
            large.push(run);
        }
        (count, x) = (count + 1, end);
    }
    let runs = if count <= small.len() { &small[..count] } else { &large[..] };
    // The table: the line's entries in first use (`order`), and each one's place there (`index`, by the line's attr).
    let (mut little, mut big);
    let (index, order): (&mut [u16], &mut [u16]) = if line.attrs.len() < 64 {
        little = ([u16::MAX; 64], [0; 64]);
        (&mut little.0, &mut little.1)
    } else {
        big = (vec![u16::MAX; line.attrs.len() + 1], vec![0; line.attrs.len() + 1]);
        (&mut big.0, &mut big.1)
    };
    let mut entries = 0;
    for (attr, _) in runs {
        if index[usize::from(*attr)] == u16::MAX {
            (index[usize::from(*attr)], order[entries]) = (entries as u16, *attr);
            entries += 1;
        }
    }
    varint(out, entries as u64);
    for attr in &order[..entries] {
        encode_attr(out, line.attr(Cell { attr: *attr, ..Cell::default() }));
    }
    varint(out, runs.len() as u64);
    for (at, (attr, length)) in runs.iter().enumerate() {
        if at + 1 < runs.len() {
            varint(out, u64::from(*length));
        }
        varint(out, u64::from(index[usize::from(*attr)]));
    }
}

/// Cells' text (`encode_line`'s per cell markers).
pub(crate) fn encode_text(out: &mut Vec<u8>, line: &Line, cells: &[Cell]) {
    let mut x = 0;
    while x < cells.len() {
        // fast-path: printable ASCII in narrow cells, a byte each
        let run = cells[x..].iter().take_while(|cell| cell.wide == Wide::Narrow && (0x20..0x80).contains(&cell.text)).count();
        out.extend(cells[x..x + run].iter().map(|cell| cell.text as u8));
        x += run;
        let Some(cell) = cells.get(x) else { break };
        x += 1;
        let wide = cell.wide == Wide::Wide;
        match cell.wide {
            Wide::Tail => {}
            Wide::Spacer => out.push(3),
            _ if cell.text & CLUSTER != 0 => {
                out.push(if wide { 4 } else { 1 });
                bytes(out, line.clusters[(cell.text & !CLUSTER) as usize].as_bytes());
            }
            _ if cell.text == 0 => out.push(0),
            _ => {
                if wide || cell.text < 0x20 {
                    out.push(if wide { 2 } else { 5 });
                }
                out.extend(char::from_u32(cell.text).unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }
}

pub(crate) fn decode_line(r: &mut Reader) -> Option<Line> {
    let cols = r.number(MAX)?;
    let head = r.varint()?;
    let written = usize::try_from(head >> 2).ok().filter(|written| *written <= cols)?;
    let mut line = Line::new(cols, Color::Default);
    line.wrapped = head & 1 == 1;
    if head & 2 != 0 {
        line.prompt = *[Prompt::Start, Prompt::Continuation].get(usize::from(r.byte()?).wrapping_sub(1))?;
    }
    let mut x = 0;
    while x < written {
        let marker = r.byte()?;
        let (text, wide) = match marker {
            0 => (0, false),
            3 => {
                line.cells[x].wide = Wide::Spacer;
                x += 1;
                continue;
            }
            1 | 4 => {
                let text = r.string().filter(|text| !text.is_empty() && !text.chars().any(is_terminal_control))?;
                line.clusters.push(text);
                (CLUSTER | (line.clusters.len() - 1) as u32, marker == 4)
            }
            2 => (decode_char(r, None).filter(|point| !char::from_u32(*point).is_none_or(is_terminal_control))?, true),
            5 => return None,
            _ => (decode_char(r, Some(marker)).filter(|point| !char::from_u32(*point).is_none_or(is_terminal_control))?, false),
        };
        line.cells[x] = Cell { text, attr: 0, wide: if wide { Wide::Wide } else { Wide::Narrow } };
        if wide {
            *line.cells.get_mut(x + 1).filter(|_| x + 1 < written)? = Cell { text: 0, attr: 0, wide: Wide::Tail };
            x += 1;
        }
        x += 1;
    }
    let table = (0..r.number(written as u64)?).map(|_| decode_attr(r)).collect::<Option<Vec<Attr>>>()?;
    let spans = r.number(written as u64)?;
    if (spans == 0) != (written == 0) {
        return None;
    }
    let mut x = 0;
    for at in 0..spans {
        let length = if at + 1 < spans { r.number((written - x) as u64)? } else { written - x };
        let attr = line.intern(table.get(r.number(MAX)?)?, 0);
        for cell in &mut line.cells[x..x + length] {
            cell.attr = attr;
        }
        x += length;
    }
    line.compact();
    Some(line)
}

/// C0 (0x00..=0x1F) and C1 (0x80..=0x9F) control characters that must never appear in terminal cell text.
fn is_terminal_control(c: char) -> bool {
    let n = c as u32;
    n < 0x20 || (0x80..=0x9F).contains(&n)
}

/// A UTF-8 code point: its first byte given, or read.
fn decode_char(r: &mut Reader, first: Option<u8>) -> Option<u32> {
    let first = match first {
        Some(first) => first,
        None => r.byte()?,
    };
    let count = [1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 2, 2, 3, 4][usize::from(first >> 4)];
    let mut data = [first, 0, 0, 0];
    data[1..count.max(1)].copy_from_slice(r.take(count.max(1) - 1)?);
    std::str::from_utf8(&data[..count.max(1)]).ok().filter(|_| count > 0)?.chars().next().map(u32::from)
}

/// A header (fg, bg and underline color: 2 bits each, 0 default, 1 palette index, 2 direct; bit 6 flags; bit 7 link),
/// the flags, the colors (a byte or three), the link (id present, id, URI).
pub(crate) fn encode_attr(out: &mut Vec<u8>, attr: &Attr) {
    let style = &attr.style;
    let colors = [style.fg, style.bg, style.underline_color];
    let kind = |color: &Color| match color {
        Color::Default => 0,
        Color::Index(_) => 1,
        Color::Rgb(..) => 2,
    };
    out.push(colors.iter().rev().fold(0, |header, color| header << 2 | kind(color)) | u8::from(style.flags != 0) << 6 | u8::from(attr.link.is_some()) << 7);
    if style.flags != 0 {
        varint(out, style.flags.into());
    }
    for color in colors {
        match color {
            Color::Index(index) => out.push(index),
            Color::Rgb(r, g, b) => out.extend([r, g, b]),
            Color::Default => {}
        }
    }
    if let Some(link) = &attr.link {
        out.push(u8::from(link.id.is_some()));
        if let Some(id) = &link.id {
            bytes(out, id.as_bytes());
        }
        bytes(out, link.uri.as_bytes());
    }
}

fn decode_attr(r: &mut Reader) -> Option<Attr> {
    let header = r.byte()?;
    let flags = if header & 64 != 0 { u16::try_from(r.varint()?).ok().filter(|flags| *flags != 0 && *flags & flag::SEMANTIC != flag::SEMANTIC)? } else { 0 };
    let mut colors = [Color::Default; 3];
    for (at, color) in colors.iter_mut().enumerate() {
        *color = match header >> (2 * at) & 3 {
            0 => Color::Default,
            1 => Color::Index(r.byte()?),
            2 => {
                let (red, green, blue) = r.rgb()?;
                Color::Rgb(red, green, blue)
            }
            _ => return None,
        };
    }
    let link = match header & 128 {
        0 => None,
        _ => {
            let id = match r.byte()? {
                0 => None,
                1 => Some(r.string()?),
                _ => return None,
            };
            Some(Box::new(Link { id, uri: r.string()? }))
        }
    };
    let [fg, bg, underline_color] = colors;
    Some(Attr { style: Style { fg, bg, underline_color, flags }, link })
}

#[cfg(test)]
#[path = "wire.test.rs"]
pub(crate) mod tests;
