//! libghostty-vt answering as the app's terminal does (this crate's `Answers::GHOSTTY` and default `Config`: device
//! attributes, XTVERSION, size reports with 10x20 cells, a dark color scheme, an empty answerback, Ghostty's default
//! colors, the terminfo name xterm-ghostty), and what programs make it do (its effect callbacks) as transcript lines; this crate's events as the same
//! lines. Progress reports and program status reports are state here (the latest report; a record per id), kept to
//! compare with this crate's meta.

use dispatch_protocol_term::{Colors, Event, Step};
use std::ffi::c_void;

unsafe extern "C" {
    fn ghostty_terminal_set(terminal: *mut c_void, option: i32, value: *const c_void) -> i32;
    fn ghostty_terminal_get(terminal: *mut c_void, data: i32, out: *mut c_void) -> i32;
}

/// What one libghostty-vt terminal wrote back and made happen.
#[derive(Default)]
pub struct Effects {
    pub replies: Vec<u8>,
    pub lines: Vec<String>,
    /// The latest progress report (state, value; none after a removal).
    pub progress: Option<(i32, i8)>,
    /// Program status records by id: state, kind, progress, app, title, message.
    pub status: Vec<(String, (i32, i32, i8, String, String, String))>,
}

#[repr(C)]
struct Text {
    ptr: *const u8,
    len: usize,
}

impl Text {
    fn get(&self) -> String {
        // SAFETY: a borrowed string the callback's arguments hold.
        if self.len == 0 { String::new() } else { String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(self.ptr, self.len) }).into_owned() }
    }

    fn of(text: &'static str) -> Text {
        Text { ptr: text.as_ptr(), len: text.len() }
    }
}

#[repr(C)]
struct Notification {
    size: usize,
    title: Text,
    body: Text,
}

#[repr(C)]
struct Progress {
    size: usize,
    state: i32,
    progress: i8,
}

#[repr(C)]
struct Status {
    size: usize,
    state: i32,
    kind: i32,
    progress: i8,
    id: Text,
    app: Text,
    title: Text,
    message: Text,
}

#[repr(C)]
struct Prompt {
    size: usize,
    kind: i32,
    prompt: i32,
    has_exit_code: bool,
    exit_code: i32,
    command: Text,
    error: Text,
}

#[repr(C)]
struct Content {
    mime: Text,
    data: Text,
}

#[repr(C)]
struct Write {
    size: usize,
    location: i32,
    contents: *const Content,
    count: usize,
    name: Text,
    granted: bool,
    can_remember: bool,
    ctx: *const c_void,
    reply: unsafe extern "C" fn(*const Write, *const WriteReply),
}

#[repr(C)]
struct WriteReply {
    size: usize,
    result: i32,
    remember: bool,
}

#[repr(C)]
struct Read {
    size: usize,
    location: i32,
    mimes: *const Text,
    count: usize,
    list: bool,
    name: Text,
    granted: bool,
    can_remember: bool,
    ctx: *const c_void,
    reply: *const c_void,
}

#[repr(C)]
struct Attributes {
    level: u16,
    features: [u16; 64],
    count: usize,
    device: u16,
    firmware: u16,
    cartridge: u16,
    unit: u32,
}

#[repr(C)]
struct Size {
    rows: u16,
    cols: u16,
    width: u32,
    height: u32,
}

/// SAFETY (all callbacks): `userdata` is the `Effects` `install` gave this terminal; the other arguments as terminal.h
/// describes them, borrowed for the call.
unsafe fn effects<'a>(userdata: *mut c_void) -> &'a mut Effects {
    unsafe { &mut *userdata.cast::<Effects>() }
}

unsafe extern "C" fn write(_terminal: *mut c_void, userdata: *mut c_void, data: *const u8, len: usize) {
    unsafe { effects(userdata).replies.extend_from_slice(std::slice::from_raw_parts(data, len)) };
}

unsafe extern "C" fn bell(_terminal: *mut c_void, userdata: *mut c_void) {
    unsafe { effects(userdata).lines.push("bell".into()) };
}

unsafe extern "C" fn notify(_terminal: *mut c_void, userdata: *mut c_void, notification: *const Notification) {
    unsafe { effects(userdata).lines.push(format!("notify {:?} {:?}", (*notification).title.get(), (*notification).body.get())) };
}

unsafe extern "C" fn progress(_terminal: *mut c_void, userdata: *mut c_void, report: *const Progress) {
    unsafe { effects(userdata).progress = ((*report).state != 0).then(|| ((*report).state, (*report).progress)) };
}

unsafe extern "C" fn status(_terminal: *mut c_void, userdata: *mut c_void, report: *const Status) {
    let (effects, report) = unsafe { (effects(userdata), &*report) };
    let id = report.id.get();
    // The records as libghostty-vt tells its embedders to keep them: a clear removes its record and those beneath it
    // (every one without an id), a report replaces its record (the longest unchanged go past 256).
    if report.state == 5 {
        let beneath = |each: &String| id.is_empty() || *each == id || each.strip_prefix(id.as_str()).is_some_and(|rest| rest.starts_with('/'));
        effects.status.retain(|(each, _)| !beneath(each));
    } else {
        effects.status.retain(|(each, _)| *each != id);
        if effects.status.len() >= 256 {
            effects.status.remove(0);
        }
        effects.status.push((id, (report.state, report.kind, report.progress, report.app.get(), report.title.get(), report.message.get())));
    }
}

unsafe extern "C" fn prompt(_terminal: *mut c_void, userdata: *mut c_void, event: *const Prompt) {
    let (effects, event) = unsafe { (effects(userdata), &*event) };
    // A new prompt ends working and blocked records (libghostty-vt's rule for its embedders).
    if event.kind == 1 {
        effects.status.retain(|(_, record)| !matches!(record.0, 1 | 3));
    }
    effects.lines.push(match event.kind {
        1 => format!("step prompt {}", event.prompt),
        2 => "step input".into(),
        3 => format!("step output {:?}", event.command.get()),
        _ => format!("step end {} {:?}", if event.has_exit_code { event.exit_code.to_string() } else { "-".into() }, event.error.get()),
    });
}

unsafe extern "C" fn resize(_terminal: *mut c_void, userdata: *mut c_void, request: *const u8) {
    // The request: a tag (4 bytes), then (aligned to 8) rows and columns as u16.
    let (rows, cols) = unsafe { (request.add(8).cast::<u16>().read_unaligned(), request.add(10).cast::<u16>().read_unaligned()) };
    unsafe { effects(userdata).lines.push(format!("resize {rows} {cols}")) };
}

/// A clipboard's location as a letter (OSC 52's).
fn location(location: i32) -> char {
    ['c', 's', 'p'].get(location as usize).copied().unwrap_or('?')
}

unsafe extern "C" fn copy(_terminal: *mut c_void, userdata: *mut c_void, write: *const Write) {
    let (effects, write) = unsafe { (effects(userdata), &*write) };
    let contents = unsafe { std::slice::from_raw_parts(write.contents, write.count) };
    let data: Vec<String> = contents.iter().map(|content| format!("{}={:?}", content.mime.get(), content.data.get())).collect();
    effects.lines.push(format!("copy {} {}", location(write.location), data.join(" ")));
    let reply = WriteReply { size: size_of::<WriteReply>(), result: 0, remember: false };
    unsafe { (write.reply)(write, &reply) };
}

unsafe extern "C" fn paste(_terminal: *mut c_void, userdata: *mut c_void, read: *const Read) {
    let (effects, read) = unsafe { (effects(userdata), &*read) };
    let mimes: Vec<String> = unsafe { std::slice::from_raw_parts(read.mimes, read.count) }.iter().map(Text::get).collect();
    // Answered with nothing: the viewer answers reads later, as input (the reply this makes is not compared).
    effects.lines.push(format!("paste {} {} {}", location(read.location), u8::from(read.list), mimes.join(" ")));
}

unsafe extern "C" fn attributes(_terminal: *mut c_void, _userdata: *mut c_void, out: *mut Attributes) -> bool {
    let mut features = [0; 64];
    (features[0], features[1]) = (22, 52);
    unsafe { *out = Attributes { level: 62, features, count: 2, device: 1, firmware: 10, cartridge: 0, unit: 0 } };
    true
}

unsafe extern "C" fn xtversion(_terminal: *mut c_void, _userdata: *mut c_void) -> Text {
    Text::of("ghostty")
}

unsafe extern "C" fn enquiry(_terminal: *mut c_void, _userdata: *mut c_void) -> Text {
    Text::of("")
}

unsafe extern "C" fn scheme(_terminal: *mut c_void, _userdata: *mut c_void, out: *mut i32) -> bool {
    unsafe { *out = 1 };
    true
}

unsafe extern "C" fn size(terminal: *mut c_void, _userdata: *mut c_void, out: *mut Size) -> bool {
    let (mut cols, mut rows) = (0u16, 0u16);
    unsafe {
        ghostty_terminal_get(terminal, 1, (&mut cols as *mut u16).cast());
        ghostty_terminal_get(terminal, 2, (&mut rows as *mut u16).cast());
        *out = Size { rows, cols, width: 10, height: 20 };
    }
    true
}

/// `effects` receives what `terminal` writes back and does; colors as this crate's `Colors::default()`.
pub fn install(terminal: *mut c_void, effects: *mut Effects) {
    let colors = Colors::default();
    let rgb = |(r, g, b): (u8, u8, u8)| [r, g, b];
    let (foreground, background) = (rgb(colors.foreground), rgb(colors.background));
    let palette: Vec<[u8; 3]> = colors.palette.iter().map(|color| rgb(*color)).collect();
    // SAFETY: options as terminal.h declares them; `effects` outlives the terminal (the caller's box).
    unsafe {
        let set = |option: i32, value: *const c_void| assert_eq!(ghostty_terminal_set(terminal, option, value), 0, "option {option}");
        set(0, effects.cast());
        for (option, function) in [
            (1, write as *const c_void), (2, bell as *const c_void), (3, enquiry as *const c_void), (4, xtversion as *const c_void),
            (6, size as *const c_void), (7, scheme as *const c_void), (8, attributes as *const c_void), (26, copy as *const c_void),
            (29, notify as *const c_void), (30, progress as *const c_void), (38, paste as *const c_void),
            (42, prompt as *const c_void), (46, status as *const c_void), (47, resize as *const c_void),
        ] {
            set(option, function);
        }
        let name = Text::of("xterm-ghostty");
        set(37, (&name as *const Text).cast());
        set(11, foreground.as_ptr().cast());
        set(12, background.as_ptr().cast());
        set(14, palette.as_ptr().cast());
    }
}

/// The replies compared: those the app's side gives the same way (not DA3: the app answers none; not answers to
/// clipboard reads: the viewer answers those later, as input), and a kitty image refused for its content taken as
/// this crate takes it (it does not look inside images: README, Kitty graphics), its refusal read as OK.
pub fn replies(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for refusal in [&b";EINVAL: invalid data\x1b\\"[..], b";EINVAL: decompression failed\x1b\\"] {
        while let Some(at) = out.windows(refusal.len()).position(|window| window == refusal) {
            out.splice(at..at + refusal.len(), b";OK\x1b\\".iter().copied());
        }
    }
    for start in [&b"\x1bP!|"[..], b"\x1b]52;", b"\x1b]5522;type=read"] {
        while let Some(at) = out.windows(start.len()).position(|window| window == start) {
            let end = out[at + 1..].windows(2).position(|window| window == b"\x1b\\").map(|end| at + 1 + end + 2)
                .or_else(|| out[at..].iter().position(|byte| *byte == 0x07).map(|end| at + end + 1)).unwrap_or(out.len());
            out.drain(at..end);
        }
    }
    out
}

/// This crate's events as the lines libghostty-vt's effects give (blobs from `term`).
pub fn lines(events: &[Event], term: &dispatch_protocol_term::Term) -> Vec<String> {
    events.iter().map(|event| match event {
        Event::Bell => "bell".into(),
        Event::Notify { title, body } => format!("notify {title:?} {body:?}"),
        Event::Copy { location, contents } => {
            let data: Vec<String> = contents.iter().map(|content| format!("{}={:?}", content.mime, String::from_utf8_lossy(&term.blob(&content.hash).unwrap()))).collect();
            format!("copy {} {}", *location as char, data.join(" "))
        }
        Event::Paste(paste) => format!("paste {} {} {}", paste.location as char, u8::from(paste.list), paste.mimes.join(" ")),
        Event::Step(Step::Prompt(kind)) => format!("step prompt {kind}"),
        Event::Step(Step::Input) => "step input".into(),
        Event::Step(Step::Output(line)) => format!("step output {line:?}"),
        Event::Step(Step::End(code, error)) => format!("step end {} {error:?}", code.map_or("-".into(), |code| code.to_string())),
        Event::Resize { rows, cols } => format!("resize {rows} {cols}"),
    }).collect()
}


/// This crate's progress and status records in the form `Effects` keeps libghostty-vt's.
#[allow(clippy::type_complexity)]
pub fn mine(status: &dispatch_protocol_term::Status) -> (Option<(i32, i8)>, Vec<(String, (i32, i32, i8, String, String, String))>) {
    use dispatch_protocol_term::Progress;
    let percent = |value: Option<u8>| value.map_or(-1, |value| value as i8);
    let progress = status.progress.map(|progress| match progress {
        Progress::Set(value) => (1, percent(value)),
        Progress::Error(value) => (2, percent(value)),
        Progress::Indeterminate => (3, -1),
        Progress::Pause(value) => (4, percent(value)),
    });
    let records = status.records.iter().map(|record| {
        let kind = record.need.map_or(0, |need| need as i32 + 1);
        (record.id.clone(), (record.activity as i32, kind, percent(record.progress), record.app.clone(), record.title.clone(), record.message.clone()))
    }).collect();
    (progress, records)
}
