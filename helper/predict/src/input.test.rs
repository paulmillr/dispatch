use super::{Action, decode};
use term::{Action as Press, Key, KeyEvent, Keyboard, Modes, Mods, key, paste};

/// Keys as Dispatch's terminal encodes them for these modes.
fn typed(keys: &[(Key, Mods)], modes: &Modes) -> Vec<Vec<u8>> {
    keys.iter().map(|&(k, mods)| {
        let text = match k {
            Key::Char(c) if !mods.has(Mods::CTRL) => c.to_string(),
            _ => String::new(),
        };
        key(&KeyEvent { key: k, action: Press::Press, mods, consumed: Mods::default(), text, composing: false, base: match k { Key::Char(c) if c.is_ascii() => Some(c), _ => None } }, modes, &Keyboard::default())
    }).collect()
}

#[test]
fn keys_in_every_cursor_key_mode() {
    let none = Mods::default();
    let keys = [
        (Key::Char('a'), none), (Key::Char('日'), none), (Key::Char('é'), none), (Key::Backspace, none), (Key::Left, none),
        (Key::Right, none), (Key::Delete, none), (Key::Enter, none), (Key::Tab, none), (Key::Up, none), (Key::Down, none),
        (Key::Home, none), (Key::End, none), (Key::Escape, none), (Key::Char('c'), Mods::CTRL), (Key::Char('b'), Mods::ALT),
        (Key::Left, Mods::CTRL), (Key::F(5), none), (Key::Char(' '), none),
    ];
    let expected = vec![
        vec![Action::Text("a".into())], vec![Action::Text("日".into())], vec![Action::Text("é".into())], vec![Action::Back],
        vec![Action::Left], vec![Action::Right], vec![Action::Delete], vec![Action::Barrier], vec![Action::Barrier],
        vec![Action::Barrier], vec![Action::Barrier], vec![Action::Barrier], vec![Action::Barrier], vec![Action::Barrier],
        vec![Action::Barrier], vec![Action::Barrier], vec![Action::Barrier], vec![Action::Barrier], vec![Action::Text(" ".into())],
    ];
    for cursor_keys in [false, true] {
        // Alt sends ESC: the terminal's default (?1036).
        let modes = Modes { cursor_keys, alt_esc: true, ..Modes::default() };
        let found: Vec<Vec<Action>> = typed(&keys, &modes).iter().map(|bytes| decode(bytes)).collect();
        assert_eq!(found, expected, "cursor keys {cursor_keys}");
    }
}

#[test]
fn several_keys_at_once_and_pastes() {
    let all: Vec<u8> = typed(&[(Key::Char('l'), Mods::default()), (Key::Char('s'), Mods::default()), (Key::Enter, Mods::default()),
        (Key::Up, Mods::default()), (Key::Char('x'), Mods::default())], &Modes::default()).concat();
    assert_eq!(decode(&all), vec![Action::Text("ls".into()), Action::Barrier, Action::Text("x".into())]);
    let text = "echo 1\techo 2\nnext";
    let bracketed = paste(text.as_bytes(), &Modes { bracketed_paste: true, ..Modes::default() });
    let plain = paste(text.as_bytes(), &Modes::default());
    // Tab and the line break stay in a paste (the terminal strips other controls): a line editor completes or breaks.
    let expected = vec![Action::Text("echo 1".into()), Action::Barrier, Action::Text("echo 2".into()), Action::Barrier, Action::Text("next".into())];
    assert_eq!((decode(&bracketed), decode(&plain)), (expected.clone(), expected));
}

#[test]
fn bytes_that_are_not_keys_are_barriers() {
    let cut = [&b"ab\x1b["[..], b"\x1b", b"\xe6\x97", b"a\xff", b"\x1bO", b"\x1b[1;2", "\u{85}".as_bytes()];
    let found: Vec<Vec<Action>> = cut.iter().map(|bytes| decode(bytes)).collect();
    let text = |t: &str| Action::Text(t.into());
    assert_eq!(found, vec![vec![text("ab"), Action::Barrier], vec![Action::Barrier], vec![Action::Barrier],
        vec![text("a"), Action::Barrier], vec![Action::Barrier], vec![Action::Barrier], vec![Action::Barrier]]);
}

#[test]
fn write_log_suffixes_duplicates_and_gaps() {
    use super::History;
    use crate::{Input, Write};
    let mut history = History::default();
    let writes = [Write { own: true, end: 3 }, Write { own: false, end: 8 }];
    let mut found = Vec::new();
    for _ in 0..2 {
        let changed = history.observe(Input { start: 0, written: 3, writes: &writes });
        found.push((changed, history.clone()));
    }
    let changed = history.observe(Input { start: 4, written: 7, writes: &[Write { own: true, end: 7 }] });
    found.push((changed, history.clone()));
    let changed = history.observe(Input { start: 0, written: 3, writes: &writes });
    found.push((changed, history));
    assert_eq!(found, vec![
        (Some(true), History { end: 2, other: 2, gap: 0, written: 3 }),
        (Some(false), History { end: 2, other: 2, gap: 0, written: 3 }),
        (Some(true), History { end: 5, other: 2, gap: 4, written: 7 }),
        (None, History { end: 5, other: 2, gap: 4, written: 7 }),
    ]);
}
