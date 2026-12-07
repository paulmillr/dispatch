//! Keyboard events and encoding policy (Ghostty key_encode.zig).

use super::{Action, Modes, Mods, tables};

/// Which macOS Option key is Alt instead of a text modifier.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Alt {
    None,
    #[default]
    Both,
    Left,
    Right,
}

/// The viewer's keyboard policy, independent of the host platform and program-controlled terminal modes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Keyboard {
    pub macos: bool,
    pub alt: Alt,
}

impl Default for Keyboard {
    fn default() -> Self { Self { macos: true, alt: Alt::Both } }
}

impl Keyboard {
    fn alt(&self, mods: Mods) -> bool {
        mods.has(Mods::ALT) && (!self.macos || match self.alt {
            Alt::None => false, Alt::Both => true,
            Alt::Left => !mods.has(Mods::ALT_SIDE), Alt::Right => mods.has(Mods::ALT_SIDE),
        })
    }
}

/// A key: a logical unshifted character, or a named physical key (F1 to F25, keypad, modifier and lock keys).
/// A character's physical US identity is supplied separately in KeyEvent::base.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    F(u8),
    Help,
    Menu,
    CapsLock,
    NumLock,
    ScrollLock,
    PrintScreen,
    Pause,
    ShiftLeft,
    ShiftRight,
    ControlLeft,
    ControlRight,
    AltLeft,
    AltRight,
    SuperLeft,
    SuperRight,
    Pad(Pad),
}

/// A keypad key.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Pad {
    Digit(u8),
    Decimal,
    Divide,
    Multiply,
    Subtract,
    Add,
    Enter,
    Equal,
    Separator,
    Up,
    Down,
    Left,
    Right,
    Begin,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
}

/// A name as Ghostty's key tables have it (`PageUp`: `page_up`).
fn snake(name: &str) -> String {
    name.chars().enumerate().flat_map(|(at, char)| (char.is_uppercase() && at > 0).then_some('_').into_iter().chain(char.to_lowercase())).collect()
}

impl Key {
    fn name(self) -> String {
        match self {
            Key::Char(_) => String::new(),
            Key::F(n) => format!("f{n}"),
            Key::Up | Key::Down | Key::Left | Key::Right => format!("arrow_{}", snake(&format!("{self:?}"))),
            Key::Menu => "context_menu".into(),
            Key::SuperLeft => "meta_left".into(),
            Key::SuperRight => "meta_right".into(),
            Key::Pad(Pad::Digit(n)) => format!("numpad_{n}"),
            Key::Pad(pad) => format!("numpad_{}", snake(&format!("{pad:?}"))),
            _ => snake(&format!("{self:?}")),
        }
    }

    /// The character a keypad key has on a US layout (kitty's base layout key; Ghostty's Key.codepoint).
    fn base(self) -> Option<char> {
        match self {
            Key::Pad(Pad::Digit(n)) => char::from_digit(u32::from(n), 10),
            Key::Pad(pad) => [(Pad::Decimal, '.'), (Pad::Divide, '/'), (Pad::Multiply, '*'), (Pad::Subtract, '-'), (Pad::Add, '+'), (Pad::Equal, '=')]
                .iter().find(|(each, _)| *each == pad).map(|(_, char)| *char),
            _ => None,
        }
    }
}

/// A key event as the platform gives it: the key, the modifiers held, those it used to produce `text` (shift for "A"),
/// the text it produced (empty for none).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct KeyEvent {
    pub key: Key,
    pub action: Action,
    pub mods: Mods,
    pub consumed: Mods,
    pub text: String,
    /// Preedit text is still being composed, not committed.
    pub composing: bool,
    /// Physical US base-layout character, independent of logical Key::Char; None means unknown (keypad keys know theirs).
    pub base: Option<char>,
}

fn control(point: char) -> bool {
    (point as u32) < 0x20 || point as u32 == 0x7F
}

impl KeyEvent {
    fn effective(&self) -> Mods {
        if self.text.is_empty() { self.mods } else { Mods(self.mods.0 & !self.consumed.0) }
    }

    fn unshifted(&self) -> u32 {
        match self.key {
            Key::Char(char) => u32::from(char),
            _ => 0,
        }
    }

    /// The text is one control character (platforms send some keys as those).
    fn control_text(&self) -> bool {
        self.text.chars().count() == 1 && self.text.chars().all(control)
    }

    /// The xterm PC-style sequence for this key in these modes (function_keys.zig).
    fn function(&self, modes: &Modes) -> Option<Vec<u8>> {
        let (name, mods) = (self.key.name(), (self.mods.0 & 15) as u8);
        let fits = |mode: &str, on: bool| mode == "any" || (mode == "application") == on;
        let entry = tables().fkeys.iter().find(|(key, want, any, cursor, keypad, other, ..)| {
            *key == name && fits(cursor, modes.cursor_keys) && fits(keypad, modes.keypad && !modes.numlock)
                && (other == "any" || (other == "set_other") == modes.modify_other_keys)
                && if *want == 0 { mods == 0 || *any } else { *want == mods }
        })?;
        Some(if modes.backarrow { entry.7.clone().unwrap_or_else(|| entry.6.clone()) } else { entry.6.clone() })
    }

    /// Ctrl+character as a C0 byte (kitty's table); None with other mods or no single character.
    fn ctrl(&self) -> Option<u8> {
        if !self.mods.has(Mods::CTRL) {
            return None;
        }
        let mut mods = self.mods.0 & 15 & !Mods::ALT.0;
        let mut char = match (self.text.len(), self.base.or(self.key.base())) {
            (1, _) => self.text.as_bytes()[0],
            (_, Some(char)) if (char as u32) < 256 && mods == Mods::CTRL.0 => char as u8,
            _ => return None,
        };
        if !char.is_ascii_uppercase() && char != b'@' {
            mods &= !Mods::SHIFT.0;
        }
        if char.is_ascii_uppercase() && (1..256).contains(&self.unshifted()) {
            char = self.unshifted() as u8;
        }
        if mods != Mods::CTRL.0 {
            return None;
        }
        tables().ctrl.iter().find(|(each, _)| *each == char).map(|(_, byte)| *byte)
    }

    fn legacy(&self, modes: &Modes, keyboard: &Keyboard) -> Vec<u8> {
        if self.action == Action::Release || self.composing {
            return Vec::new();
        }
        if let Some(sequence) = self.function(modes) {
            // With text, backspace, enter and escape stay with the text (an input method), unless it is a control.
            let ime = !self.text.is_empty() && matches!(self.key, Key::Backspace | Key::Enter | Key::Escape) && !self.control_text();
            if !ime {
                return sequence;
            }
            if self.key == Key::Backspace {
                return Vec::new();
            }
        }
        // modifyOtherKeys 2 takes a modified character first (ctrl+character too).
        let mut chars = self.text.chars();
        let single = chars.next().filter(|_| chars.next().is_none()).map(u32::from);
        if let (true, Some(point)) = (modes.modify_other_keys, single) {
            let mut mods = Mods(self.mods.0 & 15);
            if !keyboard.alt(self.mods) { mods.0 &= !Mods::ALT.0; }
            if (mods.0 != 0) && ((0x40..0x80).contains(&point) || mods.0 & !Mods::SHIFT.0 != 0 || point == 0x20) {
                return format!("\x1b[27;{};{point}~", 1 + mods.wire()).into_bytes();
            }
        }
        let alt = self.effective().has(Mods::ALT);
        if let Some(byte) = self.ctrl() {
            return if alt { vec![0x1B, byte] } else { vec![byte] };
        }
        // A translated Option key uses its unshifted scalar on macOS; other platforms prefix the complete text.
        let prefix = (alt && keyboard.alt(self.mods) && modes.alt_esc).then(|| {
            let text = if self.text.len() == 1 || !keyboard.macos && !self.text.is_empty() { self.text.clone() } else {
                char::from_u32(self.unshifted()).filter(|_| self.unshifted() > 0).map_or_else(|| self.text.clone(), |char| char.to_string())
            };
            (!text.is_empty()).then(|| [b"\x1b".as_slice(), text.as_bytes()].concat())
        }).flatten();
        if self.text.is_empty() {
            return prefix.unwrap_or_default();
        }
        if let (true, Some(mut point)) = (self.mods.has(Mods::CTRL), single) {
            // fixterms CSI u; shift counts only when the text isn't shifted.
            let mut mods = self.mods.wire() & 7;
            if (0x41..=0x5A).contains(&point) && mods & 1 != 0 {
                point += 0x20;
            }
            if self.unshifted() != point {
                mods &= !1;
            }
            return format!("\x1b[{point};{}u", mods + 1).into_bytes();
        }
        if let Some(bytes) = prefix {
            return bytes;
        }
        if keyboard.macos && self.mods.has(Mods::SUPER) { Vec::new() } else { self.text.clone().into_bytes() }
    }

    fn kitty(&self, flags: u8, keyboard: &Keyboard) -> Vec<u8> {
        let (events, alternates, all, associated) = (flags & 2 != 0, flags & 4 != 0, flags & 8 != 0, flags & 16 != 0);
        let binding = self.effective().0 & 15;
        if self.action == Action::Release && (!events || !all && matches!(self.key, Key::Enter | Key::Backspace | Key::Tab)) {
            return Vec::new();
        }
        let name = self.key.name();
        let entry = tables().kitty.iter().find(|(key, ..)| *key == name).map(|(_, code, last, modifier)| (*code, *last, *modifier))
            .or((self.unshifted() > 0).then(|| (self.unshifted(), b'u', false)));
        if self.composing && !entry.is_some_and(|(_, _, modifier)| modifier) { return Vec::new(); }
        if !self.text.is_empty() && matches!(self.key, Key::Enter | Key::Backspace) && !self.control_text() {
            return if self.key == Key::Enter { self.text.clone().into_bytes() } else { Vec::new() };
        }
        if !all {
            match self.key {
                Key::Enter if binding == 0 => return vec![b'\r'],
                Key::Tab if binding == 0 => return vec![b'\t'],
                Key::Backspace if binding == 0 => return vec![0x7F],
                _ if binding == 0 && self.action != Action::Release && !self.text.is_empty() && !self.text.chars().any(control) => {
                    return self.text.clone().into_bytes();
                }
                _ => {}
            }
        }
        let Some((code, last, modifier)) = entry else {
            return if self.action == Action::Release { Vec::new() } else { self.text.clone().into_bytes() };
        };
        // A modifier or lock key alone: reported with all keys only.
        if modifier && !all {
            return Vec::new();
        }
        let mods = u32::from(self.mods.wire());
        let event = if events { [1, 2, 3][self.action as usize] } else { 0 };
        // Alternates: shifted text and the independent physical base-layout key (keypad variants know theirs).
        let (first, single) = (self.text.chars().next().map(u32::from), self.text.chars().count() <= 1);
        let alternates = alternates && !char::from_u32(code).is_some_and(control);
        let shifted = first.filter(|point| alternates && *point != code && mods & 1 != 0);
        let base = self.base.or(self.key.base()).map(u32::from).filter(|base| alternates && *base != code && first != Some(*base) && single);
        let text: Vec<String> = if associated && event != 3 && mods & 0b11_1100 == 0 && !keyboard.alt(self.mods) {
            self.text.chars().filter(|char| !control(*char)).map(|char| u32::from(char).to_string()).collect()
        } else {
            Vec::new()
        };
        if last != b'u' && last != b'~' {
            let head = match (event, mods) {
                (1.., _) => format!("\x1b[1;{}:{event}", mods + 1),
                (_, 1..) => format!("\x1b[1;{}", mods + 1),
                _ => "\x1b[".into(),
            };
            return [head.into_bytes(), vec![last]].concat();
        }
        let mut out = format!("\x1b[{code}");
        if shifted.is_some() || base.is_some() {
            out += &format!(":{}", shifted.map_or(String::new(), |shifted| shifted.to_string()));
        }
        if let Some(base) = base {
            out += &format!(":{base}");
        }
        if event > 1 {
            out += &format!(";{}:{event}", mods + 1);
        } else if mods > 0 {
            out += &format!(";{}", mods + 1);
        }
        if !text.is_empty() {
            out += if event > 1 || mods > 0 { ";" } else { ";;" };
            out += &text.join(":");
        }
        [out.into_bytes(), vec![last]].concat()
    }
}

/// A key: the kitty keyboard protocol when the program set kitty flags, xterm's encoding otherwise.
pub fn key(event: &KeyEvent, modes: &Modes, keyboard: &Keyboard) -> Vec<u8> {
    if modes.kitty == 0 { event.legacy(modes, keyboard) } else { event.kitty(modes.kitty, keyboard) }
}
