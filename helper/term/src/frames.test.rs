use super::*;
use crate::fixture;
use crate::wire::tests::{APPS, units};

/// Pty's drawing structure and its inverse retain whole normalized lines from real terminal recordings.
#[test]
fn drawing_lines_round_trip() {
    let mut found = Vec::new();
    for name in ["shell", "codex", "claude", "apps/pi"] {
        for unit in units(name) {
            if let Unit::Row(row) = unit {
                found.push(reading(&drawing(&row.line)) == Some(row.line));
            }
        }
    }
    assert_eq!(found, vec![true; found.len()]);
    assert!(!found.is_empty());
}

/// Future attribute enum values must not alias known packed flags and accidentally enable prediction.
#[test]
fn drawing_rejects_unknown_attributes() {
    let line = units("shell").into_iter().filter_map(|unit| match unit {
        Unit::Row(row) => Some(drawing(&row.line)),
        _ => None,
    }).find(|line| !line.attrs.is_empty()).unwrap();
    let mut found = Vec::new();
    for number in [6, 8, 16, u16::MAX] {
        let mut next = line.clone();
        next.attrs[0].underline = m::api::PtyUnderline(number);
        found.push(reading(&next));
    }
    for number in [3, 4, 16, u16::MAX] {
        let mut next = line.clone();
        next.attrs[0].semantic = m::api::PtySemantic(number);
        found.push(reading(&next));
    }
    assert_eq!(found, vec![None; 8]);
}

/// A unit as the retired definitions carry it: no status version in a frame, log versions, bells or report serials.
fn carried(unit: &Unit) -> Option<Unit> {
    Some(match unit.clone() {
        Unit::Frame(frame) => Unit::Frame(Frame { status: 0, ..frame }),
        Unit::Scrollback { position, line, .. } => Unit::Scrollback { position, version: 0, line },
        Unit::Event { event: Event::Bell, .. } => return None,
        Unit::Event { position, event, .. } => Unit::Event { position, version: 0, event },
        Unit::Status { version, mut status } => {
            for record in &mut status.records { record.serial = 0; }
            Unit::Status { version, status }
        }
        unit => unit,
    })
}

/// Every unit of every recorded stream (change sets after each piece, all scrollback rows and events), as frames of a
/// pane with one of the helper's ids (ids past a base's reach) and back: the same units, whole.
#[test]
fn units_as_frames_round_trip() {
    let object = 1 << 48 | 5;
    let mut wrong = Vec::new();
    for name in fixture::STREAMS.iter().chain(&APPS) {
        let units = units(name);
        let expected: Vec<(u64, Unit)> = units.iter().filter_map(carried).map(|unit| (object, unit)).collect();
        if read(m::frames(&write(object, &units)).map(|frame| frame.unwrap())) != Some(expected) {
            wrong.push(*name);
        }
    }
    assert_eq!(wrong, Vec::<&str>::new());
}

/// A viewer's identity (the definitions' `identity`) answers programs' queries as the configuration it names does (the
/// configuration's answers are what the recordings and upstream Ghostty's transcripts have: term.test.rs): its colors
/// when it gives both default ones (its palette entries over Ghostty's palette), none otherwise (color queries go
/// unanswered); its answers when this crate knows them and its cell's pixels when it gives them, else the terminal's
/// stay. Over the recorded queries and upstream's cases (colors, palette, kitty's colors, status, size reports).
#[test]
fn identity_answers_as_its_configuration() {
    use crate::term::{Answers, Colors, Config, Term};
    let mut palette = Colors::default().palette;
    (palette[1], palette[255]) = ((0xff, 0x55, 0x55), (1, 2, 3));
    let colors = Colors { foreground: (0xc9, 0xc9, 0xce), background: (0, 0, 0), cursor: Some((0xfe, 0x80, 0x19)), palette };
    let identity = |known: bool, answers: u16, (width, height): (u16, u16)| m::Identity {
        palette: [1, 255].map(|index| { let (red, green, blue) = palette[index]; m::PaletteEntry { index: index as u8, red, green, blue } }).to_vec(),
        foreground: known.then_some(rgb(colors.foreground)),
        background: Some(rgb(colors.background)),
        cursor: colors.cursor.map(rgb),
        answers: m::Answers(answers),
        cell: m::CellSize { width, height },
    };
    // Each identity is given to a terminal configured as `base`; the configuration it names.
    let base = Config { answers: Answers::MOSH, cell: (7, 14), ..Config::default() };
    let cases = [
        (identity(true, 0, (8, 16)), Config { colors: Some(colors.clone()), answers: Answers::GHOSTTY, cell: (8, 16), ..base.clone() }),
        (identity(true, 1, (9, 18)), Config { colors: Some(colors.clone()), cell: (9, 18), ..base.clone() }),
        (identity(false, 0, (8, 16)), Config { answers: Answers::GHOSTTY, cell: (8, 16), ..base.clone() }),
        (identity(true, 2, (0, 0)), Config { colors: Some(colors.clone()), ..base.clone() }),
    ];
    let replies = |name: &str, config: &Config, identity: Option<&m::Identity>| {
        let (mut term, mut out): (Option<Term>, Vec<String>) = (None, Vec::new());
        for record in fixture::read(&format!("{name}.stream")) {
            let size = || (record.number(0) as u16, record.number(1) as u16);
            match (record.kind.as_str(), &mut term) {
                ("case", _) => term = None,
                ("size", None) => {
                    let mut made = Term::new(Config { cols: size().0, rows: size().1, ..config.clone() });
                    identity.into_iter().for_each(|identity| made.set_identity(identity));
                    term = Some(made);
                }
                ("size", Some(term)) => out.push(String::from_utf8_lossy(&term.resize(size().0, size().1)).into_owned()),
                ("out", Some(term)) => out.push(String::from_utf8_lossy(&term.feed(&record.bytes)).into_owned()),
                _ => {}
            }
        }
        out
    };
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for name in ["codex", "claude", "shell", "parity", "reports"] {
        for (identity, config) in &cases {
            got.push((name, replies(name, &base, Some(identity))));
            want.push((name, replies(name, config, None)));
        }
    }
    assert_eq!(got, want);
}
