use crate::cell::Wide;
use crate::fixture;
use crate::term::{Config, Profile, Term};

/// The wide character and grapheme cluster cases (fixtures/wide.json, played
/// into Ghostty by fixtures/ghostty.py): each row's text as Ghostty gives it (a cell's whole cluster; a wide character's
/// second cell adds nothing; an empty cell a space; trailing blanks dropped) and the cursor. The cursor and the text
/// after a character show the width it took; a later rewrap shows the wrap flags a resize kept. The original resize
/// cases use the upstream whole-state transcript in term::tests::resize_wraps_match_upstream.
#[test]
fn wide_characters_and_clusters_take_the_cells_ghostty_gives_them() {
    let (mut got, mut want) = (Vec::new(), Vec::new());
    let mut case: Option<(String, Option<Term>, Vec<String>)> = None;
    for record in fixture::read("wide.stream") {
        let kind = record.kind.as_str();
        if kind == "case" {
            case = Some((record.words.join(" "), None, Vec::new()));
            continue;
        }
        let (name, term, rows) = case.as_mut().unwrap();
        match (kind, term.as_mut()) {
            ("size", None) => *term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Config::default() })),
            ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
            ("out", Some(term)) => drop(term.feed(&record.bytes)),
            ("text", _) => rows.push(String::from_utf8(record.bytes).unwrap()),
            (_, Some(term)) => {
                let shown: Vec<String> = (0..term.rows).map(|y| {
                    let line = term.line(y);
                    let text: String = line.cells.iter().filter(|cell| cell.wide != Wide::Tail)
                        .map(|cell| if cell.text == 0 { " ".to_string() } else { line.text(*cell) }).collect();
                    text.trim_end_matches(' ').to_string()
                }).collect();
                got.push((name.clone(), shown, (term.cursor.x, term.cursor.y)));
                want.push((name.clone(), rows.clone(), (record.number(0), record.number(1))));
            }
            _ => {}
        }
    }
    assert_eq!(got, want);
}

/// Host bytes from a stock mosh server (`Profile::MOSH`) count the column past the last one as its frame generator does
/// (helper/protocol/ssp/spec.md 8.6, traps 1 and 4, as verified on stock 1.4.0); program output (`Profile::GHOSTTY`) does not.
/// The cases: a full bottom row and one BS; a later frame reaching a cell of that row with backspaces; a wide character
/// that narrowing left in the last column, redrawn there and followed by CR LF; backspaces counted from such a one.
#[test]
fn mosh_host_bytes_count_the_column_past_the_last() {
    let full = [b"\x1b[2;1H".as_slice(), &[b'a'; 20]].concat();
    let cases: [(&str, u16, u16, Vec<&[u8]>); 4] = [
        ("a full bottom row, one BS", 20, 2, vec![&full, b"\x08"]),
        ("a later frame reaches the row with backspaces", 20, 2, vec![&full, b"\x08\x08X"]),
        ("a wide character in the last column, then CR LF", 19, 3, vec!["\x1b[2;19H\u{4E2D}\r\n".as_bytes()]),
        ("backspaces from a wide character in the last column", 19, 2, vec!["\x1b[1;19H\u{4E2D}\x08\x08\x08Y".as_bytes()]),
    ];
    let mut got = Vec::new();
    for (name, cols, rows, frames) in &cases {
        for (profile, label) in [(Profile::MOSH, "mosh"), (Profile::GHOSTTY, "ghostty")] {
            let mut term = Term::new(Config { cols: *cols, rows: *rows, profile, ..Config::default() });
            for frame in frames {
                term.feed(frame);
            }
            let shown: Vec<String> = (0..term.rows).map(|y| {
                let line = term.line(y);
                let text: String = line.cells.iter().filter(|cell| cell.wide != Wide::Tail)
                    .map(|cell| if cell.text == 0 { " ".to_string() } else { line.text(*cell) }).collect();
                text.trim_end_matches(' ').to_string()
            }).collect();
            got.push((*name, label, shown, (term.cursor.x, term.cursor.y)));
        }
    }
    let row = |text: &str| text.to_string();
    let a20 = "a".repeat(20);
    let want = vec![
        ("a full bottom row, one BS", "mosh", vec![row(""), a20.clone()], (19, 1)),
        ("a full bottom row, one BS", "ghostty", vec![row(""), a20.clone()], (18, 1)),
        ("a later frame reaches the row with backspaces", "mosh", vec![row(""), format!("{}Xa", "a".repeat(18))], (19, 1)),
        ("a later frame reaches the row with backspaces", "ghostty", vec![row(""), format!("{}Xaa", "a".repeat(17))], (18, 1)),
        ("a wide character in the last column, then CR LF", "mosh", vec![row(""), format!("{}\u{4E2D}", " ".repeat(18)), row("")], (0, 2)),
        ("a wide character in the last column, then CR LF", "ghostty", vec![row(""), row("\u{4E2D}"), row("")], (0, 2)),
        ("backspaces from a wide character in the last column", "mosh", vec![format!("{}Y\u{4E2D}", " ".repeat(17)), row("")], (18, 0)),
        ("backspaces from a wide character in the last column", "ghostty", vec![row(""), row("Y")], (1, 1)),
    ];
    assert_eq!(got, want);
}
