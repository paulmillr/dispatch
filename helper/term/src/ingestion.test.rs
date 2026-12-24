//! Ghostty 1.4 cases from upstream's TerminalChecksumTests and TerminalFastPathTests, at the PTY parser owner.

use crate::{Color, Config, Style, Term, Unit, flag};

fn terminal() -> Term {
    Term::new(Config { cols: 10, rows: 5, checksum: Some(0), ..Config::default() })
}

fn feed(term: &mut Term, text: &str) -> Vec<u8> {
    term.feed(text.as_bytes())
}

fn sum(term: &mut Term, rectangle: &str, flags: u8) -> u16 {
    let reply = feed(term, &format!("\x1b[{flags}#y\x1b[9;1;{rectangle}*y"));
    assert_eq!(reply.len(), 11, "{reply:?}");
    assert_eq!(&reply[..5], b"\x1bP9!~");
    assert_eq!(&reply[9..], b"\x1b\\");
    u16::from_str_radix(std::str::from_utf8(&reply[5..9]).unwrap(), 16).unwrap()
}

#[test]
fn checksum_replies_only_when_allowed_and_reset_restores_dec() {
    let mut off = Term::new(Config::default());
    assert_eq!(feed(&mut off, "hello\x1b[1#y\x1b[1;1;1;1;1;5*y"), b"");
    let mut t = terminal();
    assert_eq!(feed(&mut t, "hello\x1b[3;1;1;1;1;5*y"), b"\x1bP3!~FDEC\x1b\\");
    assert_eq!(feed(&mut t, "\x1b[1#y\x1b[4;1;1;1;1;5*y"), b"\x1bP4!~0214\x1b\\");
    assert_eq!(feed(&mut t, "\x1bchello\x1b[5;1;1;1;1;5*y"), b"\x1bP5!~FDEC\x1b\\");
    assert_eq!(feed(&mut t, "\x1b[1;1;1;1;1;1;1*y\x1b[1;1;1;1;1;1y\x1b[1;1;1;1;1;1\"y"), b"");
    assert_eq!(feed(&mut t, "\x1b[1;2#y\x1b[6;1;1;1;1;5*y"), b"\x1bP6!~FDEC\x1b\\");
}

#[test]
fn checksum_blanks_undrawn_cells_bounds_and_origin() {
    let mut t = terminal();
    feed(&mut t, "a b");
    assert_eq!(sum(&mut t, "1;;1", 1), 0x61 + 0x62);
    assert_eq!(sum(&mut t, "1;;1", 1 | 4), 0x61 + 0x62 + 0x20 * 8);
    assert_eq!(sum(&mut t, "1;;1", 1 | 8), 0x61 + 0x62);
    let mut t = terminal();
    feed(&mut t, " a\r\n b");
    assert_eq!(sum(&mut t, "", 1), 0x20 + 0x61 + 0x62);
    let mut t = terminal();
    feed(&mut t, "abc");
    assert_eq!(sum(&mut t, ";3;;2", 0), 0);
    let mut t = terminal();
    feed(&mut t, "abc\r\ndef\r\nghi");
    assert_eq!(sum(&mut t, "2;2;3;3", 1), 0x65 + 0x66 + 0x68 + 0x69);
    assert_eq!(sum(&mut t, "2;2;99;99", 1), 0x65 + 0x66 + 0x68 + 0x69);
    let mut t = terminal();
    feed(&mut t, "\x1b[2;4r\x1b[?6h\x1b[1;1Hx\x1b[H");
    assert_eq!(sum(&mut t, "1;1;1;1", 1), 0x78);
}

#[test]
fn checksum_attributes_characters_and_graphemes() {
    let mut t = terminal();
    feed(&mut t, "\x1b[1;4ma\x1b[0;7;5m \x1b[0;8m\x1b[1\"qb\x1b[0\"q");
    assert_eq!(sum(&mut t, "1;;1", 1), 0x61 + 0x80 + 0x10 + 0x20 + 0x20 + 0x40 + 0x62 + 0x08 + 0x04);
    assert_eq!(sum(&mut t, "1;;1", 1 | 2), 0x61 + 0x62);
    let mut t = terminal();
    feed(&mut t, "a\x1b[3m ");
    assert_eq!(sum(&mut t, "1;;1", 1), 0x61 + 0x20);
    let mut t = terminal();
    feed(&mut t, "é€");
    assert_eq!(sum(&mut t, "1;;1", 1), 0x69 + 0x1b);
    assert_eq!(sum(&mut t, "1;;1", 1 | 16), 0xe9 + 0x20ac);
    let mut t = terminal();
    feed(&mut t, "橋");
    assert_eq!(sum(&mut t, "1;;1", 1), 0x1b + 0x1b);
    assert_eq!(sum(&mut t, "1;;1", 1 | 16), 0x6a4b);
    let mut t = terminal();
    feed(&mut t, "\x1b[?2027he\u{301}");
    assert_eq!(sum(&mut t, "1;;1;1", 1), 0x65);
    assert_eq!(sum(&mut t, "1;;1;1", 1 | 4), 0x65 + 0x301);
    assert_eq!(sum(&mut t, "1;;1;1", 1 | 4 | 16), 0x65);
}

#[test]
fn sgr_direct_colour_forms_and_malformed_parameters() {
    let fg = |c| Style { fg: c, ..Style::default() };
    let flags = |f| Style { flags: f, ..Style::default() };
    let cases = [
        ("38;2;1;2;3", fg(Color::Rgb(1, 2, 3))),
        ("38:2:1:2:3", fg(Color::Rgb(1, 2, 3))),
        ("38:2::1:2:3", fg(Color::Rgb(1, 2, 3))),
        ("38:2:9:1:2:3", fg(Color::Rgb(1, 2, 3))),
        ("48:2:1:2:3;1", Style { bg: Color::Rgb(1, 2, 3), flags: flag::BOLD, ..Style::default() }),
        ("58:2::4:5:6;3", Style { underline_color: Color::Rgb(4, 5, 6), flags: flag::ITALIC, ..Style::default() }),
        ("38;2;300;400;500", fg(Color::Rgb(44, 144, 244))),
        ("1;38:2:1:2:3:4:5;3", flags(flag::BOLD | flag::ITALIC)),
        ("38:2:1:2;3", flags(flag::ITALIC)),
        ("38:2:1;3", flags(flag::ITALIC)),
        ("38;2;1;2", flags(flag::FAINT | flag::BOLD)),
        ("38;2", flags(flag::FAINT)),
        ("38;5;200;1", Style { flags: flag::BOLD, ..fg(Color::Index(200)) }),
        ("38:5:200", fg(Color::Index(200))),
        ("48;5", flags(flag::BLINK)),
        ("58;5;7", Style { underline_color: Color::Index(7), ..Style::default() }),
        ("4:3", flags(3 << 8)),
        ("4:3:1;9", flags(flag::STRIKE)),
        ("1;;3", flags(flag::ITALIC)),
        ("1:2;3", flags(flag::ITALIC)),
    ];
    for (params, expected) in cases {
        let mut t = terminal();
        feed(&mut t, &format!("\x1b[{params}mX"));
        let line = t.line(0);
        assert_eq!(line.attr(line.cells[0]).style, expected, "{params}");
    }
}

fn text(t: &Term, row: u16) -> String {
    let line = t.line(usize::from(row));
    line.cells.iter().map(|cell| if cell.text == 0 { " ".into() } else { line.text(*cell) }).collect::<String>().trim_end().into()
}

fn same(a: &Term, b: &Term) {
    assert_eq!(a.snapshot().view(), b.snapshot().view());
    let rows = |t: &Term| t.scrollback(0).filter_map(|u| match u { Unit::Scrollback { line, .. } => Some(line), _ => None }).collect::<Vec<_>>();
    assert_eq!(rows(a), rows(b));
}

#[test]
fn rejected_osc_payloads_end_at_their_terminators_in_every_chunking() {
    let x = "x".repeat(20_000);
    let past = "t".repeat(3000) + "\x08\x05é界";
    let rejected = [format!("6;{x}"), "999;abc".into(), "abc;def".into(), "3;x".into(), format!("2;{past}"), format!("0;{past}"),
        format!("7;file://host.test/{past}"), format!("8;;http://example.test/{past}"), "7501;".to_owned() + &"p".repeat(5000) + "\x08\x05",
        format!("6;\x05\x08\x1f\x7fé{x}")];
    let mut random = crate::fixture::Random(0x05c);
    for payload in rejected {
        for end in ["\x07", "\x1b\\", "\x18", "\x1a", "\x1b[1m"] {
            let bytes = format!("xy\x1b]{payload}{end}AB\x1b]2;ok\x07").into_bytes();
            let mut whole = terminal();
            assert!(whole.feed(&bytes).is_empty());
            assert_eq!(text(&whole, 0), "xyAB", "{end:?} {:?}", &payload[..3]);
            assert_eq!(whole.snapshot().meta.title, "ok");
            let splits: Vec<_> = if bytes.len() < 64 { (1..bytes.len()).collect() } else { (0..6).map(|_| 1 + random.below((bytes.len() - 1) as u64) as usize).collect() };
            for split in splits {
                let mut cut = terminal();
                assert!(cut.feed(&bytes[..split]).is_empty());
                assert!(cut.feed(&bytes[split..]).is_empty());
                same(&whole, &cut);
            }
            let mut bytewise = terminal();
            for byte in bytes { assert!(bytewise.feed(&[byte]).is_empty()); }
            same(&whole, &bytewise);
        }
    }
}

#[test]
fn region_scrolling_matches_a_row_model() {
    for (cols, rows, budget, alternate) in [(8, 9, 50_000_000, false), (1000, 100, 2_000_000, false), (1000, 100, 0, false),
        (1000, 100, 0, true), (8, 9, 0, true), (8, 1, 50_000_000, false), (1000, 1, 0, false)] {
        let mut t = Term::new(Config { cols, rows, scrollback: budget, ..Config::default() });
        if alternate { feed(&mut t, "\x1b[?1049h"); }
        let mut model = vec![String::new(); rows as usize];
        let mut label = 0;
        let write = |t: &mut Term, model: &mut Vec<String>, label: &mut u32, y: usize| {
            *label += 1;
            model[y] = format!("R{label}");
            feed(t, &format!("\x1b[{};1H{}\x1b[K\x1b[{};{cols}H#", y + 1, model[y], y + 1));
        };
        for y in 0..rows as usize { write(&mut t, &mut model, &mut label, y); }
        let (mut top, mut bottom) = (0, rows as usize - 1);
        let mut random = crate::fixture::Random(u64::from(cols) * u64::from(rows) + u64::from(alternate));
        for step in 0..300 {
            let (op, mut from, mut count, mut down) = (random.below(10), top, 1, false);
            match op {
                0 if rows > 1 => {
                    top = random.below(u64::from(rows - 1)) as usize;
                    bottom = top + 1 + random.below((rows as usize - top - 1) as u64) as usize;
                    feed(&mut t, &format!("\x1b[{};{}r", top + 1, bottom + 1));
                    continue;
                }
                1 | 7 => {
                    count = if op == 7 { 1 + random.below(u64::from(rows) + 1) as usize } else { 1 };
                    for _ in 0..count {
                        if random.below(2) == 0 { write(&mut t, &mut model, &mut label, bottom); }
                        feed(&mut t, &format!("\x1b[{};1H\n", bottom + 1));
                        model.remove(top); model.insert(bottom, String::new());
                    }
                    count = 0;
                }
                2 => { down = true; feed(&mut t, &format!("\x1b[{};1H\x1bM", top + 1)); }
                3 | 4 => {
                    let n = random.below(5) as usize;
                    count = n; down = op == 4;
                    feed(&mut t, &format!("\x1b[{n}{}", if down { 'T' } else { 'S' }));
                }
                5 | 6 => {
                    from = top + random.below((bottom - top + 1) as u64) as usize;
                    count = 1 + random.below(4) as usize; down = op == 5;
                    feed(&mut t, &format!("\x1b[{};1H\x1b[{count}{}", from + 1, if down { 'L' } else { 'M' }));
                }
                _ => { write(&mut t, &mut model, &mut label, random.below(u64::from(rows)) as usize); count = 0; }
            }
            for _ in 0..count.min(bottom - from + 1) {
                if down { model.remove(bottom); model.insert(from, String::new()); }
                else { model.remove(from); model.insert(bottom, String::new()); }
            }
            let actual: Vec<_> = (0..rows).map(|y| {
                let row = text(&t, y);
                if row.is_empty() { String::new() } else { format!("{}#", row[..row.len().min(7)].trim_end()) }
            }).collect();
            let expected: Vec<_> = model.iter().map(|s| if s.is_empty() { String::new() } else { format!("{s}#") }).collect();
            assert_eq!(actual, expected, "{cols}x{rows} alternate {alternate} step {step} op {op}");
        }
    }
}

#[test]
fn rep_matches_printing_one_character_at_a_time() {
    for (cols, rows) in [(80, 24), (10, 4), (5, 2), (2, 2), (1, 3)] {
        let mut one = Term::new(Config { cols, rows, ..Config::default() });
        let mut batched = one.clone();
        let mut random = crate::fixture::Random(0xc0ffee);
        let chars = ['a', 'é', '界', '😀', '\u{301}', '─', 'ｗ'];
        let escapes = ["\r\n", "\x1b[1m", "\x1b[m", "\x1b[48:2::1:2:3m", "\x1b[4h", "\x1b[4l", "\x1b[?7l", "\x1b[?7h",
            "\x1b[?2027h", "\x1b[?2027l", "\x1b[?1049h", "\x1b[?1049l", "\x1b[2J", "\x1b[K", "\x1b(0", "\x1b(B",
            "\x1b]8;;http://example.test/0\x1b\\", "\x1b]8;;\x1b\\"];
        for _ in 0..200 {
            match random.below(4) {
                0 | 1 => {
                    let character = chars[random.below(chars.len() as u64) as usize];
                    let string = character.to_string();
                    feed(&mut one, &string); feed(&mut batched, &string);
                }
                2 => {
                    let counts = [0, 1, 2, cols as usize - 1, cols as usize, cols as usize + 1, 4095, 4096, 4097, 9000];
                    let n = counts[random.below(counts.len() as u64) as usize];
                    if let Some(c) = one.previous { for _ in 0..n.max(1) { one.print_char(c); } }
                    one.commit();
                    feed(&mut batched, &format!("\x1b[{n}b"));
                }
                _ => {
                    let escape = escapes[random.below(escapes.len() as u64) as usize];
                    feed(&mut one, escape); feed(&mut batched, escape);
                }
            }
            same(&one, &batched);
        }
    }
}

#[test]
fn random_chunking_keeps_terminal_state_and_replies() {
    let mut random = crate::fixture::Random(0xd15a7c);
    let pieces = ["\x1b[38:2::1:2:3m", "\x1b[38;2;9;8;7m", "\x1b[38:2:1:2;3m", "\x1b[4:3m", "\x1b[1;;3m",
        "a\x1b[80b", "界\x1b[81b", "é\u{301}\x1b[300b", "\x1b]999;ignored\x18", "\x1b]8;;http://example.test/\x1b\\",
        "\x1b[2;7r\x1b[7;1H\n\n\x1bM\x1b[3L", "\x1b[?1049h", "\x1b[?1049l", "\x1b[r", "\x1b[4h", "\x1b[4l",
        "\x1b[?7h", "\x1b[?7l", "\x1b[6n", "\x1b[c", "\x1bP$qm\x1b\\", "\x1b[?6n", "\x1b[5n", "text é\u{301} 界\r\n"];
    let mut stream = Vec::new();
    while stream.len() < 400_000 {
        if random.below(9) == 0 { stream.extend_from_slice(&[0xe2, 0x82]); }
        else { stream.extend_from_slice(pieces[random.below(pieces.len() as u64) as usize].as_bytes()); }
    }
    for (cols, rows) in [(80, 24), (7, 5)] {
        let mut whole = Term::new(Config { cols, rows, ..Config::default() });
        let replies = whole.feed(&stream);
        assert!(!replies.is_empty());
        for max in [1, 3, 17, 300, 70_000] {
            let mut cut = Term::new(Config { cols, rows, ..Config::default() });
            let (mut at, mut got) = (0, Vec::new());
            while at < stream.len() {
                let end = stream.len().min(at + 1 + random.below(max) as usize);
                got.extend(cut.feed(&stream[at..end])); at = end;
            }
            assert_eq!(got, replies);
            same(&whole, &cut);
        }
    }
}

/// REP prints its character through the ASCII run path in slices (upstream Terminal.printRepeat): it leaves
/// what printing the character that many times leaves, also where the run path hands each character to `print_char`
/// (insert mode, no autowrap, margins, a charset, a wide character in the way, a scroll region, a pen and a link).
#[test]
fn a_repeat_leaves_what_printing_its_character_that_many_times_leaves() {
    let setups = ["", "\x1b[4h", "\x1b[?7l", "\x1b[?69h\x1b[3;12s\x1b[1;5H", "\x1b(0", "界界\x1b[1;3H", "\x1b[2;4r\x1b[4;1H",
        "\x1b[31m\x1b]8;;http://example.test/\x1b\\"];
    for setup in setups {
        for (character, count) in [("a", 1), ("a", 7), ("x", 9000), ("~", 63), ("界", 30)] {
            let repeated = format!("{setup}{character}\x1b[{count}b");
            let printed = format!("{setup}{}", character.repeat(count + 1));
            for (cols, rows) in [(20, 5), (7, 3)] {
                let mut one = Term::new(Config { cols, rows, ..Config::default() });
                let mut many = Term::new(Config { cols, rows, ..Config::default() });
                assert!(one.feed(repeated.as_bytes()).is_empty());
                assert!(many.feed(printed.as_bytes()).is_empty());
                same(&one, &many);
                assert_eq!((one.cursor.x, one.cursor.y, one.cursor.pending), (many.cursor.x, many.cursor.y, many.cursor.pending),
                           "{setup:?} {character} x{count} at {cols}x{rows}");
            }
        }
    }
}
