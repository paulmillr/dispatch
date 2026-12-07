//! The state as versioned units, and a replica that applies them.
//!
//! A frame (size, cursor, modes, log ranges) references each buffer's layout and the meta by version; a layout lists its
//! rows and its kitty graphics placements as (id, version). `changes(v)` gives the frame and every unit newer than `v`.
//! A replica stores units as they come, in any order, and shows a frame only once it holds every unit the frame
//! references at exactly that version: what it shows is always a state the terminal had, and with every unit of
//! `changes(v)` from a `v` at or before what it shows, it is the terminal's state now. Scrollback rows and events are
//! append-only logs by position, outside frames. The program's status (progress, status records) is a unit of its own,
//! shown on its own as the newest held: never part of what a frame shows, as it may come from bytes the screen has not
//! taken yet (a hidden pane's, `Scanner`); a frame names its version only so that a replica holding the frame holds a
//! status at least that new (what it acknowledges, it has). Images' bytes are outside units too: placements name them by hash
//! (`Term::blob` gives them, `Replica::put` takes them; until they come, a placement shows without them). So are the
//! bytes a clipboard event carries: one content-addressed store for every payload.

use crate::cell::{Line, Semantic};
use crate::graphics::Placement;
use crate::hash::Hash;
use crate::input::Modes;
use crate::term::{Config, Term, mode};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// A row of a buffer: an identity it keeps while it moves, the version its content last changed, the content.
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Row {
    pub id: u64,
    pub version: u64,
    pub line: Line,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Shape {
    #[default]
    Block,
    Underline,
    Bar,
}

/// The mouse pointer's shape over the terminal (OSC 22; Ghostty's `mouse.Shape`, CSS cursor names).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Pointer {
    Default,
    ContextMenu,
    Help,
    Pointer,
    Progress,
    Wait,
    Cell,
    Crosshair,
    #[default]
    Text,
    VerticalText,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    AllScroll,
    ColResize,
    RowResize,
    NResize,
    EResize,
    SResize,
    WResize,
    NeResize,
    NwResize,
    SeResize,
    SwResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ZoomIn,
    ZoomOut,
}

/// Pointer shapes by name (OSC 22, Ghostty's mouse.zig): the CSS names in `Pointer`'s order, then X11 cursor names.
pub(crate) const POINTERS: [(&str, Pointer); 56] = {
    use Pointer as P;
    [
        ("default", P::Default), ("context-menu", P::ContextMenu), ("help", P::Help), ("pointer", P::Pointer),
        ("progress", P::Progress), ("wait", P::Wait), ("cell", P::Cell), ("crosshair", P::Crosshair),
        ("text", P::Text), ("vertical-text", P::VerticalText), ("alias", P::Alias), ("copy", P::Copy),
        ("move", P::Move), ("no-drop", P::NoDrop), ("not-allowed", P::NotAllowed), ("grab", P::Grab),
        ("grabbing", P::Grabbing), ("all-scroll", P::AllScroll), ("col-resize", P::ColResize),
        ("row-resize", P::RowResize), ("n-resize", P::NResize), ("e-resize", P::EResize), ("s-resize", P::SResize),
        ("w-resize", P::WResize), ("ne-resize", P::NeResize), ("nw-resize", P::NwResize), ("se-resize", P::SeResize),
        ("sw-resize", P::SwResize), ("ew-resize", P::EwResize), ("ns-resize", P::NsResize),
        ("nesw-resize", P::NeswResize), ("nwse-resize", P::NwseResize), ("zoom-in", P::ZoomIn),
        ("zoom-out", P::ZoomOut), ("left_ptr", P::Default), ("question_arrow", P::Help), ("hand", P::Pointer),
        ("left_ptr_watch", P::Progress), ("watch", P::Wait), ("cross", P::Crosshair), ("xterm", P::Text),
        ("dnd-link", P::Alias), ("dnd-copy", P::Copy), ("dnd-move", P::Move), ("dnd-no-drop", P::NoDrop),
        ("crossed_circle", P::NotAllowed), ("hand1", P::Grab), ("right_side", P::EResize), ("top_side", P::NResize),
        ("top_right_corner", P::NeResize), ("top_left_corner", P::NwResize), ("bottom_side", P::SResize),
        ("bottom_right_corner", P::SeResize), ("bottom_left_corner", P::SwResize), ("left_side", P::WResize),
        ("fleur", P::AllScroll)
    ]
};

/// How a click in the prompt moves the shell's cursor (OSC 133 A's `cl` and `click_events`): not at all, with arrow
/// keys (within the line, across lines with left/right, with up/down too, with up/down the shell clamps), or as a mouse
/// event the shell takes (at the cell clicked, or relative to the prompt).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Click {
    #[default]
    None,
    Line,
    Multiple,
    Vertical,
    Smart,
    Absolute,
    Relative,
}

/// What a frame shows besides rows: size, which buffer, the cursor, the modes.
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Display {
    pub cols: u16,
    pub rows: u16,
    pub alt: bool,
    pub x: u16,
    pub y: u16,
    pub visible: bool,
    pub shape: Shape,
    pub blink: bool,
    pub modes: Modes,
    /// A cell in pixels (images' cells are counted with it).
    pub cell: (u16, u16),
    pub pointer: Pointer,
    /// What the cursor writes (OSC 133), and how a click in the prompt moves it: with the rows' prompt marks, whether
    /// the cursor is at a prompt (Ghostty's cursorIsAtPrompt) and how to answer a click there.
    pub semantic: Semantic,
    pub click: Click,
}

/// Title, icon name, working directory (the URL the program reported), colors a program changed, its drop target.
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Meta {
    pub title: String,
    pub icon: String,
    pub cwd: String,
    pub palette: Vec<(u8, (u8, u8, u8))>,
    pub foreground: Option<(u8, u8, u8)>,
    pub background: Option<(u8, u8, u8)>,
    pub cursor: Option<(u8, u8, u8)>,
    /// The program takes drops (kitty's drag and drop protocol, OSC 72).
    pub drops: Option<Drops>,
}

impl Meta {
    /// The filesystem path reported by this terminal. Keep `cwd` itself intact, including its URI authority.
    pub fn directory(&self) -> Option<String> {
        if self.cwd.starts_with('/') {
            return (!self.cwd.contains('\0')).then(|| self.cwd.clone());
        }
        let (scheme, address) = self.cwd.split_once("://")?;
        if !matches!(scheme, "file" | "kitty-shell-cwd") { return None; }
        let path = &address[address.find('/')?..];
        let path = path.split(['?', '#']).next()?;
        let mut bytes = path.bytes();
        let mut decoded = Vec::with_capacity(path.len());
        for _ in 0..path.len() {
            let Some(byte) = bytes.next() else { break; };
            let byte = if byte == b'%' {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                ((high << 4) | low) as u8
            } else { byte };
            if byte == 0 { return None; }
            decoded.push(byte);
        }
        String::from_utf8(decoded).ok()
    }
}

/// A program's drop target: the types it takes, and its answer to the drag over it (the operation it would do, the
/// types it wants; none until it answers).
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Drops {
    pub mimes: Vec<String>,
    pub answer: Option<(Operation, Vec<String>)>,
}

/// What a drop does.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Operation {
    None,
    Copy,
    Move,
}

/// What a program reports about itself: its progress (OSC 9;4), its status records (OSC 7501; the longest unchanged
/// first, at most `STATUS`: the oldest go); whether it reads a password, which the host sets (`Term::set_password_input`:
/// from the pty's settings, canonical mode with echo off); the bells it rang since the pane was last visited.
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Status {
    pub progress: Option<Progress>,
    pub records: Vec<Record>,
    pub password_input: bool,
    /// Each BEL adds one (its `Event::Bell` is logged too); a visit, from any viewer, sets it to 0 (`Term::visit`).
    /// As the rest of the status, newest wins: once visited, bells rung before are never shown again.
    pub bell: u64,
}

/// A progress bar (OSC 9;4, ConEmu's; Ghostty shows it): its state, and its percentage (none: the program gave none).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Progress {
    Set(Option<u8>),
    Error(Option<u8>),
    Indeterminate,
    Pause(Option<u8>),
}

/// What a program, or a part of it, is doing (OSC 7501's record), as its last report left it.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct Record {
    /// Empty: the program itself; parts are `/`-separated paths (`deploy/us-east`).
    pub id: String,
    pub activity: Activity,
    /// What a blocked one needs from the user.
    pub need: Option<Need>,
    /// 0 to 100 for a working or blocked one (none: no percentage).
    pub progress: Option<u8>,
    /// A name to group by (empty: its nearest ancestor's), a title and a message for people.
    pub app: String,
    pub title: String,
    pub message: String,
    /// The terminal's report counter when this record was last replaced, including identical replacements.
    pub serial: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Activity {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Need {
    Permission,
    Question,
    Auth,
}

/// Status records kept (libghostty-vt's rule for its embedders: at most 256, at least 64).
pub const STATUS: usize = 256;

/// What happened, not what is: bell, desktop notification (OSC 9, OSC 777), a clipboard written or asked for (OSC 52,
/// OSC 5522), a shell's step through a command (OSC 133), a window size asked for.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub enum Event {
    Bell,
    Notify { title: String, body: String },
    /// A clipboard written (`location`: b'c' the clipboard, b'p' primary, b's' the selection): its contents by type
    /// (none: cleared). The bytes are blobs (`Term::blob`, `Replica::blob`).
    Copy { location: u8, contents: Vec<Content> },
    /// A clipboard asked for: the viewer answers (`answer`), or not.
    Paste(Paste),
    Step(Step),
    /// The program asks for another size, in cells (`CSI 8 ; rows ; cols t`; 0: keep that one).
    Resize { rows: u16, cols: u16 },
}

/// A clipboard's bytes of one MIME type, by their hash and length (a blob).
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct Content {
    pub mime: String,
    pub hash: Hash,
    pub length: u64,
}

/// A program's request to read a clipboard (OSC 52 `?`: text; OSC 5522 read: the types it names, `list` for the list of
/// types there), with how its answer goes back: the request's id, the program's name and password for it (OSC 5522's,
/// `kitty`), its terminator (`bell`).
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct Paste {
    pub location: u8,
    pub mimes: Vec<String>,
    pub list: bool,
    pub kitty: Option<Ask>,
    pub bell: bool,
}

#[derive(Clone, PartialEq, Eq, Debug, Hash, Default)]
pub struct Ask {
    pub id: String,
    pub name: String,
    pub password: String,
}

/// A shell's step through a command (OSC 133; libghostty-vt's semantic_prompt effect).
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub enum Step {
    /// A prompt starts: 0 the primary one, 1 a right one, 2 a continuation, 3 a secondary one.
    Prompt(u8),
    Input,
    /// The command runs: its line, when the shell sent it.
    Output(String),
    /// It ended: its exit code, an error the shell gave.
    End(Option<i32>, String),
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Frame {
    pub version: u64,
    pub display: Display,
    /// Versions of the primary and alternate layouts, of the meta, of the status (delivery only: not part of the frame).
    pub layouts: [u64; 2],
    pub meta: u64,
    pub status: u64,
    /// Positions held: [floor, end).
    pub scrollback: (u64, u64),
    pub events: (u64, u64),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Unit {
    Frame(Frame),
    Layout { buffer: usize, version: u64, rows: Vec<(u64, u64)>, placements: Vec<(u64, u64)> },
    Row(Row),
    Meta { version: u64, meta: Meta },
    Status { version: u64, status: Status },
    Scrollback { position: u64, version: u64, line: Line },
    Event { position: u64, version: u64, event: Event },
    Placement(Placement),
}

/// A whole state: the frame, both buffers' rows (top to bottom) and placements (by identity), the meta, and the bytes
/// of the images the placements show that it has (a receiver may not have them yet).
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct Snapshot {
    pub frame: Frame,
    pub buffers: [Vec<Row>; 2],
    pub meta: Meta,
    pub placements: [Vec<Placement>; 2],
    pub images: BTreeMap<Hash, Arc<[u8]>>,
}

/// A state's content, without identities and versions: what two terminals compare. Placements as they show
/// (`Snapshot::shown`).
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct View {
    pub display: Display,
    pub buffers: [Vec<Line>; 2],
    pub meta: Meta,
    pub placements: [Vec<Placement>; 2],
}

impl Snapshot {
    pub fn view(&self) -> View {
        View {
            display: self.frame.display.clone(),
            buffers: self.buffers.clone().map(|rows| rows.into_iter().map(|row| row.line).collect()),
            meta: self.meta.clone(),
            placements: [0, 1].map(|buffer| self.shown(buffer)),
        }
    }
}

/// Append-only, by position; the oldest go past `limit`.
#[derive(Clone)]
pub(crate) struct Log<T> {
    items: VecDeque<(u64, T)>,
    floor: u64,
    limit: usize,
}

impl<T: Clone> Log<T> {
    pub fn new(limit: usize) -> Log<T> {
        Log { items: VecDeque::new(), floor: 0, limit }
    }

    /// Appends; returns what went past the limit.
    pub fn push(&mut self, version: u64, item: T) -> Option<T> {
        self.items.push_back((version, item));
        if self.items.len() <= self.limit {
            return None;
        }
        self.floor += 1;
        self.items.pop_front().map(|(_, item)| item)
    }

    pub fn range(&self) -> (u64, u64) {
        (self.floor, self.floor + self.items.len() as u64)
    }

    /// Entries from `position` on.
    pub fn since(&self, position: u64) -> impl Iterator<Item = (u64, u64, &T)> {
        let skip = position.saturating_sub(self.floor) as usize;
        self.items.iter().enumerate().skip(skip).map(|(index, (version, item))| (self.floor + index as u64, *version, item))
    }
}

fn compacted(line: &Line) -> Line {
    let mut line = line.clone();
    line.compact();
    line
}

impl Term {
    /// The cursor and modes as a frame shows them, without the frame's layouts.
    pub fn display(&self) -> Display {
        Display {
            cols: self.cols as u16,
            rows: self.rows as u16,
            alt: self.alt,
            x: self.cursor.x as u16,
            y: self.cursor.y as u16,
            visible: self.get(crate::term::mode::VISIBLE),
            shape: self.shape,
            blink: self.get(crate::term::mode::BLINK),
            modes: self.input_modes(),
            cell: self.config.cell,
            pointer: self.pointer,
            semantic: self.cursor.pen.style.semantic(),
            click: self.buffers[usize::from(self.alt)].click,
        }
    }

    /// A buffer's layout: its version, its rows and placements (by identity) at theirs.
    fn layout(&self, buffer: usize) -> (u64, Vec<(u64, u64)>, Vec<(u64, u64)>) {
        let (rows, graphics) = (&self.buffers[buffer].rows, &self.buffers[buffer].graphics);
        let mut placements: Vec<(u64, u64)> = graphics.placements.values().map(|placement| (placement.id, placement.version)).collect();
        placements.sort_unstable();
        let version = rows.iter().map(|row| row.version).chain(placements.iter().map(|(_, version)| *version)).max().unwrap_or(0).max(self.buffers[buffer].moved);
        (version, rows.iter().map(|row| (row.id, row.version)).collect(), placements)
    }

    /// A buffer's placements, by identity.
    fn placements(&self, buffer: usize) -> Vec<Placement> {
        let mut out: Vec<Placement> = self.buffers[buffer].graphics.placements.values().cloned().collect();
        out.sort_unstable_by_key(|placement| placement.id);
        out
    }

    /// The title and directory as a snapshot holds them, without copying the screens.
    pub fn meta(&self) -> &Meta {
        &self.meta
    }

    pub fn frame(&self) -> Frame {
        Frame {
            version: self.version,
            display: self.display(),
            layouts: [self.layout(0).0, self.layout(1).0],
            meta: self.meta_version,
            status: self.status_version,
            scrollback: self.scrollback.range(),
            events: self.events.range(),
        }
    }

    /// The frame and every unit of the state newer than `since` (nothing when there is nothing newer).
    pub fn changes(&self, since: u64) -> Vec<Unit> {
        if self.version <= since {
            return Vec::new();
        }
        let mut out = vec![Unit::Frame(self.frame())];
        for buffer in 0..2 {
            let (version, rows, placements) = self.layout(buffer);
            if version > since {
                out.push(Unit::Layout { buffer, version, rows, placements });
            }
        }
        if self.meta_version > since {
            out.push(Unit::Meta { version: self.meta_version, meta: self.meta.clone() });
        }
        if self.status_version > since {
            out.push(Unit::Status { version: self.status_version, status: self.status.clone() });
        }
        for buffer in &self.buffers {
            for row in buffer.rows.iter().filter(|row| row.version > since) {
                out.push(Unit::Row(Row { line: compacted(&row.line), ..*row }));
            }
        }
        for buffer in 0..2 {
            out.extend(self.placements(buffer).into_iter().filter(|placement| placement.version > since).map(Unit::Placement));
        }
        out
    }

    /// Scrollback rows from `position` on (oldest first).
    pub fn scrollback(&self, position: u64) -> impl Iterator<Item = Unit> + '_ {
        self.scrollback.since(position).map(|(position, version, line)| Unit::Scrollback { position, version, line })
    }

    /// Retained history pages as half-open row ranges, oldest first; reads decode only the requested rows' blocks.
    pub fn history(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.scrollback.ranges()
    }

    pub fn events(&self, position: u64) -> impl Iterator<Item = Unit> + '_ {
        self.events.since(position).map(|(position, version, event)| Unit::Event { position, version, event: event.clone() })
    }

    /// A terminal showing `snapshot` (what a receiver shows), everything not replicated as a new terminal has it (pen,
    /// scroll region, tab stops, charsets, saved cursors); the hidden buffer's kitty flags are 0.
    pub fn restore(config: Config, snapshot: &Snapshot) -> Term {
        let display = &snapshot.frame.display;
        let mut term = Term::new(Config { cols: display.cols, rows: display.rows, cell: display.cell, ..config });
        for buffer in 0..2 {
            let rows = &mut term.buffers[buffer].rows;
            rows.resize_with(snapshot.buffers[buffer].len(), Row::default);
            for (row, from) in rows.iter_mut().zip(&snapshot.buffers[buffer]) {
                (row.id, row.version) = (from.id, from.version);
                row.line.clone_from(&from.line);
            }
        }
        let modes = display.modes;
        term.alt = display.alt;
        (term.cursor.x, term.cursor.y) = (usize::from(display.x), usize::from(display.y));
        for (mode, on) in [
            (mode::CURSOR_KEYS, modes.cursor_keys), (mode::KEYPAD, modes.keypad), (mode::BACKARROW, modes.backarrow),
            (mode::ALT_ESC, modes.alt_esc), (mode::PASTE, modes.bracketed_paste), (mode::FOCUS, modes.focus),
            (mode::REVERSE, modes.reverse), (mode::SYNC, modes.sync), (mode::VISIBLE, display.visible), (mode::BLINK, display.blink),
            (mode::ALTERNATE_SCROLL, modes.alternate_scroll), (mode::PASTE_EVENTS, modes.paste_events), (mode::NUMLOCK, modes.numlock),
        ] {
            term.set(mode, on);
        }
        (term.mouse, term.mouse_format, term.modify_other_keys, term.shape, term.shift) = (modes.mouse, modes.mouse_format, modes.modify_other_keys, display.shape, modes.shift);
        term.buffers[usize::from(display.alt)].kitty.0[0] = modes.kitty;
        (term.pointer, term.buffers[usize::from(display.alt)].click) = (display.pointer, display.click);
        term.cursor.pen.style.set_semantic(display.semantic);
        term.meta = snapshot.meta.clone();
        term.dnd = snapshot.meta.drops.as_ref().map(crate::dnd::restored);
        term.restore_graphics(snapshot);
        term.next();
        term.commit();
        term
    }

    pub fn snapshot(&self) -> Snapshot {
        let rows = |buffer: usize| self.buffers[buffer].rows.iter().map(|row| Row { line: compacted(&row.line), ..*row }).collect();
        let placements = [self.placements(0), self.placements(1)];
        let images = placements.iter().flatten().filter_map(|placement| Some((placement.image.hash, self.blob(&placement.image.hash)?))).collect();
        Snapshot { frame: self.frame(), buffers: [rows(0), rows(1)], meta: self.meta.clone(), placements, images }
    }
}

/// Bytes no placement or event a replica holds names that it keeps (the oldest go first past it): bytes may come before
/// what names them, and programs place an image again after deleting it (the app's storage limit).
const KEPT: usize = Config::IMAGES;

/// A layout as a replica holds it: rows and placements as (id, version).
type Layout = (Vec<(u64, u64)>, Vec<(u64, u64)>);

/// The receiving side: units in any order, a state shown only when whole; blobs (images', clipboards' bytes) as they
/// come.
#[derive(Default)]
pub struct Replica {
    shown: Option<Frame>,
    frames: BTreeMap<u64, Frame>,
    layouts: HashMap<(usize, u64), Layout>,
    rows: HashMap<(u64, u64), Line>,
    placements: HashMap<(u64, u64), Placement>,
    metas: HashMap<u64, Meta>,
    status: Option<(u64, Status)>,
    scrollback: BTreeMap<u64, Line>,
    events: BTreeMap<u64, Event>,
    /// Bytes by hash, with when each came (to drop the oldest unused first).
    images: HashMap<Hash, (Arc<[u8]>, u64)>,
    arrivals: u64,
}

impl Replica {
    pub fn new() -> Replica {
        Replica::default()
    }

    /// The version shown (0: nothing yet).
    pub fn version(&self) -> u64 {
        self.shown.as_ref().map_or(0, |frame| frame.version)
    }

    /// Stores a unit; returns whether a newer state is shown now.
    pub fn apply(&mut self, unit: Unit) -> bool {
        let version = self.version();
        match unit {
            Unit::Frame(frame) if frame.version > version || self.shown.is_none() => {
                self.frames.insert(frame.version, frame);
            }
            Unit::Frame(_) => {}
            Unit::Layout { buffer, version, rows, placements } => drop(self.layouts.insert((buffer, version), (rows, placements))),
            Unit::Row(row) => drop(self.rows.insert((row.id, row.version), row.line)),
            Unit::Meta { version, meta } => drop(self.metas.insert(version, meta)),
            Unit::Status { version, status } => {
                if self.status.as_ref().is_none_or(|(held, _)| *held < version) {
                    self.status = Some((version, status));
                }
            }
            Unit::Scrollback { position, line, .. } => drop(self.scrollback.insert(position, line)),
            Unit::Event { position, event, .. } => drop(self.events.insert(position, event)),
            Unit::Placement(placement) => drop(self.placements.insert((placement.id, placement.version), placement)),
        }
        let Some(frame) = self.frames.values().rev().find(|frame| self.complete(frame)).cloned() else { return false };
        self.frames.retain(|version, _| *version > frame.version);
        self.shown = Some(frame);
        self.collect();
        true
    }

    /// A blob (from the protocol's stream of them): kept by its hash, which it returns; placements and events naming it
    /// have it from now on.
    pub fn put(&mut self, bytes: Vec<u8>) -> Hash {
        let hash = crate::hash::hash(&bytes);
        self.arrivals += 1;
        self.images.insert(hash, (Arc::from(bytes), self.arrivals));
        self.collect();
        hash
    }

    /// A blob it holds (a clipboard event's bytes, an image's), by its hash.
    pub fn blob(&self, hash: &Hash) -> Option<Arc<[u8]>> {
        self.images.get(hash).map(|(bytes, _)| bytes.clone())
    }

    /// The blobs placements of the state shown and of newer ones, and events held, name that have not come (the
    /// receiver shows those placements without them meanwhile).
    pub fn missing(&self) -> Vec<Hash> {
        let mut out: Vec<Hash> = self.named().filter(|hash| !self.images.contains_key(hash)).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn complete(&self, frame: &Frame) -> bool {
        self.metas.contains_key(&frame.meta)
            && self.status.as_ref().is_some_and(|(held, _)| *held >= frame.status)
            && (0..2).all(|buffer| self.layouts.get(&(buffer, frame.layouts[buffer])).is_some_and(|(rows, placements)| {
                rows.iter().all(|key| self.rows.contains_key(key)) && placements.iter().all(|key| self.placements.contains_key(key))
            }))
    }

    /// Drops what neither the shown state nor a newer one can use (and bytes no placement names, the oldest first, past
    /// `KEPT`).
    fn collect(&mut self) {
        let Some(frame) = &self.shown else { return };
        let (version, layouts) = (frame.version, frame.layouts);
        let used: HashSet<(u64, u64)> = (0..2).flat_map(|buffer| {
            let (rows, placements) = &self.layouts[&(buffer, layouts[buffer])];
            rows.iter().chain(placements).copied()
        }).collect();
        self.layouts.retain(|(buffer, each), _| *each > version || *each == layouts[*buffer]);
        self.rows.retain(|key, _| key.1 > version || used.contains(key));
        self.placements.retain(|key, _| key.1 > version || used.contains(key));
        self.metas.retain(|each, _| *each > version || *each == frame.meta);
        let (scrollback, events) = (frame.scrollback.0, frame.events.0);
        self.scrollback.retain(|position, _| *position >= scrollback);
        self.events.retain(|position, _| *position >= events);
        let named: HashSet<Hash> = self.named().collect();
        let mut unused: Vec<(u64, Hash, usize)> = self.images.iter().filter(|(hash, _)| !named.contains(*hash)).map(|(hash, (bytes, when))| (*when, *hash, bytes.len())).collect();
        unused.sort_unstable();
        let mut held: usize = unused.iter().map(|(_, _, size)| size).sum();
        for (_, hash, size) in unused {
            if held <= KEPT {
                break;
            }
            self.images.remove(&hash);
            held -= size;
        }
    }

    /// The blobs placements held and events held name.
    fn named(&self) -> impl Iterator<Item = Hash> + '_ {
        let events = self.events.values().flat_map(|event| match event {
            Event::Copy { contents, .. } => contents.iter().map(|content| content.hash).collect(),
            _ => Vec::new(),
        });
        self.placements.values().map(|placement| placement.image.hash).chain(events)
    }

    /// The state shown, whole (with the images' bytes it has).
    pub fn snapshot(&self) -> Option<Snapshot> {
        let frame = self.shown.clone()?;
        let (rows, placements) = (|buffer: usize| {
            let (rows, _) = &self.layouts[&(buffer, frame.layouts[buffer])];
            rows.iter().map(|(id, version)| Row { id: *id, version: *version, line: self.rows[&(*id, *version)].clone() }).collect()
        }, |buffer: usize| -> Vec<Placement> {
            let (_, placements) = &self.layouts[&(buffer, frame.layouts[buffer])];
            placements.iter().map(|key| self.placements[key].clone()).collect()
        });
        let placements = [placements(0), placements(1)];
        let images = placements.iter().flatten().filter_map(|placement| Some((placement.image.hash, self.images.get(&placement.image.hash)?.0.clone()))).collect();
        Some(Snapshot { buffers: [rows(0), rows(1)], meta: self.metas[&frame.meta].clone(), frame, placements, images })
    }

    /// Scrollback rows held, by position (the low-priority series: gaps are rows not received yet).
    pub fn scrollback(&self) -> impl Iterator<Item = (u64, &Line)> {
        self.scrollback.iter().map(|(position, line)| (*position, line))
    }

    pub fn events(&self) -> impl Iterator<Item = (u64, &Event)> {
        self.events.iter().map(|(position, event)| (*position, event))
    }

    /// The newest status held (shown on its own: it may be newer than the state shown).
    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref().map(|(_, status)| status)
    }
}

#[cfg(test)]
#[path = "sync.test.rs"]
mod tests;
