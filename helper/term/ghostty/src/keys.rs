//! Key encoding against libghostty-vt's key encoder: every key this crate names (the character keys of a US layout
//! and two of other layouts, every named key), with every set of modifiers and locks, each action, without text and
//! with the text a platform gives, in modes drawn at random (cursor and keypad application modes, mode 1035, alt sends
//! ESC, modifyOtherKeys, DECBKM, kitty flags). Prints the count of events that differ and the first of them.
//! Composition, physical base-layout keys and both modifier sides are included. The policy explicitly selects this
//! library's non-macOS behavior, so every encoded byte is compared without platform exemptions.

use dispatch_protocol_term::{Action, Key, KeyEvent, Keyboard, Modes, Mods, Pad, key};
use std::ffi::c_void;

unsafe extern "C" {
    fn ghostty_key_encoder_new(allocator: *const c_void, encoder: *mut *mut c_void) -> i32;
    fn ghostty_key_encoder_setopt(encoder: *mut c_void, option: i32, value: *const c_void);
    fn ghostty_key_encoder_encode(encoder: *mut c_void, event: *mut c_void, out: *mut u8, size: usize, written: *mut usize) -> i32;
    fn ghostty_key_event_new(allocator: *const c_void, event: *mut *mut c_void) -> i32;
    fn ghostty_key_event_set_action(event: *mut c_void, action: i32);
    fn ghostty_key_event_set_key(event: *mut c_void, key: i32);
    fn ghostty_key_event_set_mods(event: *mut c_void, mods: u16);
    fn ghostty_key_event_set_consumed_mods(event: *mut c_void, mods: u16);
    fn ghostty_key_event_set_composing(event: *mut c_void, composing: bool);
    fn ghostty_key_event_set_utf8(event: *mut c_void, utf8: *const u8, len: usize);
    fn ghostty_key_event_set_unshifted_codepoint(event: *mut c_void, codepoint: u32);
}

/// GhosttyKey's names (lowercase), in its order (the value is the place).
fn names() -> Vec<String> {
    let header = include_str!(concat!(env!("GHOSTTY_VT"), "/include/ghostty/vt/key/event.h"));
    let body = &header[header.find("GHOSTTY_KEY_UNIDENTIFIED = 0").unwrap()..header.find("GHOSTTY_KEY_MAX_VALUE").unwrap()];
    body.lines().filter_map(|line| line.trim().strip_prefix("GHOSTTY_KEY_")).map(|name| name.split([',', ' ']).next().unwrap().to_lowercase()).collect()
}

/// The keys compared: this crate's key, Ghostty's name for it, its unshifted character (0: none), the text it gives
/// without and with shift (empty: none).
fn keys() -> Vec<(Key, String, u32, Option<char>, String, String)> {
    let mut out = Vec::new();
    let us = [('`', "backquote", '~'), ('\\', "backslash", '|'), ('[', "bracket_left", '{'), (']', "bracket_right", '}'), (',', "comma", '<'),
        ('=', "equal", '+'), ('-', "minus", '_'), ('.', "period", '>'), ('\'', "quote", '"'), (';', "semicolon", ':'), ('/', "slash", '?'), (' ', "space", ' ')];
    for (char, name, shifted) in us {
        out.push((Key::Char(char), name.to_string(), u32::from(char), Some(char), char.to_string(), shifted.to_string()));
    }
    for (digit, shifted) in "0123456789".chars().zip(")!@#$%^&*(".chars()) {
        out.push((Key::Char(digit), format!("digit_{digit}"), u32::from(digit), Some(digit), digit.to_string(), shifted.to_string()));
    }
    for letter in 'a'..='z' {
        out.push((Key::Char(letter), letter.to_string(), u32::from(letter), Some(letter), letter.to_string(), letter.to_ascii_uppercase().to_string()));
    }
    for (char, shifted) in [('é', 'É'), ('ф', 'Ф')] {
        out.push((Key::Char(char), "unidentified".into(), u32::from(char), None, char.to_string(), shifted.to_string()));
    }
    let named = |key: Key, name: &str, text: &str| (key, name.to_string(), 0, None, text.to_string(), text.to_string());
    out.extend([
        named(Key::Enter, "enter", "\r"), named(Key::Tab, "tab", "\t"), named(Key::Backspace, "backspace", "\x7f"), named(Key::Escape, "escape", "\x1b"),
        named(Key::Insert, "insert", ""), named(Key::Delete, "delete", ""), named(Key::Home, "home", ""), named(Key::End, "end", ""),
        named(Key::PageUp, "page_up", ""), named(Key::PageDown, "page_down", ""), named(Key::Up, "arrow_up", ""), named(Key::Down, "arrow_down", ""),
        named(Key::Left, "arrow_left", ""), named(Key::Right, "arrow_right", ""), named(Key::Help, "help", ""), named(Key::Menu, "context_menu", ""),
        named(Key::CapsLock, "caps_lock", ""), named(Key::NumLock, "num_lock", ""), named(Key::ScrollLock, "scroll_lock", ""),
        named(Key::PrintScreen, "print_screen", ""), named(Key::Pause, "pause", ""), named(Key::ShiftLeft, "shift_left", ""),
        named(Key::ShiftRight, "shift_right", ""), named(Key::ControlLeft, "control_left", ""), named(Key::ControlRight, "control_right", ""),
        named(Key::AltLeft, "alt_left", ""), named(Key::AltRight, "alt_right", ""), named(Key::SuperLeft, "meta_left", ""),
        named(Key::SuperRight, "meta_right", ""),
    ]);
    out.extend((1..=25).map(|n| named(Key::F(n), &format!("f{n}"), "")));
    out.extend((0..10).map(|n| named(Key::Pad(Pad::Digit(n)), &format!("numpad_{n}"), &n.to_string())));
    for (pad, name, text) in [
        (Pad::Decimal, "decimal", "."), (Pad::Divide, "divide", "/"), (Pad::Multiply, "multiply", "*"), (Pad::Subtract, "subtract", "-"),
        (Pad::Add, "add", "+"), (Pad::Enter, "enter", "\r"), (Pad::Equal, "equal", "="), (Pad::Separator, "separator", ","), (Pad::Up, "up", ""),
        (Pad::Down, "down", ""), (Pad::Left, "left", ""), (Pad::Right, "right", ""), (Pad::Begin, "begin", ""), (Pad::Home, "home", ""),
        (Pad::End, "end", ""), (Pad::Insert, "insert", ""), (Pad::Delete, "delete", ""), (Pad::PageUp, "page_up", ""), (Pad::PageDown, "page_down", ""),
    ] {
        out.push(named(Key::Pad(pad), &format!("numpad_{name}"), text));
    }
    out.extend([
        (Key::Char('ф'), "a".into(), u32::from('ф'), Some('a'), "ф".into(), "Ф".into()),
        (Key::Char('é'), "digit_2".into(), u32::from('é'), Some('2'), "é".into(), "É".into()),
        (Key::Char('a'), "unidentified".into(), u32::from('a'), None, "a".into(), "A".into()),
    ]);
    out
}

pub fn compare() {
    let names = names();
    let (mut encoder, mut event) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: the C API as its headers declare it; a null allocator is the default one.
    unsafe {
        assert_eq!(ghostty_key_encoder_new(std::ptr::null(), &mut encoder), 0);
        assert_eq!(ghostty_key_event_new(std::ptr::null(), &mut event), 0);
    }
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut random = move || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545F4914F6CDD1D) >> 11
    };
    let (mut count, mut differ, mut wrong) = (0usize, 0usize, Vec::new());
    for (crate_key, name, unshifted, base, text, shifted) in keys() {
        let code = names.iter().position(|each| *each == name).unwrap_or_else(|| panic!("{name}: not a GhosttyKey")) as i32;
        for mods in 0u8..64 {
            let shift = mods & 1 != 0;
            // No text; the text the key gives (shifted with shift, which it consumes); with ctrl a control character.
            let mut texts = vec![(String::new(), 0u8), (if shift { shifted.clone() } else { text.clone() }, if shift { 1 } else { 0 })];
            if let (Key::Char(letter @ 'a'..='z'), true) = (crate_key, mods & 2 != 0) {
                texts.push((char::from(letter as u8 & 0x1F).to_string(), 2));
            }
            texts.dedup();
            for (text, consumed) in texts {
                for action in [Action::Release, Action::Press, Action::Repeat] {
                    for _ in 0..4 {
                        let bits = random();
                        let kitty = if bits & 1 == 0 { 0 } else { (bits >> 1 & 31) as u8 };
                        let on = |bit: u32| bits >> (8 + bit) & 1 != 0;
                        let modes = Modes {
                            cursor_keys: on(0), keypad: on(1), numlock: on(2), alt_esc: on(3), modify_other_keys: on(4), backarrow: on(5), kitty,
                            ..Modes::default()
                        };
                        for (composing, side) in [(false, 0u16), (false, 0x3c0), (true, 0), (true, 0x3c0)] {
                            let mods = u16::from(mods) | side;
                            let mine = key(&KeyEvent { key: crate_key, action, mods: Mods(mods), consumed: Mods(u16::from(consumed)), text: text.clone(), composing, base }, &modes, &Keyboard { macos: false, ..Keyboard::default() });
                            let mut out = [0u8; 128];
                            let mut written = 0usize;
                            // SAFETY: as above; options take a bool or the kitty flags byte; the event's text is copied.
                            unsafe {
                                for (option, value) in [(0, modes.cursor_keys), (1, modes.keypad), (2, modes.numlock), (3, modes.alt_esc), (4, modes.modify_other_keys), (7, modes.backarrow)] {
                                    ghostty_key_encoder_setopt(encoder, option, (&value as *const bool).cast());
                                }
                                ghostty_key_encoder_setopt(encoder, 5, (&kitty as *const u8).cast());
                                ghostty_key_event_set_action(event, [0, 1, 2][[Action::Release, Action::Press, Action::Repeat].iter().position(|each| *each == action).unwrap()]);
                                ghostty_key_event_set_key(event, code);
                                ghostty_key_event_set_mods(event, mods);
                                ghostty_key_event_set_consumed_mods(event, u16::from(consumed));
                                ghostty_key_event_set_composing(event, composing);
                                ghostty_key_event_set_utf8(event, text.as_ptr(), text.len());
                                ghostty_key_event_set_unshifted_codepoint(event, unshifted);
                                assert_eq!(ghostty_key_encoder_encode(encoder, event, out.as_mut_ptr(), out.len(), &mut written), 0);
                            }
                            count += 1;
                            if mine != out[..written] {
                                differ += 1;
                                if wrong.len() < 60 { wrong.push(format!("{name} mods {mods} consumed {consumed} composing {composing} text {text:?} {action:?} kitty {kitty} cursor {} keypad {} numlock {} alt_esc {} other {} backarrow {}: mine {:?} ghostty {:?}",
                                    u8::from(modes.cursor_keys), u8::from(modes.keypad), u8::from(modes.numlock), u8::from(modes.alt_esc), u8::from(modes.modify_other_keys), u8::from(modes.backarrow),
                                    String::from_utf8_lossy(&mine), String::from_utf8_lossy(&out[..written]))); }
                            }
                        }
                    }
                }
            }
        }
    }
    println!("key events {count} differ {differ}");
    for line in wrong.iter().take(60) {
        println!("{line}");
    }
    assert_eq!(differ, 0);
}
