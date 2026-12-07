//! Units as the definitions' frames (helper/protocol/messages: the term_frame, log_ranges, layout, row, meta, placement and
//! status units, the scrollback and events log items) and back: a terminal's state in the shapes every part shares,
//! for a protocol that carries the definitions' frames (the app's surface: helper/bin `terminals.watch`).
//!
//! Headers are written with `messages::context::Packer` (absolute keys of one object, base frames where an id needs
//! one), so `messages::context::Context` reads them back. A frame becomes two units: its term_frame (naming both layouts
//! and the meta) and its log_ranges. What the definitions do not carry: the status version a frame names (the status
//! is newest-wins, named by no frame; read back as 0), log items' versions (0), and bell events (the status counts
//! them until a visit: `Status::bell`). And a viewer's identity (the definitions' `identity`) as what the terminal
//! answers programs' queries with (`Term::set_identity`).

use crate::cell::{Attr, Color, Line, Link, Prompt, Semantic, Style};
use crate::graphics::{At, Format, Image, Placement};
use crate::input::{Modes, MouseEvents, MouseFormat};
use crate::sync::{Activity, Ask, Content, Display, Drops, Event, Frame, Meta, Need, Operation, POINTERS, Paste, Progress, Record, Row, Shape, Status, Step, Unit};
use crate::term::{Answers, Colors, Term};
use crate::wire::{CLICKS, Reader, decode_line, encode_attr, encode_text, varint};
use messages::context::{Context, Key, Packer, Unit as Header};
use messages::{self as m, Frame as Wire, LogHeader, LogKind, Namespace};

/// `units` of `object` as frames, back to back.
pub fn write(object: u64, units: &[Unit]) -> Vec<u8> {
    let (mut packer, mut out) = (Packer::default(), Vec::new());
    let key = |namespace, id| Key { object, namespace, id };
    let header = |packer: &mut Packer, out: &mut Vec<u8>, key: Key, version, children| packer.unit(out, &Header { key, version, children, ..Header::default() });
    for unit in units {
        let log = |packer: &Packer, kind, position| LogHeader { object: packer.object(object), kind, position, age: 0, count: 1 };
        let p = &mut packer;
        let frame = match unit {
            Unit::Frame(f) => {
                let children = vec![(key(Namespace::LAYOUT, 0), f.layouts[0]), (key(Namespace::LAYOUT, 1), f.layouts[1]), (key(Namespace::META, 0), f.meta)];
                let h = header(p, &mut out, key(Namespace::TERM_FRAME, 0), f.version, children);
                Wire::TermFrame(h, display(f)).write(&mut out);
                let range = |(floor, end): (u64, u64)| m::Range { floor, length: end - floor };
                let ranges = m::LogRanges { scrollback: range(f.scrollback), events: range(f.events), input: None };
                Wire::LogRanges(header(p, &mut out, key(Namespace::LOG_RANGES, 0), f.version, Vec::new()), ranges)
            }
            Unit::Layout { buffer, version, rows, placements } => {
                let named = |namespace, list: &[(u64, u64)]| list.iter().map(|(id, v)| (key(namespace, *id), *v)).collect::<Vec<_>>();
                let children = [named(Namespace::ROW, rows), named(Namespace::PLACEMENT, placements)].concat();
                Wire::Layout(header(p, &mut out, key(Namespace::LAYOUT, *buffer as u64), *version, children), m::Layout {})
            }
            Unit::Row(row) => Wire::Row(header(p, &mut out, key(Namespace::ROW, row.id), row.version, Vec::new()), line(&row.line)),
            Unit::Meta { version, meta: x } => Wire::Meta(header(p, &mut out, key(Namespace::META, 0), *version, Vec::new()), meta(x)),
            Unit::Status { version, status: x } => Wire::Status(header(p, &mut out, key(Namespace::STATUS, 0), *version, Vec::new()), status(x)),
            Unit::Placement(x) => Wire::Placement(header(p, &mut out, key(Namespace::PLACEMENT, x.id), x.version, Vec::new()), placement(x)),
            Unit::Scrollback { position, line: l, .. } => Wire::Scrollback(log(p, LogKind::SCROLLBACK, *position), m::Scrollback { lines: vec![line(l)] }),
            Unit::Event { position, event: e, .. } => match event(e) {
                Some(e) => Wire::Events(log(p, LogKind::EVENTS, *position), m::Events { events: vec![e] }),
                None => continue,
            },
        };
        frame.write(&mut out);
    }
    out
}

/// Frames back as (object, unit), in order; None for frames that are not a terminal's or do not resolve.
pub fn read(frames: impl IntoIterator<Item = Wire>) -> Option<Vec<(u64, Unit)>> {
    let (mut context, mut out) = (Context::default(), Vec::<(u64, Unit)>::new());
    for frame in frames {
        let (object, unit) = match &frame {
            Wire::Base(b) => {
                context.base(b);
                continue;
            }
            Wire::TermFrame(h, f) => {
                let u = context.unit(h)?;
                let named = |namespace, id| u.children.iter().find(|(k, _)| (k.namespace, k.id) == (namespace, id)).map(|(_, v)| *v);
                let layouts = [named(Namespace::LAYOUT, 0)?, named(Namespace::LAYOUT, 1)?];
                let frame = Frame { version: u.version, display: display_back(f)?, layouts, meta: named(Namespace::META, 0)?, ..Frame::default() };
                (u.key.object, Unit::Frame(frame))
            }
            // The ranges of the frame just read.
            Wire::LogRanges(h, r) => {
                let u = context.unit(h)?;
                let Some((_, Unit::Frame(f))) = out.last_mut().filter(|(object, unit)| *object == u.key.object && matches!(unit, Unit::Frame(f) if f.version == u.version)) else { return None };
                let range = |r: &m::Range| (r.floor, r.floor + r.length);
                (f.scrollback, f.events) = (range(&r.scrollback), range(&r.events));
                continue;
            }
            Wire::Layout(h, _) => {
                let u = context.unit(h)?;
                let named = |namespace| u.children.iter().filter(|(k, _)| k.namespace == namespace).map(|(k, v)| (k.id, *v)).collect();
                (u.key.object, Unit::Layout { buffer: usize::try_from(u.key.id).ok().filter(|b| *b < 2)?, version: u.version, rows: named(Namespace::ROW), placements: named(Namespace::PLACEMENT) })
            }
            Wire::Row(h, l) => {
                let u = context.unit(h)?;
                (u.key.object, Unit::Row(Row { id: u.key.id, version: u.version, line: line_back(l)? }))
            }
            Wire::Meta(h, x) => {
                let u = context.unit(h)?;
                (u.key.object, Unit::Meta { version: u.version, meta: meta_back(x)? })
            }
            Wire::Status(h, x) => {
                let u = context.unit(h)?;
                (u.key.object, Unit::Status { version: u.version, status: status_back(x)? })
            }
            Wire::Placement(h, p) => {
                let u = context.unit(h)?;
                (u.key.object, Unit::Placement(placement_back(u.key.id, u.version, p)?))
            }
            Wire::Scrollback(h, s) => {
                let object = context.object(h.object);
                for (at, l) in s.lines.iter().enumerate() {
                    out.push((object, Unit::Scrollback { position: h.position + at as u64, version: 0, line: line_back(l)? }));
                }
                continue;
            }
            Wire::Events(h, e) => {
                let object = context.object(h.object);
                for (at, e) in e.events.iter().enumerate() {
                    out.push((object, Unit::Event { position: h.position + at as u64, version: 0, event: event_back(e)? }));
                }
                continue;
            }
            _ => return None,
        };
        out.push((object, unit));
    }
    Some(out)
}

fn display(f: &Frame) -> m::TermFrame {
    let (d, modes) = (&f.display, &f.display.modes);
    let flags = m::TermFlags {
        alt: d.alt, visible: d.visible, blink: d.blink, cursor_keys: modes.cursor_keys, keypad: modes.keypad, backarrow: modes.backarrow,
        alt_esc: modes.alt_esc, bracketed_paste: modes.bracketed_paste, focus: modes.focus, modify_other_keys: modes.modify_other_keys,
        reverse: modes.reverse, sync: modes.sync, alternate_scroll_off: !modes.alternate_scroll, shift: modes.shift,
        paste_events: modes.paste_events, numlock_off: !modes.numlock, unknown: 0,
    };
    m::TermFrame {
        cols: d.cols, rows: d.rows, x: d.x, y: d.y, flags, shape: m::CursorShape(d.shape as u16), mouse: m::MouseEvents(modes.mouse as u16),
        mouse_format: m::MouseFormat(modes.mouse_format as u16), kitty: modes.kitty, cell: m::CellSize { width: d.cell.0, height: d.cell.1 },
        pointer: m::PointerShape(d.pointer as u16), semantic: m::Semantic(d.semantic as u16), click: m::Click(d.click as u16), history: f.scrollback.1,
    }
}

/// A variant of `values` by its number.
fn nth<T: Copy>(values: &[T], n: u16) -> Option<T> {
    values.get(usize::from(n)).copied()
}

fn display_back(f: &m::TermFrame) -> Option<Display> {
    let flags = &f.flags;
    (flags.unknown == 0).then_some(())?;
    let modes = Modes {
        cursor_keys: flags.cursor_keys, keypad: flags.keypad, backarrow: flags.backarrow, alt_esc: flags.alt_esc,
        bracketed_paste: flags.bracketed_paste, focus: flags.focus,
        mouse: nth(&[MouseEvents::None, MouseEvents::X10, MouseEvents::Normal, MouseEvents::Button, MouseEvents::Any], f.mouse.0)?,
        mouse_format: nth(&[MouseFormat::X10, MouseFormat::Utf8, MouseFormat::Sgr, MouseFormat::Urxvt, MouseFormat::SgrPixels], f.mouse_format.0)?,
        kitty: f.kitty, modify_other_keys: flags.modify_other_keys, reverse: flags.reverse, sync: flags.sync,
        alternate_scroll: !flags.alternate_scroll_off, shift: flags.shift, paste_events: flags.paste_events, numlock: !flags.numlock_off,
    };
    Some(Display {
        cols: f.cols, rows: f.rows, alt: flags.alt, x: f.x, y: f.y, visible: flags.visible, shape: nth(&[Shape::Block, Shape::Underline, Shape::Bar], f.shape.0)?,
        blink: flags.blink, modes, cell: (f.cell.width, f.cell.height),
        pointer: POINTERS.iter().map(|(_, p)| *p).find(|p| *p as u16 == f.pointer.0)?,
        semantic: nth(&[Semantic::Output, Semantic::Input, Semantic::Prompt], f.semantic.0)?, click: nth(&CLICKS, f.click.0)?,
    })
}

/// A normalized line as the app's pty drawing structure; shared by host drawing and the receiving helper's local echo.
pub fn drawing(source: &Line) -> m::api::PtyLine {
    use m::api as a;
    let l = line(source);
    let color = |c: &m::Color| match c {
        m::Color::Index(i) => a::PtyColor::Index(*i),
        m::Color::Rgb(c) => a::PtyColor::Rgb(a::PtyRgb { red: c.red, green: c.green, blue: c.blue }),
        _ => a::PtyColor::Default,
    };
    let attrs = l.attrs.iter().map(|v| {
        let on = |bit: u16| v.flags & bit != 0;
        a::PtyAttr { style: a::PtyStyle { bold: on(1), faint: on(2), italic: on(4), blink: on(8), inverse: on(16), invisible: on(32), strike: on(64), overline: on(128), unknown: 0 },
            underline: a::PtyUnderline(v.flags >> 8 & 7), semantic: a::PtySemantic(v.flags >> 12 & 3), fg: color(&v.fg), bg: color(&v.bg), underline_color: color(&v.underline),
            link: v.link.as_ref().map(|v| a::PtyLink { id: v.id.clone(), uri: v.uri.clone() }) }
    }).collect();
    a::PtyLine { cols: l.columns, wrapped: l.wrapped, prompt: a::PtyPrompt(l.prompt.0), text: l.text, attrs,
        runs: l.runs.iter().map(|r| a::PtyRun { length: r.length, attr: r.attr }).collect() }
}

/// A pty drawing line back into its normalized cells. Unknown attributes disable local echo, not authoritative drawing.
pub fn reading(l: &m::api::PtyLine) -> Option<Line> {
    use m::api as a;
    let color = |c: &a::PtyColor| Some(match c {
        a::PtyColor::Default => m::Color::Default,
        a::PtyColor::Index(i) => m::Color::Index(*i),
        a::PtyColor::Rgb(c) => m::Color::Rgb(m::Rgb { red: c.red, green: c.green, blue: c.blue }),
        _ => return None,
    });
    let attrs = l.attrs.iter().map(|v| {
        if v.style.unknown != 0 || v.underline.0 > crate::cell::Underline::Dashed as u16 || v.semantic.0 > Semantic::Prompt as u16 { return None; }
        let s = &v.style;
        let bits = [s.bold, s.faint, s.italic, s.blink, s.inverse, s.invisible, s.strike, s.overline];
        let flags = bits.iter().rev().fold(0u16, |n, b| n << 1 | u16::from(*b)) | v.underline.0 << 8 | v.semantic.0 << 12;
        Some(m::Attr { flags, fg: color(&v.fg)?, bg: color(&v.bg)?, underline: color(&v.underline_color)?,
            link: v.link.as_ref().map(|v| m::Hyperlink { id: v.id.clone(), uri: v.uri.clone() }) })
    }).collect::<Option<Vec<_>>>()?;
    let written = l.runs.iter().try_fold(0u16, |sum, r| sum.checked_add(r.length))?;
    line_back(&m::Line { columns: l.cols, written, wrapped: l.wrapped, text: l.text.clone(), attrs,
        runs: l.runs.iter().map(|r| m::Run { length: r.length, attr: r.attr }).collect(), prompt: m::PromptMark(l.prompt.0) })
}

/// A line: its written cells' text as term's wire has it, its attributes in first use and the runs of cells using each.
fn line(line: &Line) -> m::Line {
    let cells = &line.cells[..line.used()];
    let mut text = Vec::new();
    encode_text(&mut text, line, cells);
    let (mut order, mut attrs, mut runs) = (Vec::new(), Vec::new(), Vec::new());
    for run in cells.chunk_by(|a, b| a.attr == b.attr) {
        let index = order.iter().position(|a| *a == run[0].attr).unwrap_or_else(|| {
            order.push(run[0].attr);
            attrs.push(attr(line.attr(run[0])));
            order.len() - 1
        });
        runs.push(m::Run { length: run.len() as u16, attr: index as u16 });
    }
    m::Line { columns: line.cells.len() as u16, written: cells.len() as u16, wrapped: line.wrapped, text, attrs, runs, prompt: m::PromptMark(line.prompt as u16) }
}

/// A line back, through term's own wire form of a row (whose last run's length is the cells left).
fn line_back(l: &m::Line) -> Option<Line> {
    (l.runs.iter().map(|r| u64::from(r.length)).sum::<u64>() == u64::from(l.written)).then_some(())?;
    let prompt = nth(&[Prompt::None, Prompt::Start, Prompt::Continuation], l.prompt.0)?;
    let mut out = Vec::new();
    varint(&mut out, l.columns.into());
    varint(&mut out, u64::from(l.written) << 2 | u64::from(prompt != Prompt::None) << 1 | u64::from(l.wrapped));
    if prompt != Prompt::None {
        out.push(prompt as u8);
    }
    out.extend(&l.text);
    varint(&mut out, l.attrs.len() as u64);
    for a in &l.attrs {
        encode_attr(&mut out, &attr_back(a)?);
    }
    varint(&mut out, l.runs.len() as u64);
    for (at, run) in l.runs.iter().enumerate() {
        if at + 1 < l.runs.len() {
            varint(&mut out, run.length.into());
        }
        varint(&mut out, run.attr.into());
    }
    let mut r = Reader { data: &out, at: 0 };
    let line = decode_line(&mut r)?;
    (r.at == out.len()).then_some(line)
}

fn color(c: Color) -> m::Color {
    match c {
        Color::Default => m::Color::Default,
        Color::Index(i) => m::Color::Index(i),
        Color::Rgb(red, green, blue) => m::Color::Rgb(m::Rgb { red, green, blue }),
    }
}

fn color_back(c: &m::Color) -> Option<Color> {
    match c {
        m::Color::Default => Some(Color::Default),
        m::Color::Index(i) => Some(Color::Index(*i)),
        m::Color::Rgb(c) => Some(Color::Rgb(c.red, c.green, c.blue)),
        m::Color::Unknown(..) => None,
    }
}

fn attr(a: &Attr) -> m::Attr {
    let link = a.link.as_ref().map(|l| m::Hyperlink { id: l.id.clone(), uri: l.uri.clone() });
    m::Attr { flags: a.style.flags, fg: color(a.style.fg), bg: color(a.style.bg), underline: color(a.style.underline_color), link }
}

fn attr_back(a: &m::Attr) -> Option<Attr> {
    let style = Style { fg: color_back(&a.fg)?, bg: color_back(&a.bg)?, underline_color: color_back(&a.underline)?, flags: a.flags };
    Some(Attr { style, link: a.link.as_ref().map(|l| Box::new(Link { id: l.id.clone(), uri: l.uri.clone() })) })
}

fn rgb((red, green, blue): (u8, u8, u8)) -> m::Rgb {
    m::Rgb { red, green, blue }
}

fn rgb_back(c: &m::Rgb) -> (u8, u8, u8) {
    (c.red, c.green, c.blue)
}

const OPERATIONS: [Operation; 3] = [Operation::None, Operation::Copy, Operation::Move];

fn meta(x: &Meta) -> m::Meta {
    let drops = x.drops.as_ref().map(|d| m::DropTarget {
        mimes: d.mimes.clone(),
        answer: d.answer.as_ref().map(|(operation, mimes)| m::DropAnswer { operation: m::DropOperation(*operation as u16), mimes: mimes.clone() }),
    });
    let palette = x.palette.iter().map(|(index, (red, green, blue))| m::PaletteEntry { index: *index, red: *red, green: *green, blue: *blue }).collect();
    m::Meta {
        title: x.title.clone(), icon: x.icon.clone(), cwd: x.cwd.clone().into_bytes(), palette,
        foreground: x.foreground.map(rgb), background: x.background.map(rgb), cursor: x.cursor.map(rgb), drops,
    }
}

fn meta_back(x: &m::Meta) -> Option<Meta> {
    let drops = match &x.drops {
        Some(d) => Some(Drops {
            mimes: d.mimes.clone(),
            answer: match &d.answer {
                Some(a) => Some((nth(&OPERATIONS, a.operation.0)?, a.mimes.clone())),
                None => None,
            },
        }),
        None => None,
    };
    Some(Meta {
        title: x.title.clone(), icon: x.icon.clone(), cwd: String::from_utf8(x.cwd.clone()).ok()?,
        palette: x.palette.iter().map(|p| (p.index, (p.red, p.green, p.blue))).collect(),
        foreground: x.foreground.as_ref().map(rgb_back), background: x.background.as_ref().map(rgb_back), cursor: x.cursor.as_ref().map(rgb_back), drops,
    })
}

const ACTIVITIES: [Activity; 5] = [Activity::Idle, Activity::Working, Activity::Done, Activity::Blocked, Activity::Error];
const NEEDS: [Need; 3] = [Need::Permission, Need::Question, Need::Auth];

fn status(x: &Status) -> m::Status {
    let progress = x.progress.map(|p| match p {
        Progress::Set(percent) => m::ProgressBar::Set(m::ProgressBarSet { percent }),
        Progress::Error(percent) => m::ProgressBar::Error(m::ProgressBarError { percent }),
        Progress::Indeterminate => m::ProgressBar::Indeterminate,
        Progress::Pause(percent) => m::ProgressBar::Pause(m::ProgressBarPause { percent }),
    });
    let records = x.records.iter().map(|r| m::StatusRecord {
        id: r.id.clone(), activity: m::StatusActivity(r.activity as u16), need: r.need.map(|n| m::Need(n as u16)), progress: r.progress,
        app: r.app.clone(), title: r.title.clone(), message: r.message.clone(),
    });
    m::Status { progress, records: records.collect(), password_input: x.password_input, bell: x.bell }
}

fn status_back(x: &m::Status) -> Option<Status> {
    let progress = match &x.progress {
        Some(m::ProgressBar::Set(p)) => Some(Progress::Set(p.percent)),
        Some(m::ProgressBar::Error(p)) => Some(Progress::Error(p.percent)),
        Some(m::ProgressBar::Indeterminate) => Some(Progress::Indeterminate),
        Some(m::ProgressBar::Pause(p)) => Some(Progress::Pause(p.percent)),
        Some(m::ProgressBar::Unknown(..)) => return None,
        None => None,
    };
    let records = x.records.iter().map(|r| {
        let need = match r.need { Some(n) => Some(nth(&NEEDS, n.0)?), None => None };
        // The retired frame definitions do not carry origin report counters; pty's own state does.
        Some(Record { id: r.id.clone(), activity: nth(&ACTIVITIES, r.activity.0)?, need, progress: r.progress, app: r.app.clone(), title: r.title.clone(), message: r.message.clone(), serial: 0 })
    });
    Some(Status { progress, records: records.collect::<Option<_>>()?, password_input: x.password_input, bell: x.bell })
}

fn placement(p: &Placement) -> m::Placement {
    let at = match p.at {
        At::Cell { row, x } => m::Anchor::Cell(m::AnchorCell { row, x }),
        At::History { position, x } => m::Anchor::History(m::AnchorHistory { position, x }),
        At::Virtual => m::Anchor::Virtual,
        At::Parent { id, h, v } => m::Anchor::Parent(m::AnchorParent { id, h, v }),
    };
    let (i, [x, y, width, height]) = (&p.image, p.crop);
    m::Placement {
        image: i.id, hash: i.hash.to_vec(), format: m::ImageFormat(i.format as u16), zlib: i.zlib, internal: p.internal, width: i.width,
        height: i.height, size: i.size, placement: p.placement, at, offset_x: p.offset.0, offset_y: p.offset.1, crop: m::Crop { x, y, width, height },
        columns: p.size.0, rows: p.size.1, z: p.z,
    }
}

fn placement_back(id: u64, version: u64, p: &m::Placement) -> Option<Placement> {
    let at = match &p.at {
        m::Anchor::Cell(a) => At::Cell { row: a.row, x: a.x },
        m::Anchor::History(a) => At::History { position: a.position, x: a.x },
        m::Anchor::Virtual => At::Virtual,
        m::Anchor::Parent(a) => At::Parent { id: a.id, h: a.h, v: a.v },
        m::Anchor::Unknown(..) => return None,
    };
    let format = nth(&[Format::Rgb, Format::Rgba, Format::Png], p.format.0)?;
    let image = Image { id: p.image, hash: p.hash.as_slice().try_into().ok()?, format, zlib: p.zlib, width: p.width, height: p.height, size: p.size };
    let crop = [p.crop.x, p.crop.y, p.crop.width, p.crop.height];
    Some(Placement { id, version, image, placement: p.placement, internal: p.internal, at, offset: (p.offset_x, p.offset_y), crop, size: (p.columns, p.rows), z: p.z })
}

impl Term {
    /// A viewer's identity (the definitions' `identity`, newest wins): what programs' queries are answered with. Its
    /// colors when it gives both default ones (its palette entries over Ghostty's palette), else none (color queries go
    /// unanswered); its answers when this crate knows them and its cell's pixels when it gives them, else the
    /// terminal's stay (a value from a newer viewer, a field an older one did not have).
    pub fn set_identity(&mut self, x: &m::Identity) {
        self.config.colors = x.foreground.as_ref().zip(x.background.as_ref()).map(|(foreground, background)| {
            let mut colors = Colors { foreground: rgb_back(foreground), background: rgb_back(background), cursor: x.cursor.as_ref().map(rgb_back), ..Colors::default() };
            for p in &x.palette {
                colors.palette[usize::from(p.index)] = (p.red, p.green, p.blue);
            }
            colors
        });
        if let Some(answers) = nth(&[Answers::GHOSTTY, Answers::MOSH], x.answers.0) {
            (self.config.answers, self.notes.extended) = (answers, answers.extended);
        }
        if x.cell.width > 0 && x.cell.height > 0 {
            self.set_cell(x.cell.width, x.cell.height);
        }
    }
}

/// An event as the definitions have it; None for a bell (the status counts it).
fn event(e: &Event) -> Option<m::Event> {
    Some(match e {
        Event::Bell => return None,
        Event::Notify { title, body } => m::Event::Notify(m::EventNotify { title: title.clone(), body: body.clone() }),
        Event::Copy { location, contents } => {
            let contents = contents.iter().map(|c| m::Content { mime: c.mime.clone(), hash: c.hash.to_vec(), length: c.length }).collect();
            m::Event::Copy(m::EventCopy { location: *location, contents })
        }
        Event::Paste(p) => {
            let kitty = p.kitty.as_ref().map(|a| m::Ask { id: a.id.clone(), name: a.name.clone(), password: a.password.clone() });
            m::Event::Paste(m::EventPaste { location: p.location, mimes: p.mimes.clone(), list: p.list, kitty, bell: p.bell })
        }
        Event::Step(s) => m::Event::Step(match s {
            Step::Prompt(kind) => m::Step::Prompt(m::StepPrompt { kind: *kind }),
            Step::Input => m::Step::Input,
            Step::Output(line) => m::Step::Output(m::StepOutput { line: line.clone() }),
            Step::End(code, error) => m::Step::End(m::StepEnd { code: *code, error: error.clone() }),
        }),
        Event::Resize { rows, cols } => m::Event::Resize(m::EventResize { rows: *rows, cols: *cols }),
    })
}

fn event_back(e: &m::Event) -> Option<Event> {
    Some(match e {
        m::Event::Notify(n) => Event::Notify { title: n.title.clone(), body: n.body.clone() },
        m::Event::Copy(c) => {
            let contents = c.contents.iter().map(|c| Some(Content { mime: c.mime.clone(), hash: c.hash.as_slice().try_into().ok()?, length: c.length }));
            Event::Copy { location: c.location, contents: contents.collect::<Option<_>>()? }
        }
        m::Event::Paste(p) => {
            let kitty = p.kitty.as_ref().map(|a| Ask { id: a.id.clone(), name: a.name.clone(), password: a.password.clone() });
            Event::Paste(Paste { location: p.location, mimes: p.mimes.clone(), list: p.list, kitty, bell: p.bell })
        }
        m::Event::Step(s) => Event::Step(match s {
            m::Step::Prompt(p) => Step::Prompt(p.kind),
            m::Step::Input => Step::Input,
            m::Step::Output(o) => Step::Output(o.line.clone()),
            m::Step::End(end) => Step::End(end.code, end.error.clone()),
            m::Step::Unknown(..) => return None,
        }),
        m::Event::Resize(r) => Event::Resize { rows: r.rows, cols: r.cols },
        _ => return None,
    })
}

#[cfg(test)]
#[path = "frames.test.rs"]
mod tests;
