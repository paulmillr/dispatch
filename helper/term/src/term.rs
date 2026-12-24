//! The terminal: its configuration, its state (both buffers, cursor, modes, scroll region, tab stops, charsets, meta,
//! logs, versions) and the calls that feed it. What each sequence does is control.rs.

use crate::cell::Attr;
use crate::graphics::Graphics;
use crate::hash::Hash;
use crate::input::{Modes, MouseEvents, MouseFormat};
use crate::kitty::Reader;
use crate::notes::{Note, Notes};
use crate::parse::Parser;
use crate::scrollback::Scrollback;
use crate::sync::{Click, Display, Event, Log, Meta, Pointer, Row, Shape, Status};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Colors as the receiver's terminal shows them (OSC 4/10/11/12 queries answer with these unless a program changed them).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Colors {
    pub foreground: (u8, u8, u8),
    pub background: (u8, u8, u8),
    pub cursor: Option<(u8, u8, u8)>,
    pub palette: [(u8, u8, u8); 256],
}

impl Default for Colors {
    /// Ghostty's defaults: its 16 named colors, the 6x6x6 cube, 24 grays.
    fn default() -> Colors {
        const NAMED: [u32; 16] = [
            0x1d1f21, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xc5c8c6, 0x666666, 0xd54e53, 0xb9ca4a, 0xe7c547,
            0x7aa6da, 0xc397d8, 0x70c0b1, 0xeaeaea,
        ];
        let rgb = |value: u32| ((value >> 16) as u8, (value >> 8) as u8, value as u8);
        let cube = |n: usize| if n == 0 { 0 } else { (n * 40 + 55) as u8 };
        let palette = std::array::from_fn(|index| match index {
            0..16 => rgb(NAMED[index]),
            16..232 => (cube((index - 16) / 36), cube((index - 16) / 6 % 6), cube((index - 16) % 6)),
            _ => ((index - 232) as u8 * 10 + 8, (index - 232) as u8 * 10 + 8, (index - 232) as u8 * 10 + 8),
        });
        Colors { foreground: (0xff, 0xff, 0xff), background: (0x28, 0x2c, 0x34), cursor: None, palette }
    }
}

/// Where terminals differ, the behavior to follow (Ghostty's by default). A client of a stock mosh server needs
/// `MOSH` to match the server's screen model (helper/protocol/ssp/spec.md 8.6).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Profile {
    /// Grapheme clustering (mode 2027) on at start and after a reset; off: every code point has its own width.
    pub clusters: bool,
    /// The column after a printed cell runs past the last one, as a stock mosh server's frame generator counts it
    /// (helper/protocol/ssp/spec.md 8.6, traps 1 and 4): it is the cell's start column plus its width (a wide character on the
    /// last column with no wrap pending stays there, shown clipped to one cell, and counts two past it); each BS steps
    /// that column back, the cursor showing on the last column until it is inside again; any other horizontal move
    /// sets the column again. For host bytes from a stock mosh server only: program output is never read this way.
    pub overflow: bool,
    /// Widths as a C library's wcwidth gives them (`unicode::width`), and with clustering off every zero-width code
    /// point joins the cell before it (Ghostty drops a variation selector after a character it does not vary): a stock
    /// mosh server's model (helper/protocol/ssp/spec.md 8.6.2, 8.6.3).
    pub wcwidth: bool,
}

impl Profile {
    /// Program output (Ghostty's behavior).
    pub const GHOSTTY: Profile = Profile { clusters: true, overflow: false, wcwidth: false };
    /// Host bytes from a stock mosh server (the client role).
    pub const MOSH: Profile = Profile { clusters: false, overflow: true, wcwidth: true };
    /// Program output on a server whose viewer is a stock mosh client (the server role), as a stock server's terminal
    /// reads it: every code point kept, in a cell of its own or joined to the one before.
    pub const MOSH_SERVER: Profile = Profile { clusters: false, overflow: false, wcwidth: true };
}

/// What programs' queries are answered with: a terminal advertises only what the viewer it serves can deliver.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Answers {
    /// DA1's reply.
    pub primary: &'static str,
    /// DA2's reply.
    pub secondary: &'static str,
    /// Answers past DA1, DA2, DSR 5 and the cursor position: DECID, XTVERSION, DECRQM, DECRQSS, kitty keyboard flags,
    /// the color scheme (DSR 996), size reports (CSI t, mode 2048), colors (OSC 4, 10 to 12; only those known).
    pub extended: bool,
}

impl Answers {
    /// Ghostty's (the app shows everything it answers).
    pub const GHOSTTY: Answers = Answers { primary: "\x1b[?62;22;52c", secondary: "\x1b[>1;10;0c", extended: true };
    /// A stock mosh server's set (helper/protocol/ssp/spec.md 8.7: its emulator answers DA1, DA2, DSR 5 and DSR 6 only): what a
    /// stock client can follow. DA1 claims a VT220 with no extensions.
    pub const MOSH: Answers = Answers { primary: "\x1b[?62c", secondary: "\x1b[>1;10;0c", extended: false };
}

#[derive(Clone, Debug)]
pub struct Config {
    pub cols: u16,
    pub rows: u16,
    /// Bytes the scrollback (rows above the primary screen) may take, its rows encoded as the wire carries them (0: none
    /// kept). The app's terminal keeps 50 MB of Ghostty's pages; this holds several times the rows in as many bytes.
    pub scrollback: usize,
    /// Rows of scrollback besides the screen; none keeps the byte limit alone.
    pub scrollback_lines: Option<usize>,
    /// Events kept (oldest dropped first).
    pub events: usize,
    /// A cell in pixels (size reports).
    pub cell: (u16, u16),
    /// The viewer's colors (color queries are answered with them), as the app gives them (`Term::set_colors`); none:
    /// not known, color queries go unanswered.
    pub colors: Option<Colors>,
    pub answers: Answers,
    /// The XTVERSION reply's text (Ghostty: "ghostty VERSION").
    pub xtversion: String,
    /// The ENQ reply.
    pub answerback: Vec<u8>,
    pub profile: Profile,
    /// The terminfo entry XTGETTCAP names (`TN`; empty: not answered).
    pub terminfo: String,
    /// The viewer's color scheme is dark (DSR 996 and mode 2031 reports), the viewer shows the terminal (DSR 998 and
    /// mode 2033 reports): `Term::set_scheme`, `Term::set_visible` change them.
    pub dark: bool,
    pub visible: bool,
    /// Kitty graphics: each screen buffer's byte quota (format pixels or original bytes when larger;
    /// opaque PNG conservatively RGBA); 0: off, the graphics protocol is ignored.
    pub images: usize,
    /// A shell redraws its prompt after a resize unless it says otherwise (OSC 133 A's `redraw`), so a resize clears
    /// the prompt for it: the app's terminal and Ghostty's app assume so; libghostty-vt does not (its embedders may run
    /// shells without Ghostty's shell integration).
    pub redraw: bool,
    /// CSI 21 t may report the title (Ghostty's embedder default is off).
    pub title_report: bool,
    /// DECRQCRA enabled with these default XTCHECKSUM bits (0 positive, 1 no attributes, 2 no trimming,
    /// 3 count undrawn cells, 4 full codepoints); None, the default, disables checksum replies.
    pub checksum: Option<u8>,
}

impl Config {
    /// The app's image storage limit when kitty graphics are on (ImageStorage.defaultTotalLimit).
    pub const IMAGES: usize = 64 << 20;
}

impl Default for Config {
    fn default() -> Config {
        Config {
            cols: 80,
            rows: 24,
            scrollback: 50_000_000,
            scrollback_lines: None,
            events: 256,
            cell: (10, 20),
            colors: None,
            answers: Answers::GHOSTTY,
            xtversion: "ghostty".into(),
            answerback: Vec::new(),
            profile: Profile::GHOSTTY,
            terminfo: "xterm-ghostty".into(),
            dark: true,
            visible: true,
            images: 0,
            redraw: true,
            title_report: false,
            checksum: None,
        }
    }
}

/// Ghostty's modes (modes.zig, in its order): the value, ANSI (not DEC private), on by default (the app's defaults:
/// grapheme clustering and cursor blinking on).
pub(crate) const MODES: [(u16, bool, bool); 43] = [
    (2, true, false), (4, true, false), (12, true, true), (20, true, false), (1, false, false), (3, false, false),
    (4, false, false), (5, false, false), (6, false, false), (7, false, true), (8, false, false), (9, false, false),
    (12, false, true), (25, false, true), (40, false, false), (45, false, false), (47, false, false), (66, false, false),
    (67, false, false), (69, false, false), (1000, false, false), (1002, false, false), (1003, false, false),
    (1004, false, false), (1005, false, false), (1006, false, false), (1007, false, true), (1015, false, false),
    (1016, false, false), (1035, false, true), (1036, false, true), (1039, false, false), (1045, false, false),
    (1047, false, false), (1048, false, false), (1049, false, false), (2004, false, false), (2026, false, false),
    (2027, false, true), (2031, false, false), (2033, false, false), (2048, false, false), (5522, false, false),
];

/// Where a mode is in MODES (its bit in `Term::modes`), found when compiling.
const fn index(value: u16, ansi: bool) -> usize {
    let mut at = 0;
    while at < MODES.len() {
        if MODES[at].0 == value && MODES[at].1 == ansi {
            return at;
        }
        at += 1;
    }
    panic!("not a mode")
}

/// Each DEC private mode's place in MODES by its value (`u8::MAX`: not one), up to the largest but one (5522: `find`).
const DEC: [u8; 2049] = {
    let mut out = [u8::MAX; 2049];
    let mut at = 0;
    while at < MODES.len() {
        if !MODES[at].1 && (MODES[at].0 as usize) < out.len() {
            out[MODES[at].0 as usize] = at as u8;
        }
        at += 1;
    }
    out
};

/// Where a mode is in MODES, if it is one.
pub(crate) fn find(value: u16, ansi: bool) -> Option<usize> {
    match DEC.get(usize::from(value)) {
        Some(at) if !ansi => (*at != u8::MAX).then_some(usize::from(*at)),
        _ => MODES.iter().position(|(each, kind, _)| *each == value && *kind == ansi),
    }
}

/// The modes used here, as their bits.
pub(crate) mod mode {
    use super::index;
    pub const INSERT: usize = index(4, true);
    pub const CURSOR_KEYS: usize = index(1, false);
    pub const REVERSE: usize = index(5, false);
    pub const ORIGIN: usize = index(6, false);
    pub const WRAP: usize = index(7, false);
    pub const BLINK: usize = index(12, false);
    pub const VISIBLE: usize = index(25, false);
    pub const KEYPAD: usize = index(66, false);
    pub const BACKARROW: usize = index(67, false);
    pub const FOCUS: usize = index(1004, false);
    pub const ALT_ESC: usize = index(1036, false);
    pub const PASTE: usize = index(2004, false);
    pub const SYNC: usize = index(2026, false);
    pub const CLUSTER: usize = index(2027, false);
    pub const SIZE_REPORTS: usize = index(2048, false);
    pub const LINEFEED: usize = index(20, true);
    pub const ALTERNATE_SCROLL: usize = index(1007, false);
    pub const PASTE_EVENTS: usize = index(5522, false);
    pub const NUMLOCK: usize = index(1035, false);
    pub const REVERSE_WRAP: usize = index(45, false);
    pub const REVERSE_WRAP_EXTENDED: usize = index(1045, false);
    pub const MARGINS: usize = index(69, false);
    pub const SCHEME: usize = index(2031, false);
    pub const VISIBILITY: usize = index(2033, false);
}

/// G0..G3 designations, which one is in GL, and a single shift for the next character.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Charsets {
    pub sets: [u8; 4],
    pub gl: usize,
    pub single: Option<usize>,
}

/// The cursor: place, pending wrap (the last column was written), the pen (attributes for what is written next).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct Cursor {
    pub x: usize,
    pub y: usize,
    pub pending: bool,
    /// How far past the last column the column runs (`Profile::overflow`; else 0).
    pub over: u8,
    /// The pen (its semantic content and protection are flags of its style).
    pub pen: Attr,
    /// The input the pen marks ends with the line (OSC 133 I: Ghostty's semantic_content_clear_eol).
    pub eol: bool,
}

/// DECSC's record.
#[derive(Clone, Debug, Default)]
pub(crate) struct Saved {
    pub cursor: Cursor,
    pub origin: bool,
    pub charsets: Charsets,
}

/// A screen buffer: its rows (top to bottom), DECSC's record, the kitty keyboard flag stack, the version its rows last
/// moved (scrolled, inserted, deleted) or its placements last went, its kitty graphics, how a click in its prompt moves
/// the shell's cursor.
#[derive(Clone)]
pub(crate) struct Buffer {
    pub rows: VecDeque<Row>,
    pub saved: Option<Saved>,
    pub kitty: ([u8; 8], usize),
    pub moved: u64,
    pub graphics: Box<Graphics>,
    pub click: Click,
    /// The protection mode used last (Ghostty's protected_mode): with ISO's, erases skip protected cells.
    pub protection: Protection,
}

/// How cells are protected (DECSCA: DEC, SPA: ISO; Ghostty keeps the last one used, until DECSTR).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Protection {
    #[default]
    Off,
    Iso,
    Dec,
}

/// What a shell redraws of its prompt after a resize (OSC 133 A's `redraw`; Ghostty's shell_redraws_prompt): all of
/// it (the default), nothing, its last line; what it redraws is cleared for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Redraw {
    All,
    None,
    Last,
}

#[derive(Clone)]
pub struct Term {
    pub(crate) parser: Parser,
    pub(crate) config: Config,
    pub(crate) cols: usize,
    pub(crate) rows: usize,
    pub(crate) buffers: [Buffer; 2],
    pub(crate) alt: bool,
    pub(crate) cursor: Cursor,
    /// The inactive screen's live cursor, independent of its DECSC record.
    pub(crate) other: Cursor,
    pub(crate) charsets: Charsets,
    /// The scroll region: rows `top..=bottom`, columns `left..=right` (left and right margins with mode 69).
    pub(crate) top: usize,
    pub(crate) bottom: usize,
    pub(crate) left: usize,
    pub(crate) right: usize,
    pub(crate) tabs: Vec<bool>,
    /// MODES as bits, and XTSAVE's copy.
    pub(crate) modes: u64,
    pub(crate) saved_modes: u64,
    synchronized_output_begins: u64,
    pub(crate) mouse: MouseEvents,
    pub(crate) mouse_format: MouseFormat,
    pub(crate) modify_other_keys: bool,
    /// XTSHIFTESCAPE: the program takes shift with clicks.
    pub(crate) shift: bool,
    pub(crate) shape: Shape,
    pub(crate) pointer: Pointer,
    pub(crate) redraw: Redraw,
    /// The status line is active (DECSASD): printing goes aside (nowhere).
    pub(crate) aside: bool,
    /// The current XTCHECKSUM variant, restored by RIS/DECSTR.
    pub(crate) checksum: u8,
    /// The last character printed (REP).
    pub(crate) previous: Option<u32>,
    /// The `attr` the pen got when last printed with (`Line::intern`'s first try).
    pub(crate) hint: u16,
    pub(crate) meta: Meta,
    pub(crate) meta_version: u64,
    /// What the program announces as it reads (notes.rs), and the status published (`feed`, `note`).
    pub(crate) notes: Notes,
    pub(crate) status: Status,
    pub(crate) status_version: u64,
    pub(crate) scrollback: Scrollback,
    pub(crate) events: Log<Event>,
    pub(crate) version: u64,
    pub(crate) dirty: bool,
    pub(crate) ids: u64,
    pub(crate) shown: Display,
    pub(crate) reply: Vec<u8>,
    /// A kitty graphics command being read (an APC string); blobs (images' and clipboards' bytes) by their hash; the
    /// program's drop target (OSC 72).
    pub(crate) apc: Option<Box<Reader>>,
    pub(crate) blobs: HashMap<Hash, Arc<[u8]>>,
    pub(crate) dnd: Option<Box<crate::dnd::Dnd>>,
}

impl Term {
    pub fn new(config: Config) -> Term {
        let (cols, rows) = crate::grid(config.cols, config.rows);
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        let buffer = || Buffer { rows: VecDeque::new(), saved: None, kitty: ([0; 8], 0), moved: 0, graphics: Box::default(), click: Click::None, protection: Protection::Off };
        let mut term = Term {
            parser: Parser::new(),
            cols,
            rows,
            buffers: [buffer(), buffer()],
            alt: false,
            cursor: Cursor::default(),
            other: Cursor::default(),
            charsets: Charsets::default(),
            top: 0,
            bottom: rows - 1,
            left: 0,
            right: cols - 1,
            tabs: Vec::new(),
            modes: 0,
            saved_modes: 0,
            synchronized_output_begins: 0,
            mouse: MouseEvents::None,
            mouse_format: MouseFormat::X10,
            modify_other_keys: false,
            shift: false,
            shape: Shape::Block,
            pointer: Pointer::Text,
            redraw: Redraw::All,
            aside: false,
            checksum: 0,
            previous: None,
            hint: 0,
            meta: Meta::default(),
            meta_version: 0,
            notes: Notes { extended: config.answers.extended, ..Notes::default() },
            status: Status::default(),
            status_version: 0,
            scrollback: {
                let mut history = Scrollback::new(config.scrollback, rows);
                history.set_limits(config.scrollback, config.scrollback_lines);
                history
            },
            events: Log::new(config.events),
            version: 0,
            dirty: false,
            ids: 0,
            shown: Display::default(),
            reply: Vec::new(),
            apc: None,
            blobs: HashMap::new(),
            dnd: None,
            config,
        };
        // Version 1 is the new terminal: every unit of it is stamped (a replica at 0 holds nothing).
        term.reset();
        term.meta_version = term.next();
        term.status_version = term.meta_version;
        term.commit();
        term
    }

    /// The program's output: the state takes it in (any cut between two calls means the same); returns the replies to
    /// write to the program.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.run(bytes, true)
    }

    /// The program's output for the screen and the meta only (any cut means the same, as with `feed`): what it
    /// announces is not logged and its status not set; they come from a `Scanner` reading its output (`note`).
    pub fn draw(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.run(bytes, false)
    }

    fn run(&mut self, bytes: &[u8], publish: bool) -> Vec<u8> {
        let mut parser = std::mem::replace(&mut self.parser, Parser::new());
        parser.feed(bytes, self);
        self.parser = parser;
        // Most calls announce nothing.
        if !self.notes.out.is_empty() || self.notes.changed {
            if publish {
                self.publish();
            } else {
                self.notes.take();
            }
        }
        self.commit();
        std::mem::take(&mut self.reply)
    }

    /// A note (a `Scanner`'s): an event appended to the log at the next position (with its blobs), the status set.
    pub fn note(&mut self, note: Note) {
        self.record(note);
        self.commit();
    }

    /// What the notes announced, logged and set.
    pub(crate) fn publish(&mut self) {
        for note in self.notes.take() {
            self.record(note);
        }
    }

    fn record(&mut self, note: Note) {
        match note {
            Note::Event(event, blobs) => {
                if event == Event::Bell {
                    (self.status.bell, self.status_version) = (self.status.bell + 1, self.next());
                }
                for (hash, bytes) in blobs {
                    self.blobs.entry(hash).or_insert(bytes);
                }
                let next = self.next();
                if let Some(Event::Copy { .. }) = self.events.push(next, event) {
                    self.keep_blobs();
                }
            }
            // The program reports progress and records; whether it reads a password is the host's, the bells are
            // counted here (a reset does not clear them: a visit does).
            Note::Status(status) => self.restatus(Status { password_input: self.status.password_input, bell: self.status.bell, ..status }),
        }
    }

    /// Whether the pane's program reads a password (the host reads the pty's settings: canonical mode, echo off).
    pub fn set_password_input(&mut self, on: bool) {
        self.restatus(Status { password_input: on, ..self.status.clone() });
        self.commit();
    }

    /// A viewer visited the pane (the host's to tell, for any viewer): the bells rung are seen, their count goes to 0.
    pub fn visit(&mut self) {
        if self.status.bell > 0 {
            (self.status.bell, self.status_version) = (0, self.next());
        }
        self.commit();
    }

    /// The status, a new version of it when it changed.
    fn restatus(&mut self, status: Status) {
        if status != self.status {
            (self.status, self.status_version) = (status, self.next());
        }
    }

    /// The viewer's colors (default foreground, background, cursor, palette): color queries are answered with them.
    pub fn set_colors(&mut self, colors: Colors) {
        self.config.colors = Some(colors);
    }

    /// The viewer permits screen checksum reports; changing permission leaves the program's XTCHECKSUM flags alone.
    pub fn set_checksum_reports(&mut self, enabled: bool) {
        self.config.checksum = enabled.then_some(0);
    }

    /// The viewer's color scheme changed: a report for a program that asked for them (mode 2031).
    pub fn set_scheme(&mut self, dark: bool) -> Vec<u8> {
        if std::mem::replace(&mut self.config.dark, dark) != dark && self.get(mode::SCHEME) && self.config.answers.extended {
            self.respond(if dark { "\x1b[?997;1n" } else { "\x1b[?997;2n" });
        }
        std::mem::take(&mut self.reply)
    }

    /// The viewer shows the terminal or stopped: a report for a program that asked for them (mode 2033).
    pub fn set_visible(&mut self, visible: bool) -> Vec<u8> {
        if std::mem::replace(&mut self.config.visible, visible) != visible && self.get(mode::VISIBILITY) && self.config.answers.extended {
            self.visibility();
        }
        std::mem::take(&mut self.reply)
    }

    /// Kitty graphics on (`limit`: the bytes of images each screen buffer may hold, as `Config::images`) or off (0): the
    /// host's, for a pane whether any of its viewers takes images. Off, APC G strings are skipped as unknown ones are
    /// (nothing decoded, read, kept or answered) and the images held go.
    pub fn set_images(&mut self, limit: usize) {
        self.config.images = limit;
        if limit == 0 {
            self.apc = None;
            for buffer in 0..2 {
                let graphics = std::mem::take(&mut self.buffers[buffer].graphics);
                if !graphics.images.is_empty() || !graphics.placements.is_empty() || graphics.loading.is_some() {
                    let next = self.next();
                    self.buffers[buffer].moved = next;
                }
            }
            self.keep_blobs();
        } else {
            for buffer in &mut self.buffers {
                let graphics = &mut buffer.graphics;
                if graphics.total > limit {
                    assert!(graphics.evict(graphics.total - limit, 0), "image quota cannot be satisfied by evicting held images");
                }
            }
            self.settle();
        }
        self.commit();
    }

    /// A cell's size in pixels changed (size reports give it, images' cells follow it).
    pub fn set_cell(&mut self, width: u16, height: u16) {
        self.config.cell = (width, height);
        self.commit();
    }

    /// Effective history limits, included in the view's hashed state even with no retained rows.
    pub fn scrollback_limits(&self) -> (usize, Option<usize>) {
        (self.config.scrollback, self.config.scrollback_lines)
    }

    /// Changing limits drops whole oldest blocks to fit; receivers invalidate their history copy and download it again.
    pub fn set_scrollback_limits(&mut self, bytes: usize, lines: Option<usize>) {
        if self.scrollback_limits() == (bytes, lines) { return; }
        (self.config.scrollback, self.config.scrollback_lines) = (bytes, lines);
        self.scrollback.set_limits(bytes, lines);
        self.dropped();
        self.next();
        self.commit();
    }

    /// A blob: an image's bytes as the program sent them (base64 decoded), a clipboard's, by the hash placements and
    /// events name them with: what a protocol carries to a receiver (apart from the units), shared while it does even if
    /// the terminal drops them.
    pub fn blob(&self, hash: &Hash) -> Option<Arc<[u8]>> {
        self.blobs.get(hash).cloned()
    }

    /// An image's bytes (`blob`) while an image of either screen buffer is them: never a clipboard's.
    pub fn image(&self, hash: &Hash) -> Option<Arc<[u8]>> {
        self.buffers.iter().any(|buffer| buffer.graphics.images.values().any(|held| held.image.hash == *hash)).then(|| self.blob(hash)).flatten()
    }

    /// Blobs no image of either screen and no event in the log names go.
    pub(crate) fn keep_blobs(&mut self) {
        let (buffers, events) = (&self.buffers, &self.events);
        let named = |hash: &Hash| {
            buffers.iter().any(|buffer| buffer.graphics.images.values().any(|held| held.image.hash == *hash))
                || events.since(0).any(|(.., event)| matches!(event, Event::Copy { contents, .. } if contents.iter().any(|content| content.hash == *hash)))
        };
        self.blobs.retain(|hash, _| named(hash));
    }

    /// The status: progress and status records the program reported (`feed`) or a scanner's notes set (`note`),
    /// whether it reads a password (`set_password_input`), the bells since the last visit (`visit`).
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The version the state is at: every call that changes it adds one.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The version changes are stamped with now.
    #[inline]
    pub(crate) fn next(&mut self) -> u64 {
        self.dirty = true;
        self.version + 1
    }

    /// Ends a call: the version moves on when anything shown changed.
    pub(crate) fn commit(&mut self) {
        let display = self.display();
        if display != self.shown {
            (self.shown, self.dirty) = (display, true);
        }
        if std::mem::take(&mut self.dirty) {
            self.version += 1;
        }
    }

    #[inline]
    pub(crate) fn get(&self, mode: usize) -> bool {
        self.modes >> mode & 1 != 0
    }

    #[inline]
    pub(crate) fn set(&mut self, mode: usize, on: bool) {
        self.modes = self.modes & !(1 << mode) | u64::from(on) << mode;
        if mode == mode::SYNC && on {
            self.synchronized_output_begins = self.synchronized_output_begins.wrapping_add(1);
        }
    }

    /// A repeated DEC 2026 begin renews the current hold even if the mode was already set.
    pub fn synchronized_output_id(&self) -> Option<u64> {
        self.get(mode::SYNC).then_some(self.synchronized_output_begins)
    }

    /// Release an abandoned update, making the new drawing eligible for publication.
    pub fn expire_synchronized_output(&mut self) {
        self.set(mode::SYNC, false);
        self.commit();
    }

    /// The replicated modes the input encoders and the receiver use.
    pub(crate) fn input_modes(&self) -> Modes {
        let (stack, index) = self.buffers[usize::from(self.alt)].kitty;
        Modes {
            cursor_keys: self.get(mode::CURSOR_KEYS),
            keypad: self.get(mode::KEYPAD),
            backarrow: self.get(mode::BACKARROW),
            alt_esc: self.get(mode::ALT_ESC),
            bracketed_paste: self.get(mode::PASTE),
            focus: self.get(mode::FOCUS),
            mouse: self.mouse,
            mouse_format: self.mouse_format,
            kitty: stack[index],
            modify_other_keys: self.modify_other_keys,
            reverse: self.get(mode::REVERSE),
            sync: self.get(mode::SYNC),
            alternate_scroll: self.get(mode::ALTERNATE_SCROLL),
            shift: self.shift,
            paste_events: self.get(mode::PASTE_EVENTS),
            numlock: self.get(mode::NUMLOCK),
        }
    }

    pub(crate) fn respond(&mut self, text: &str) {
        self.reply.extend_from_slice(text.as_bytes());
    }

}

#[cfg(test)]
#[path = "term.test.rs"]
mod tests;
