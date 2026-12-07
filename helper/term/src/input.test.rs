use super::*;
use crate::fixture;
use crate::term::{Config, Term};

/// The user's input the recordings hold (keys, pastes, focus, mouse, as the app's terminal encoded them), encoded again
/// from the event each stands for, with the modes the programs had set at that moment: the same bytes.
#[test]
fn input_is_encoded_as_the_recorded_terminal_did() {
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for name in ["codex", "claude", "shell"] {
        let mut term: Option<Term> = None;
        for (index, record) in fixture::read(&format!("{name}.stream")).into_iter().enumerate() {
            match (record.kind.as_str(), &mut term) {
                ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Config::default() })),
                ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
                ("out", Some(term)) => drop(term.feed(&record.bytes)),
                ("in", Some(term)) => {
                    let modes = term.frame().display.modes;
                    let press = |key: Key| super::key(&KeyEvent { key, action: Action::Press, mods: Mods::default(), consumed: Mods::default(), text: String::new(), composing: false, base: None }, &modes, &Keyboard::default());
                    let bytes = record.bytes.as_slice();
                    let encoded = match bytes {
                        b"\x1b[A" | b"\x1bOA" => press(Key::Up),
                        b"\x1b[B" | b"\x1bOB" => press(Key::Down),
                        b"\x1b[C" | b"\x1bOC" => press(Key::Right),
                        b"\x1b[D" | b"\x1bOD" => press(Key::Left),
                        // A lone ESC while kitty flags were set is the app writing a byte (its interrupt), not a key.
                        b"\x1b[27u" => press(Key::Escape),
                        b"\r" => press(Key::Enter),
                        b"\x1b[I" => focus(true, &modes),
                        b"\x1b[O" => focus(false, &modes),
                        _ if bytes.starts_with(b"\x1b[200~") => paste(&bytes[6..bytes.len() - 6], &modes),
                        _ if bytes.starts_with(b"\x1b[<") => {
                            let text = String::from_utf8_lossy(&bytes[3..bytes.len() - 1]).into_owned();
                            let n: Vec<u16> = text.split(';').map(|part| part.parse().unwrap()).collect();
                            let button = [Some(Button::Left), Some(Button::Middle), Some(Button::Right), None][usize::from(n[0] & 3)];
                            let action = if n[0] & 32 != 0 { Action::Repeat } else if bytes.ends_with(b"m") { Action::Release } else { Action::Press };
                            mouse(&Mouse { action, button, mods: Mods::default(), cell: (n[1] - 1, n[2] - 1), pixel: (0, 0) }, &modes)
                        }
                        _ => continue,
                    };
                    got.push((name, index, String::from_utf8_lossy(&encoded).into_owned()));
                    want.push((name, index, String::from_utf8_lossy(bytes).into_owned()));
                }
                _ => {}
            }
        }
    }
    assert_eq!(got, want);
}

/// Ghostty's key encoding for the keys and modifiers its tables cover, in the modes that change it (legacy, application
/// cursor and keypad keys with mode 1035 off and on, modifyOtherKeys, kitty flags), against what xterm's and kitty's
/// documents give (the comparison tool checks every key, modifier set and mode against libghostty-vt's encoder).
#[test]
fn keys_follow_xterm_and_kitty() {
    let event = |key: Key, mods: Mods, text: &str| KeyEvent { key, action: Action::Press, mods, consumed: Mods::default(), text: text.into(), composing: false, base: match key { Key::Char(c) if c.is_ascii() => Some(c), _ => None } };
    let cursor = Modes { cursor_keys: true, ..Modes::default() };
    let kitty = Modes { kitty: 1, ..Modes::default() };
    let all = Modes { kitty: 8, ..Modes::default() };
    let cases: Vec<(KeyEvent, Modes)> = vec![
        (event(Key::Up, Mods::default(), ""), Modes::default()),
        (event(Key::Up, Mods::default(), ""), cursor),
        (event(Key::Up, Mods::SHIFT, ""), cursor),
        (event(Key::F(1), Mods::default(), ""), Modes::default()),
        (event(Key::F(5), Mods::CTRL, ""), Modes::default()),
        (event(Key::Delete, Mods::default(), ""), Modes::default()),
        (event(Key::Char('c'), Mods::CTRL, ""), Modes::default()),
        (event(Key::Char('x'), Mods::ALT, "x"), Modes { alt_esc: true, ..Modes::default() }),
        (event(Key::Enter, Mods::SHIFT, ""), Modes::default()),
        (event(Key::Escape, Mods::default(), ""), kitty),
        (event(Key::Char('a'), Mods::default(), "a"), kitty),
        (event(Key::Char('a'), Mods::CTRL, ""), kitty),
        (event(Key::Char('a'), Mods::default(), "a"), all),
        (event(Key::Enter, Mods::default(), ""), all),
        (event(Key::Pad(Pad::Digit(1)), Mods::default(), "1"), Modes { keypad: true, ..Modes::default() }),
        (event(Key::Pad(Pad::Digit(1)), Mods::default(), "1"), Modes { keypad: true, numlock: true, ..Modes::default() }),
        (event(Key::F(13), Mods::default(), ""), kitty),
        (event(Key::ShiftLeft, Mods::SHIFT, ""), kitty),
        (event(Key::ShiftLeft, Mods::SHIFT, ""), all),
        (event(Key::Pad(Pad::Digit(0)), Mods::default(), ""), Modes { kitty: 5, ..Modes::default() }),
    ];
    let got: Vec<String> = cases.iter().map(|(event, modes)| String::from_utf8_lossy(&key(event, modes, &Keyboard::default())).into_owned()).collect();
    assert_eq!(got, [
        "\x1b[A", "\x1bOA", "\x1b[1;2A", "\x1bOP", "\x1b[15;5~", "\x1b[3~", "\x03", "\x1bx", "\x1b[27;2;13~",
        "\x1b[27u", "a", "\x1b[97;5u", "\x1b[97u", "\x1b[13u", "\x1bOq", "1", "\x1b[57376u", "", "\x1b[57441;2u", "\x1b[57399::48u",
    ]);
}

/// Named upstream macOS assertions and all Option-side policies over the same events; composition never leaks preedit.
#[test]
fn keyboards_follow_platform_and_composition() {
    let mut event = KeyEvent { key: Key::Char('\0'), action: Action::Press, mods: Mods::default(), consumed: Mods::default(), text: String::new(), composing: false, base: None };
    let (mut name, mut modes, mut keyboard) = (String::new(), Modes::default(), Keyboard::default());
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for record in fixture::read("keys.stream") {
        match record.kind.as_str() {
            "case" => name = record.words.join(" "),
            "key" => {
                event.key = if record.words[0] == "shift" { Key::ShiftLeft } else { Key::Char(char::from_u32(record.number(0) as u32).unwrap()) };
                event.base = (record.number(1) != 0).then(|| char::from_u32(record.number(1) as u32).unwrap());
                event.mods = Mods(record.number(2) as u16);
                event.consumed = Mods(record.number(3) as u16);
                event.composing = record.number(4) != 0;
                modes = Modes { alt_esc: true, kitty: record.number(5) as u8, modify_other_keys: record.number(6) != 0, ..Modes::default() };
                keyboard = Keyboard { macos: record.number(7) != 0, alt: [Alt::None, Alt::Both, Alt::Left, Alt::Right][record.number(8)] };
            }
            "text" => event.text = String::from_utf8(record.bytes).unwrap(),
            "in" => { got.push((name.clone(), key(&event, &modes, &keyboard))); want.push((name.clone(), record.bytes)); }
            _ => panic!("unexpected keyboard fixture record"),
        }
    }
    assert_eq!(got, want);
}
