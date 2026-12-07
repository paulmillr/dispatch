//! The state both terminals expose, in one form: each cell of the shown screen (text, width or spacer kind, colors,
//! renditions, underline, hyperlink, protection, semantic content), each row's wrap flag and prompt mark, the cursor
//! and its visibility, whether it is at a prompt, the modes the replicated state carries, kitty keyboard flags, the
//! pointer shape, title and working directory, the colors (default foreground, background, cursor, palette, as programs
//! changed them), progress and program status, the scrollback's length and its newest rows, kitty graphics placements.

use crate::effects::Effects;
use crate::kitty;
use dispatch_protocol_term::{Color, Colors, Prompt, Term, Unit, Wide};
use std::ffi::c_void;

#[repr(C)]
struct Point {
    tag: i32,
    value: [u64; 2],
}

#[repr(C)]
struct GridRef {
    size: usize,
    node: *mut c_void,
    x: u16,
    y: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StyleColor {
    tag: i32,
    value: u64,
}

#[repr(C)]
struct Style {
    size: usize,
    fg: StyleColor,
    bg: StyleColor,
    underline_color: StyleColor,
    flags: [bool; 8],
    underline: i32,
}

#[repr(C)]
struct Text {
    ptr: *const u8,
    len: usize,
}

#[repr(C)]
pub struct ModeConfig {
    pub mode: u16,
    pub value: bool,
}

unsafe extern "C" {
    fn ghostty_terminal_get(terminal: *mut c_void, data: i32, out: *mut c_void) -> i32;
    fn ghostty_terminal_grid_ref(terminal: *mut c_void, point: Point, out: *mut GridRef) -> i32;
    fn ghostty_grid_ref_cell(grid: *const GridRef, cell: *mut u64) -> i32;
    fn ghostty_grid_ref_row(grid: *const GridRef, row: *mut u64) -> i32;
    fn ghostty_grid_ref_graphemes(grid: *const GridRef, buf: *mut u32, len: usize, out: *mut usize) -> i32;
    fn ghostty_grid_ref_hyperlink_uri(grid: *const GridRef, buf: *mut u8, len: usize, out: *mut usize) -> i32;
    fn ghostty_grid_ref_style(grid: *const GridRef, style: *mut Style) -> i32;
    fn ghostty_cell_get(cell: u64, data: i32, out: *mut c_void) -> i32;
    fn ghostty_row_get(row: u64, data: i32, out: *mut c_void) -> i32;
}

/// A cell as both describe it.
#[derive(Clone, PartialEq, Debug)]
pub struct CellState {
    pub wide: u8,
    pub text: String,
    fg: Color,
    bg: Color,
    underline_color: Color,
    flags: u16,
    underline: u8,
    link: Option<String>,
    /// Protected (DECSCA, SPA); semantic content: 0 output, 1 input, 2 prompt.
    protected: bool,
    semantic: u8,
}

/// A row: wrap flag, prompt mark (0 none, 1 a prompt starts, 2 it goes on), cells.
pub type RowState = (bool, u8, Vec<CellState>);

#[derive(Clone, PartialEq, Debug)]
pub struct State {
    size: (u16, u16),
    alt: bool,
    pub cursor: (u16, u16, bool),
    /// The cursor is at a prompt (Ghostty's cursorIsAtPrompt).
    prompt: bool,
    modes: Vec<(u16, bool)>,
    kitty: u8,
    mouse: bool,
    pointer: i32,
    title: String,
    cwd: String,
    /// Foreground, background, cursor (none: not set), palette.
    colors: ([u8; 3], [u8; 3], Option<[u8; 3]>, Vec<[u8; 3]>),
    /// The latest progress report, program status records (as `Effects` keeps them).
    progress: Option<(i32, i8)>,
    status: Vec<(String, (i32, i32, i8, String, String, String))>,
    pub rows: Vec<RowState>,
    /// The scrollback's length and its newest rows (wrap flag, text); empty while the alternate screen shows.
    pub history: (usize, Vec<(bool, String)>),
    /// Kitty graphics placements of the screen shown (`kitty::Shown`).
    graphics: Vec<kitty::Shown>,
}

/// Cells' text side by side, an empty cell (or a wide character's second half) as a space, trailing spaces dropped.
pub fn joined(cells: impl Iterator<Item = String>) -> String {
    cells.map(|text| if text.is_empty() { " ".into() } else { text }).collect::<String>().trim_end().to_string()
}

/// The modes the replicated state carries (DEC private). Not cursor blinking (12): libghostty-vt refuses it as a reset
/// default, so after a reset or `CSI 0 q` it is off there while the app's (and this crate's) default is on.
const MODES: [u16; 12] = [1, 5, 25, 66, 67, 1004, 1007, 1035, 1036, 2004, 2026, 5522];

fn get<T: Default>(terminal: *mut c_void, data: i32) -> T {
    let mut out = T::default();
    // SAFETY: `T` is the output type the header names for `data`.
    unsafe { assert_eq!(ghostty_terminal_get(terminal, data, (&mut out as *mut T).cast()), 0, "data {data}") };
    out
}

fn text(terminal: *mut c_void, data: i32) -> String {
    let mut out = Text { ptr: std::ptr::null(), len: 0 };
    // SAFETY: a borrowed string valid until the next mutating call.
    unsafe {
        assert_eq!(ghostty_terminal_get(terminal, data, (&mut out as *mut Text).cast()), 0);
        if out.len == 0 { String::new() } else { String::from_utf8_lossy(std::slice::from_raw_parts(out.ptr, out.len)).into_owned() }
    }
}

/// libghostty-vt's state (its effects' records too).
pub fn ghostty(terminal: *mut c_void, effects: &Effects) -> State {
    let (cols, rows): (u16, u16) = (get(terminal, 1), get(terminal, 2));
    let color = |value: StyleColor| match value.tag {
        1 => Color::Index(value.value as u8),
        2 => Color::Rgb(value.value as u8, (value.value >> 8) as u8, (value.value >> 16) as u8),
        _ => Color::Default,
    };
    let mut lines = Vec::new();
    for y in 0..rows {
        let (mut cells, mut wrap, mut mark) = (Vec::new(), false, 0i32);
        for x in 0..cols {
            let point = Point { tag: 0, value: [u64::from(x) | u64::from(y) << 32, 0] };
            let mut grid = GridRef { size: size_of::<GridRef>(), node: std::ptr::null_mut(), x: 0, y: 0 };
            let (mut cell, mut row) = (0u64, 0u64);
            let mut style = Style { size: size_of::<Style>(), fg: StyleColor { tag: 0, value: 0 }, bg: StyleColor { tag: 0, value: 0 },
                underline_color: StyleColor { tag: 0, value: 0 }, flags: [false; 8], underline: 0 };
            let (mut points, mut count, mut tag, mut wide, mut linked) = ([0u32; 64], 0usize, 0i32, 0i32, false);
            let (mut palette, mut rgb, mut protected, mut semantic) = (0u8, [0u8; 3], false, 0i32);
            let mut uri = vec![0u8; 8192];
            let mut length = 0usize;
            // SAFETY: the C API as its headers declare it.
            unsafe {
                assert_eq!(ghostty_terminal_grid_ref(terminal, point, &mut grid), 0);
                ghostty_grid_ref_cell(&grid, &mut cell);
                ghostty_grid_ref_row(&grid, &mut row);
                ghostty_grid_ref_style(&grid, &mut style);
                ghostty_grid_ref_graphemes(&grid, points.as_mut_ptr(), points.len(), &mut count);
                ghostty_cell_get(cell, 2, (&mut tag as *mut i32).cast());
                ghostty_cell_get(cell, 3, (&mut wide as *mut i32).cast());
                ghostty_cell_get(cell, 7, (&mut linked as *mut bool).cast());
                ghostty_cell_get(cell, 8, (&mut protected as *mut bool).cast());
                ghostty_cell_get(cell, 9, (&mut semantic as *mut i32).cast());
                ghostty_cell_get(cell, 10, (&mut palette as *mut u8).cast());
                ghostty_cell_get(cell, 11, rgb.as_mut_ptr().cast());
                if linked {
                    ghostty_grid_ref_hyperlink_uri(&grid, uri.as_mut_ptr(), uri.len(), &mut length);
                }
                if x == 0 {
                    ghostty_row_get(row, 1, (&mut wrap as *mut bool).cast());
                    ghostty_row_get(row, 6, (&mut mark as *mut i32).cast());
                }
            }
            let flags = style.flags.iter().zip([1u16, 4, 2, 8, 16, 32, 64, 128]).fold(0, |bits, (on, bit)| if *on { bits | bit } else { bits });
            let bg = match tag {
                2 => Color::Index(palette),
                3 => Color::Rgb(rgb[0], rgb[1], rgb[2]),
                _ => color(style.bg),
            };
            cells.push(CellState {
                wide: wide as u8,
                text: points[..count].iter().filter_map(|point| char::from_u32(*point)).collect(),
                fg: color(style.fg),
                bg,
                underline_color: color(style.underline_color),
                flags,
                underline: style.underline as u8,
                link: linked.then(|| String::from_utf8_lossy(&uri[..length]).into_owned()),
                protected,
                semantic: semantic as u8,
            });
        }
        lines.push((wrap, mark as u8, cells));
    }
    let modes = MODES.iter().map(|mode| {
        let mut config = ModeConfig { mode: *mode, value: false };
        // SAFETY: as above.
        unsafe { ghostty_terminal_get(terminal, 37, (&mut config as *mut ModeConfig).cast()) };
        (*mode, config.value)
    }).collect();
    let screen: i32 = get(terminal, 6);
    let length: usize = if screen == 0 { get(terminal, 15) } else { 0 };
    let history = (length.saturating_sub(usize::from(rows))..length).map(|y| {
        let mut wrap = false;
        let text = joined((0..cols).map(|x| {
            let point = Point { tag: 3, value: [u64::from(x) | (y as u64) << 32, 0] };
            let mut grid = GridRef { size: size_of::<GridRef>(), node: std::ptr::null_mut(), x: 0, y: 0 };
            let (mut row, mut points, mut count) = (0u64, [0u32; 64], 0usize);
            // SAFETY: as above.
            unsafe {
                assert_eq!(ghostty_terminal_grid_ref(terminal, point, &mut grid), 0);
                ghostty_grid_ref_graphemes(&grid, points.as_mut_ptr(), points.len(), &mut count);
                if x == 0 {
                    ghostty_grid_ref_row(&grid, &mut row);
                    ghostty_row_get(row, 1, (&mut wrap as *mut bool).cast());
                }
            }
            points[..count].iter().filter_map(|point| char::from_u32(*point)).collect()
        }));
        (wrap, text)
    }).collect();
    let mut cursor = [0u8; 3];
    // SAFETY: as above; no value (an error) when no cursor color is set.
    let cursor_set = unsafe { ghostty_terminal_get(terminal, 20, cursor.as_mut_ptr().cast()) } == 0;
    let mut palette = vec![[0u8; 3]; 256];
    // SAFETY: as above.
    unsafe { assert_eq!(ghostty_terminal_get(terminal, 21, palette.as_mut_ptr().cast()), 0) };
    State {
        size: (cols, rows),
        alt: screen != 0,
        cursor: (get(terminal, 3), get(terminal, 4), get(terminal, 7)),
        prompt: get(terminal, 39),
        modes,
        kitty: get(terminal, 8),
        mouse: get(terminal, 11),
        pointer: get(terminal, 41),
        title: text(terminal, 12),
        cwd: text(terminal, 13),
        colors: (get(terminal, 18), get(terminal, 19), cursor_set.then_some(cursor), palette),
        progress: effects.progress,
        status: effects.status.clone(),
        rows: lines,
        history: (length, history),
        graphics: kitty::ghostty(terminal),
    }
}

/// This crate's state.
pub fn mine(term: &Term) -> State {
    let snapshot = term.snapshot();
    let display = &snapshot.frame.display;
    let m = display.modes;
    let modes = MODES.iter().map(|mode| (*mode, match mode {
        1 => m.cursor_keys,
        5 => m.reverse,
        25 => display.visible,
        66 => m.keypad,
        67 => m.backarrow,
        1004 => m.focus,
        1036 => m.alt_esc,
        2004 => m.bracketed_paste,
        1007 => m.alternate_scroll,
        1035 => m.numlock,
        5522 => m.paste_events,
        _ => m.sync,
    })).collect();
    let rows: Vec<RowState> = snapshot.buffers[usize::from(display.alt)].iter().map(|row| {
        let line = &row.line;
        (line.wrapped, line.prompt as u8, line.cells.iter().map(|cell| {
            let attr = line.attr(*cell);
            CellState {
                wide: [Wide::Narrow, Wide::Wide, Wide::Tail, Wide::Spacer].iter().position(|wide| *wide == cell.wide).unwrap() as u8,
                text: line.text(*cell),
                fg: attr.style.fg,
                bg: attr.style.bg,
                underline_color: attr.style.underline_color,
                flags: attr.style.flags & 0xFF,
                underline: (attr.style.flags >> 8 & 7) as u8,
                link: attr.link.as_ref().map(|link| link.uri.clone()),
                protected: attr.style.flags & dispatch_protocol_term::flag::PROTECTED != 0,
                semantic: attr.style.semantic() as u8,
            }
        }).collect())
    }).collect();
    let (floor, end) = if display.alt { (0, 0) } else { snapshot.frame.scrollback };
    let history = term.scrollback(end.saturating_sub(u64::from(display.rows)).max(floor)).take((end - floor) as usize)
        .filter_map(|unit| if let Unit::Scrollback { line, .. } = unit { Some(line) } else { None })
        .map(|line| (line.wrapped, joined(line.cells.iter().map(|cell| line.text(*cell))))).collect();
    let (meta, defaults) = (&snapshot.meta, Colors::default());
    let rgb = |(r, g, b): (u8, u8, u8)| [r, g, b];
    let mut palette: Vec<[u8; 3]> = defaults.palette.iter().map(|color| rgb(*color)).collect();
    for (index, color) in &meta.palette {
        palette[usize::from(*index)] = rgb(*color);
    }
    let marked = rows.get(usize::from(display.y)).is_some_and(|row| row.1 != Prompt::None as u8);
    State {
        size: (display.cols, display.rows),
        alt: display.alt,
        cursor: (display.x, display.y, display.visible),
        prompt: !display.alt && (marked || display.semantic != dispatch_protocol_term::Semantic::Output),
        modes,
        kitty: m.kitty,
        mouse: m.mouse != dispatch_protocol_term::MouseEvents::None,
        pointer: display.pointer as i32,
        title: meta.title.clone(),
        cwd: meta.cwd.clone(),
        colors: (rgb(meta.foreground.unwrap_or(defaults.foreground)), rgb(meta.background.unwrap_or(defaults.background)), meta.cursor.map(rgb), palette),
        progress: crate::effects::mine(term.status()).0,
        status: crate::effects::mine(term.status()).1,
        rows,
        history: ((end - floor) as usize, history),
        graphics: kitty::mine(term),
    }
}

/// The first differences between two states, described.
pub fn differences(want: &State, got: &State) -> Vec<String> {
    let mut out = Vec::new();
    for (name, a, b) in [
        ("size", format!("{:?}", want.size), format!("{:?}", got.size)),
        ("alt", format!("{}", want.alt), format!("{}", got.alt)),
        ("cursor", format!("{:?}", want.cursor), format!("{:?}", got.cursor)),
        ("at prompt", format!("{}", want.prompt), format!("{}", got.prompt)),
        ("modes", format!("{:?}", want.modes), format!("{:?}", got.modes)),
        ("kitty", format!("{}", want.kitty), format!("{}", got.kitty)),
        ("mouse", format!("{}", want.mouse), format!("{}", got.mouse)),
        ("pointer", format!("{}", want.pointer), format!("{}", got.pointer)),
        ("title", want.title.clone(), got.title.clone()),
        ("cwd", want.cwd.clone(), got.cwd.clone()),
        ("colors", format!("{:?}", (want.colors.0, want.colors.1, want.colors.2)), format!("{:?}", (got.colors.0, got.colors.1, got.colors.2))),
        ("progress", format!("{:?}", want.progress), format!("{:?}", got.progress)),
        ("status", format!("{:?}", want.status), format!("{:?}", got.status)),
        ("scrollback length", want.history.0.to_string(), got.history.0.to_string()),
    ] {
        if a != b {
            out.push(format!("{name}: ghostty {a} / mine {b}"));
        }
    }
    if let Some(index) = (0..256).find(|index| want.colors.3[*index] != got.colors.3[*index]) {
        out.push(format!("palette {index}: ghostty {:?} / mine {:?}", want.colors.3[index], got.colors.3[index]));
    }
    for (y, (a, b)) in want.rows.iter().zip(&got.rows).enumerate() {
        if a.0 != b.0 {
            out.push(format!("row {y} wrap: ghostty {} / mine {}", a.0, b.0));
        }
        if a.1 != b.1 {
            out.push(format!("row {y} mark: ghostty {} / mine {}", a.1, b.1));
        }
        if let Some(x) = (0..a.2.len().min(b.2.len())).find(|x| a.2[*x] != b.2[*x]) {
            out.push(format!("row {y} col {x}: ghostty {:?} / mine {:?}", a.2[x], b.2[x]));
        }
    }
    if want.graphics != got.graphics {
        let at = (0..want.graphics.len().max(got.graphics.len())).find(|at| want.graphics.get(*at) != got.graphics.get(*at)).unwrap();
        out.push(format!("kitty placement {at}: ghostty {:?} / mine {:?}", want.graphics.get(at), got.graphics.get(at)));
    }
    let (a, b) = (&want.history.1, &got.history.1);
    if let Some(back) = (1..=a.len().min(b.len())).find(|back| a[a.len() - back] != b[b.len() - back]) {
        out.push(format!("scrollback row -{back}: ghostty {:?} / mine {:?}", a[a.len() - back], b[b.len() - back]));
    }
    out
}

/// The screen as transcript lines: the cursor (column, row, visible, at a prompt), the pointer, then each row: wrap
/// flag and prompt mark, its text, and when any cell is protected or not output, a cell code each (`.` output, `i`
/// input, `p` prompt; capital when protected).
pub fn lines(state: &State) -> Vec<String> {
    let mut out = vec![format!("cursor {} {} {} {} pointer {}", state.cursor.0, state.cursor.1, u8::from(state.cursor.2), u8::from(state.prompt), state.pointer)];
    for (wrap, mark, cells) in &state.rows {
        let text = joined(cells.iter().map(|cell| if cell.wide == 3 { String::new() } else { cell.text.clone() }));
        let codes: String = cells.iter().map(|cell| {
            let code = ['.', 'i', 'p'][usize::from(cell.semantic.min(2))];
            if cell.protected { code.to_ascii_uppercase() } else { code }
        }).collect();
        let codes = if codes.chars().all(|code| code == '.') { String::new() } else { format!(" {}", codes.trim_end_matches('.')) };
        out.push(format!("{}{} {text:?}{codes}", if *wrap { 'w' } else { '.' }, mark));
    }
    out
}

/// Colors (foreground, background, cursor, palette entries not the default ones), progress and program status, as
/// transcript lines.
pub fn extras(state: &State) -> Vec<String> {
    let defaults: Vec<[u8; 3]> = Colors::default().palette.iter().map(|(r, g, b)| [*r, *g, *b]).collect();
    let changed: Vec<String> = (0..256).filter(|index| state.colors.3[*index] != defaults[*index]).map(|index| format!("{index}={:?}", state.colors.3[index])).collect();
    vec![
        format!("colors {:?} {:?} {:?} {}", state.colors.0, state.colors.1, state.colors.2, changed.join(" ")),
        format!("progress {:?} status {:?}", state.progress, state.status),
    ]
}
