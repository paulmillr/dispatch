//! User input to the bytes a program reads, for the terminal's current modes (Ghostty's key_encode.zig, mouse_encode.zig,
//! paste.zig as the Swift port's Input.swift has them; its function key table and ctrl bytes are data: keys.txt).
//! Pure functions of `Modes`, which frames replicate: the terminal's side or a receiver can encode.

use std::sync::OnceLock;

mod key;
pub use key::{Alt, Key, KeyEvent, Keyboard, Pad, key};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum MouseEvents {
    #[default]
    None,
    X10,
    Normal,
    Button,
    Any,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum MouseFormat {
    #[default]
    X10,
    Utf8,
    Sgr,
    Urxvt,
    SgrPixels,
}

/// The modes input encoding follows, and the display modes a receiver needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Modes {
    /// DECCKM (?1), DECNKM (?66 / ESC =), DECBKM (?67), alt sends ESC (?1036), bracketed paste (?2004), focus (?1004).
    pub cursor_keys: bool,
    pub keypad: bool,
    pub backarrow: bool,
    pub alt_esc: bool,
    pub bracketed_paste: bool,
    pub focus: bool,
    pub mouse: MouseEvents,
    pub mouse_format: MouseFormat,
    /// The kitty keyboard flags of the shown screen (1 disambiguate, 2 events, 4 alternates, 8 all keys, 16 text).
    pub kitty: u8,
    /// modifyOtherKeys 2 (CSI > 4 ; 2 m).
    pub modify_other_keys: bool,
    /// Reverse video (?5), synchronized output (?2026).
    pub reverse: bool,
    pub sync: bool,
    /// On the alternate screen without mouse reports, the wheel sends cursor keys (?1007, on by default; Ghostty's
    /// Surface does that, the viewer's part).
    pub alternate_scroll: bool,
    /// The program takes shift with a click too (XTSHIFTESCAPE, `CSI > 1 s`), which is otherwise the viewer's (to select).
    pub shift: bool,
    /// Pastes go as an offer the program reads (kitty's paste events, ?5522: `offer`).
    pub paste_events: bool,
    /// Keypad keys send what they show whatever DECNKM says (?1035, on by default: Ghostty's
    /// ignore_keypad_with_numlock; off: DECNKM's application keypad sends `SS3` sequences).
    pub numlock: bool,
}

/// Modifier keys, locks and sides (Ghostty's bits: shift1, ctrl2, alt4, super8, caps16, num32; right-side bits6-9).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Mods(pub u16);

impl Mods {
    pub const SHIFT: Mods = Mods(1);
    pub const CTRL: Mods = Mods(2);
    pub const ALT: Mods = Mods(4);
    pub const SUPER: Mods = Mods(8);
    pub const CAPS_LOCK: Mods = Mods(16);
    pub const NUM_LOCK: Mods = Mods(32);
    pub const SHIFT_SIDE: Mods = Mods(1 << 6);
    pub const CTRL_SIDE: Mods = Mods(1 << 7);
    pub const ALT_SIDE: Mods = Mods(1 << 8);
    pub const SUPER_SIDE: Mods = Mods(1 << 9);

    pub fn has(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }

    /// The bits sequences carry (shift 1, alt 2, ctrl 4, super 8, and for kitty's caps lock 64, num lock 128; a
    /// parameter is 1 + these).
    fn wire(self) -> u8 {
        (self.0 & 1 | (self.0 >> 2 & 1) << 1 | (self.0 >> 1 & 1) << 2 | self.0 & 8 | (self.0 & 48) << 2) as u8
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Action {
    #[default]
    Press,
    Repeat,
    Release,
}

struct Tables {
    /// (key, mods, any mods, cursor mode, keypad mode, modifyOtherKeys, sequence, DECBKM sequence)
    fkeys: Vec<(String, u8, bool, String, String, String, Vec<u8>, Option<Vec<u8>>)>,
    kitty: Vec<(String, u32, u8, bool)>,
    ctrl: Vec<(u8, u8)>,
    strip: Vec<u8>,
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let unescape = |text: &str| {
            let mut out = Vec::new();
            let mut bytes = text.bytes();
            while let Some(byte) = bytes.next() {
                out.push(if byte == b'%' { u8::from_str_radix(&String::from_utf8(vec![bytes.next().unwrap(), bytes.next().unwrap()]).unwrap(), 16).unwrap() } else { byte });
            }
            out
        };
        let mut tables = Tables { fkeys: Vec::new(), kitty: Vec::new(), ctrl: Vec::new(), strip: Vec::new() };
        for line in include_str!("keys.txt").lines() {
            let f: Vec<&str> = line.split(' ').collect();
            match f[0] {
                "fkey" => tables.fkeys.push((
                    f[1].into(), f[2].parse().unwrap(), f[3] == "1", f[4].into(), f[5].into(), f[6].into(), unescape(f[7]),
                    (f[8] != "-").then(|| unescape(f[8])),
                )),
                "kitty" => tables.kitty.push((f[1].into(), f[2].parse().unwrap(), f[3].parse().unwrap(), f[4] == "1")),
                "ctrl" => tables.ctrl.push((f[1].parse().unwrap(), f[2].parse().unwrap())),
                _ => tables.strip.push(f[1].parse().unwrap()),
            }
        }
        tables
    })
}

/// Pasted bytes: control bytes a program could act on become spaces; bracketed (?2004) or newlines as carriage returns.
pub fn paste(data: &[u8], modes: &Modes) -> Vec<u8> {
    let data = data.iter().map(|byte| if tables().strip.contains(byte) { b' ' } else { *byte });
    if modes.bracketed_paste {
        [b"\x1b[200~".to_vec(), data.collect(), b"\x1b[201~".to_vec()].concat()
    } else {
        data.map(|byte| if byte == b'\n' { b'\r' } else { byte }).collect()
    }
}

/// Focus in or out, when the program asked for it (?1004).
pub fn focus(on: bool, modes: &Modes) -> Vec<u8> {
    if !modes.focus {
        return Vec::new();
    }
    if on { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// Wheel up, down, left, right.
    Four,
    Five,
    Six,
    Seven,
    Eight,
    Nine,
}

/// A mouse event at a cell (column, row from 0) and the pixel it is at (SGR-pixels reports pixels).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Mouse {
    pub action: Action,
    /// `Repeat` is motion.
    pub button: Option<Button>,
    pub mods: Mods,
    pub cell: (u16, u16),
    pub pixel: (i32, i32),
}

/// A mouse report when the mode reports this event (the caller drops motion within the cell it reported last).
pub fn mouse(event: &Mouse, modes: &Modes) -> Vec<u8> {
    let motion = event.action == Action::Repeat;
    let reports = match modes.mouse {
        MouseEvents::None => false,
        MouseEvents::X10 => event.action == Action::Press && matches!(event.button, Some(Button::Left | Button::Middle | Button::Right)),
        MouseEvents::Normal => !motion,
        MouseEvents::Button => event.button.is_some(),
        MouseEvents::Any => true,
    };
    if !reports {
        return Vec::new();
    }
    let sgr = matches!(modes.mouse_format, MouseFormat::Sgr | MouseFormat::SgrPixels);
    let mut code: u32 = match event.button {
        None => 3,
        Some(_) if event.action == Action::Release && !sgr => 3,
        Some(button) => [0, 1, 2, 64, 65, 66, 67, 128, 129][button as usize],
    };
    if modes.mouse != MouseEvents::X10 {
        code |= u32::from(event.mods.wire() & 7) << 2;
    }
    if motion {
        code += 32;
    }
    let (x, y) = (u32::from(event.cell.0), u32::from(event.cell.1));
    let end = if event.action == Action::Release { 'm' } else { 'M' };
    match modes.mouse_format {
        MouseFormat::X10 if x > 222 || y > 222 => Vec::new(),
        MouseFormat::X10 => vec![0x1B, b'[', b'M', (32 + code) as u8, (33 + x) as u8, (33 + y) as u8],
        MouseFormat::Utf8 => {
            let mut out = vec![0x1B, b'[', b'M', (32 + code) as u8];
            for value in [x + 33, y + 33] {
                out.extend(char::from_u32(value).unwrap_or(' ').to_string().into_bytes());
            }
            out
        }
        MouseFormat::Sgr => format!("\x1b[<{code};{};{}{end}", x + 1, y + 1).into_bytes(),
        MouseFormat::Urxvt => format!("\x1b[{};{};{}M", 32 + code, x + 1, y + 1).into_bytes(),
        MouseFormat::SgrPixels => format!("\x1b[<{code};{};{}{end}", event.pixel.0, event.pixel.1).into_bytes(),
    }
}

#[cfg(test)]
#[path = "input.test.rs"]
mod tests;
