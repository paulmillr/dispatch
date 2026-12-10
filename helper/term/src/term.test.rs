use super::*;
use crate::fixture::{self, Random};
use crate::{Event, Unit};
use std::sync::Arc;

fn sized(cols: usize, rows: usize) -> Term {
    Term::new(Config { cols: cols as u16, rows: rows as u16, ..Config::default() })
}

/// Every case of the helper's screen fixtures (what Ghostty showed, through herdr): the rows and the cursor. But one: herdr's
/// Ghostty does no soft reset (DECSTR), upstream's does, and so does this crate (upstream_ghosttys_cases_show_the_same).
#[test]
fn every_case_shows_what_ghostty_showed() {
    let (mut got, mut want) = (Vec::new(), Vec::new());
    let mut case: Option<(String, Term, Vec<String>)> = None;
    for record in fixture::read("cases.stream") {
        match record.kind.as_str() {
            "case" => case = Some((record.words.join(" "), sized(1, 1), Vec::new())),
            "size" => {
                let (_, term, _) = case.as_mut().unwrap();
                if term.version() == 0 && term.cols == 1 {
                    *term = sized(record.number(0), record.number(1));
                } else {
                    term.resize(record.number(0) as u16, record.number(1) as u16);
                }
            }
            "out" => drop(case.as_mut().unwrap().1.feed(&record.bytes)),
            "text" => case.as_mut().unwrap().2.push(String::from_utf8(record.bytes).unwrap()),
            _ => {
                let (name, term, rows) = case.take().unwrap();
                if name == "soft reset changes nothing here" {
                    continue;
                }
                let shown: Vec<String> = (0..term.rows).map(|y| text(term.line(y))).collect();
                got.push((name.clone(), shown, (term.cursor.x, term.cursor.y)));
                want.push((name, rows, (record.number(0), record.number(1))));
            }
        }
    }
    assert_eq!(got, want);
}

fn play(name: &str, config: &Config, cut: &mut dyn FnMut(&[u8]) -> Vec<Vec<u8>>) -> (Term, Vec<u8>) {
    play_narrower(name, config, 0, cut)
}

/// A stream's records (size, out) into a terminal `narrower` columns narrower than recorded, each `out` cut by `cut`
/// (piece -> its parts); returns the terminal and its replies.
fn play_narrower(name: &str, config: &Config, narrower: u16, cut: &mut dyn FnMut(&[u8]) -> Vec<Vec<u8>>) -> (Term, Vec<u8>) {
    let (mut term, mut replies): (Option<Term>, Vec<u8>) = (None, Vec::new());
    for record in fixture::read(&format!("{name}.stream")) {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => {
                let cell = (record.number(2) as u16, record.number(3) as u16);
                let cell = if cell.0 == 0 { config.cell } else { cell };
                term = Some(Term::new(Config { cols: record.number(0) as u16 - narrower, rows: record.number(1) as u16, cell, ..config.clone() }));
            }
            ("size", Some(term)) => {
                if record.number(2) > 0 {
                    term.set_cell(record.number(2) as u16, record.number(3) as u16);
                }
                replies.extend(term.resize(record.number(0) as u16 - narrower, record.number(1) as u16));
            }
            ("out", Some(term)) => {
                for part in cut(&record.bytes) {
                    replies.extend(term.feed(&part));
                }
            }
            _ => {}
        }
    }
    (term.unwrap(), replies)
}

/// Each stream (and pi showing images, and the kitty graphics cases in one terminal; kitty graphics on) fed as
/// recorded, as one piece per resize, and cut at random places (pieces of 1 to 64 bytes): the same state and the same
/// replies (a sequence cut anywhere means the same).
#[test]
fn cuts_mean_the_same() {
    let (mut got, mut want) = (Vec::new(), Vec::new());
    let config = Config { images: Config::IMAGES, ..Config::default() };
    for name in fixture::STREAMS.iter().chain(&["apps/pi-image", "kitty"]) {
        let (whole, replies) = play(name, &config, &mut |bytes| vec![bytes.to_vec()]);
        let mut random = Random(0x9E3779B97F4A7C15 ^ name.len() as u64);
        let (cut, cut_replies) = play(name, &config, &mut |bytes| {
            let mut parts = Vec::new();
            let mut at = 0;
            while at < bytes.len() {
                let length = 1 + random.below(64) as usize;
                parts.push(bytes[at..(at + length).min(bytes.len())].to_vec());
                at += length;
            }
            parts
        });
        let (bytewise, bytewise_replies) = play(name, &config, &mut |bytes| bytes.iter().map(|byte| vec![*byte]).collect());
        got.push((name, cut.snapshot().view(), cut_replies, bytewise.snapshot().view(), bytewise_replies));
        let view = whole.snapshot().view();
        want.push((name, view.clone(), replies.clone(), view, replies));
    }
    assert_eq!(got, want);
}

/// The terminal's replies to what the programs asked (cursor position, device attributes, colors, kitty keyboard
/// flags, version, modes, cell size) are what the app's terminal sent them in the recordings, with the app's colors,
/// cell size and version. But the program status query (OSC 7501): the app's terminal answered `?`, upstream Ghostty
/// lists its states and kinds too, and so does this crate (upstream_ghosttys_cases_show_the_same).
#[test]
fn replies_are_what_the_recorded_terminal_sent() {
    let config = Config {
        colors: Some(Colors { foreground: (0xc9, 0xc9, 0xce), background: (0, 0, 0), ..Colors::default() }),
        xtversion: "ghostty 1.3.2-HEAD-+31bdcd5".into(),
        ..Config::default()
    };
    // A reply: CSI with an optional ? or > and a reply's final, an OSC color report, a DCS report.
    let reply = |sequence: &[u8]| {
        let text = String::from_utf8_lossy(sequence);
        let csi = text.strip_prefix("\x1b[").map(|rest| rest.trim_start_matches(['?', '>']));
        let csi = csi.is_some_and(|rest| {
            let body = rest.trim_end_matches(|char: char| !char.is_ascii_digit() && char != ';');
            body.len() + 1 < rest.len() || ["R", "c", "u", "t", "n"].iter().any(|last| rest.ends_with(last) && text.contains(['?', '>']) || rest.ends_with('R') || rest.ends_with('t'))
        }) && !text.starts_with("\x1b[<") && !text.ends_with("27u") && !text.contains('~') && !matches!(text.as_ref(), "\x1b[I" | "\x1b[O");
        csi || text.starts_with("\x1b]1") || text.starts_with("\x1b]4;") || text.starts_with("\x1bP")
    };
    let (mut got, mut want) = (Vec::new(), Vec::new());
    // The codex recording's app terminal was a column narrower than its pty (144 columns): its cursor report, row 6, is
    // what 142 or 143 columns give (zsh's prompt line fills 144 and wraps there); every other reply is the same at any
    // width, and at 144 this crate and the helper's screen both put the cursor on row 5.
    for (name, narrower) in [("codex", 1), ("claude", 0), ("shell", 0)] {
        let (_, replies) = play_narrower(name, &config, narrower, &mut |bytes| vec![bytes.to_vec()]);
        let status = "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x07";
        got.push((name, String::from_utf8_lossy(&replies).replace(status, "")));
        let mut expected = Vec::new();
        for record in fixture::read(&format!("{name}.stream")).into_iter().filter(|record| record.kind == "in") {
            // The record's sequences (each starts at an ESC).
            let starts: Vec<usize> = record.bytes.iter().enumerate().filter(|(_, byte)| **byte == 0x1B && true).map(|(at, _)| at).collect();
            for (index, start) in starts.iter().enumerate() {
                let end = starts.get(index + 1).copied().unwrap_or(record.bytes.len());
                let sequence = &record.bytes[*start..end];
                // ST (ESC \) belongs to the string before it.
                if sequence == b"\x1b\\" {
                    continue;
                }
                let end = if record.bytes[end..].starts_with(b"\x1b\\") { end + 2 } else { end };
                let sequence = &record.bytes[*start..end];
                if reply(sequence) && !sequence.starts_with(b"\x1b]7501") {
                    expected.extend_from_slice(sequence);
                }
            }
        }
        want.push((name, String::from_utf8_lossy(&expected).into_owned()));
    }
    assert_eq!(got, want);
}


/// What the terminal answers follows the viewer it serves, over the recordings' queries: the app gets Ghostty's
/// answers, the colors among them only once it gave its colors (as state); a stock mosh client gets a stock mosh
/// server's set (DA1 as a plain VT220, DA2, status, cursor position) and nothing else, colors known or not.
#[test]
fn answers_are_what_the_viewer_can_follow() {
    let colors = Colors { foreground: (0xc9, 0xc9, 0xce), background: (0, 0, 0), ..Colors::default() };
    // Each reply on its own (ST ends the string before it).
    let split = |replies: &[u8]| {
        let (text, mut out) = (String::from_utf8_lossy(replies).into_owned(), Vec::<String>::new());
        for (at, char) in text.char_indices() {
            if char == '\x1b' && !text[at..].starts_with("\x1b\\") {
                out.push(String::new());
            }
            out.last_mut().unwrap().push(char);
        }
        out
    };
    let run = |name: &str, answers: Answers, colors: Option<&Colors>| {
        let (mut term, mut replies): (Option<Term>, Vec<u8>) = (None, Vec::new());
        for record in fixture::read(&format!("{name}.stream")) {
            let size = || (record.number(0) as u16, record.number(1) as u16);
            match (record.kind.as_str(), &mut term) {
                ("size", None) => {
                    let mut new = Term::new(Config { cols: size().0, rows: size().1, answers, ..Config::default() });
                    colors.into_iter().for_each(|colors| new.set_colors(colors.clone()));
                    term = Some(new);
                }
                ("size", Some(term)) => replies.extend(term.resize(size().0, size().1)),
                ("out", Some(term)) => replies.extend(term.feed(&record.bytes)),
                _ => {}
            }
        }
        split(&replies)
    };
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for name in ["codex", "claude", "shell"] {
        let app = run(name, Answers::GHOSTTY, Some(&colors));
        got.push((name, run(name, Answers::GHOSTTY, None), run(name, Answers::MOSH, Some(&colors))));
        let stock = app.iter().filter_map(|reply| match reply.as_str() {
            _ if reply == Answers::GHOSTTY.primary => Some(Answers::MOSH.primary.to_string()),
            "\x1b[0n" => Some(reply.clone()),
            _ if reply.starts_with("\x1b[>") && reply.ends_with('c') => Some(reply.clone()),
            _ if reply.ends_with('R') && !reply.starts_with("\x1b[?") => Some(reply.clone()),
            _ => None,
        });
        // The color reports (OSC 4, 10 to 12) need the colors.
        want.push((name, app.iter().filter(|reply| !reply.starts_with("\x1b]4;") && !reply.starts_with("\x1b]1")).cloned().collect(), stock.collect()));
    }
    assert_eq!(got, want);
}

/// fixtures/parity.expected is libghostty-vt's transcript (ghostty/, `parity` mode) of parity.stream's cases: after each
/// resize and piece, the replies, what the program made happen (as libghostty-vt's effects), then whenever it changed
/// the colors, progress, program status, the cursor (and whether it is at a prompt), the pointer, and each row (wrap
/// flag, prompt mark, text, each cell's semantic content and protection). This crate's terminal gives the same.
fn upstream(name: &str, config: Config) {
    let expected = std::fs::read_to_string(format!("{}/fixtures/{name}.expected", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (mut got, mut term, mut last, mut logged): (String, Option<Term>, Vec<String>, u64) = (String::new(), None, Vec::new(), 0);
    for record in fixture::read(&format!("{name}.stream")) {
        let replies = match (record.kind.as_str(), &mut term) {
            ("case", _) => {
                got += &format!("case {}\n", record.words.join(" "));
                (term, last) = (None, Vec::new());
                continue;
            }
            ("size", None) => {
                let (cols, rows) = (record.number(0) as u16, record.number(1) as u16);
                let made = Term::new(Config { cols, rows, scrollback: usize::MAX, images: Config::IMAGES, colors: Some(Colors::default()), redraw: false, ..config.clone() });
                logged = made.frame().events.1;
                got += &format!("size {cols} {rows}\n");
                term = Some(made);
                Vec::new()
            }
            ("size", Some(term)) => {
                got += &format!("size {} {}\n", record.number(0), record.number(1));
                term.resize(record.number(0) as u16, record.number(1) as u16)
            }
            ("out", Some(term)) => {
                got += &format!("out {:?}\n", String::from_utf8_lossy(&record.bytes));
                term.feed(&record.bytes)
            }
            _ => continue,
        };
        let term = term.as_ref().unwrap();
        got += &format!("replies {:?}\n", String::from_utf8_lossy(&replies));
        for event in term.events(logged).filter_map(|unit| if let Unit::Event { event, .. } = unit { Some(event) } else { None }) {
            got += &(transcript::event(&event, term) + "\n");
        }
        logged = term.frame().events.1;
        let now = transcript::state(term);
        if now != last {
            now.iter().for_each(|line| got += &format!("{line}\n"));
        }
        last = now;
    }
    // Compared case by case (the first that differs shown alone), then whole.
    let expected: String = expected.lines().skip(1).map(|line| format!("{line}\n")).collect();
    let cases = |text: &str| text.split("case ").map(str::to_string).collect::<Vec<_>>();
    if let Some((got, want)) = cases(&got).into_iter().zip(cases(&expected)).find(|(got, want)| got != want) {
        assert_eq!(got, want);
    }
    assert_eq!(got, expected);
}

#[test]
fn upstream_ghosttys_cases_show_the_same() {
    upstream("parity", Config::default());
}

#[test]
fn resize_wraps_match_upstream() {
    upstream("resize-wrap", Config::default());
}

#[test]
fn inactive_cursors_match_upstream() {
    upstream("inactive", Config::default());
    upstream("inactive-recorded", Config::default());
}

#[test]
fn inactive_cursors_reset() {
    for name in ["inactive", "inactive-recorded"] {
        let mut term = sized(1, 1);
        for record in fixture::read(&format!("{name}.stream")) {
            match record.kind.as_str() {
                "case" => {
                    term.reset();
                    assert_eq!([&term.cursor, &term.other], [&Cursor::default(), &Cursor::default()]);
                }
                "size" => { term.resize(record.number(0) as u16, record.number(1) as u16); }
                "out" => {
                    term.feed(&record.bytes);
                    if term.alt {
                        term.reset();
                        assert_eq!([&term.cursor, &term.other], [&Cursor::default(), &Cursor::default()]);
                    }
                }
                _ => {}
            }
        }
        term.reset();
        assert_eq!([term.cursor, term.other], [Cursor::default(), Cursor::default()]);
    }
}

#[test]
fn optional_reports_match_upstream() {
    upstream("reports", Config { title_report: true, checksum: Some(0), ..Config::default() });
}

/// The transcript's lines (ghostty/src/screen.rs `lines` and `extras`, effects.rs `lines`) for this crate's state.
mod transcript {
    use crate::{Colors, Event, Step, Term, flag};

    pub fn event(event: &Event, term: &Term) -> String {
        match event {
            Event::Bell => "bell".into(),
            Event::Notify { title, body } => format!("notify {title:?} {body:?}"),
            Event::Copy { location, contents } => {
                let data: Vec<String> = contents.iter().map(|content| format!("{}={:?}", content.mime, String::from_utf8_lossy(&term.blob(&content.hash).unwrap()))).collect();
                format!("copy {} {}", *location as char, data.join(" "))
            }
            Event::Paste(paste) => format!("paste {} {} {}", paste.location as char, u8::from(paste.list), paste.mimes.join(" ")),
            Event::Step(Step::Prompt(kind)) => format!("step prompt {kind}"),
            Event::Step(Step::Input) => "step input".into(),
            Event::Step(Step::Output(line)) => format!("step output {line:?}"),
            Event::Step(Step::End(code, error)) => format!("step end {} {error:?}", code.map_or("-".into(), |code| code.to_string())),
            Event::Resize { rows, cols } => format!("resize {rows} {cols}"),
        }
    }

    pub fn state(term: &Term) -> Vec<String> {
        let snapshot = term.snapshot();
        let (display, meta, defaults) = (&snapshot.frame.display, &snapshot.meta, Colors::default());
        let rgb = |(r, g, b): (u8, u8, u8)| [r, g, b];
        let mut palette: Vec<[u8; 3]> = defaults.palette.iter().map(|color| rgb(*color)).collect();
        for (index, color) in &meta.palette {
            palette[usize::from(*index)] = rgb(*color);
        }
        let changed: Vec<String> = (0..256).filter(|index| palette[*index] != rgb(defaults.palette[*index])).map(|index| format!("{index}={:?}", palette[index])).collect();
        let rows = &snapshot.buffers[usize::from(display.alt)];
        let marked = rows.get(usize::from(display.y)).is_some_and(|row| row.line.prompt != crate::Prompt::None);
        let prompt = !display.alt && (marked || display.semantic != crate::Semantic::Output);
        let mut out = vec![
            format!("colors {:?} {:?} {:?} {}", rgb(meta.foreground.unwrap_or(defaults.foreground)), rgb(meta.background.unwrap_or(defaults.background)),
                meta.cursor.map(rgb), changed.join(" ")),
            {
                use crate::Progress;
                let percent = |value: Option<u8>| value.map_or(-1, |value| value as i8);
                let progress = term.status.progress.map(|progress| match progress {
                    Progress::Set(value) => (1, percent(value)),
                    Progress::Error(value) => (2, percent(value)),
                    Progress::Indeterminate => (3, -1),
                    Progress::Pause(value) => (4, percent(value)),
                });
                let status: Vec<_> = term.status.records.iter().map(|record| (record.id.clone(), (record.activity as i32, record.need.map_or(0, |need| need as i32 + 1),
                    percent(record.progress), record.app.clone(), record.title.clone(), record.message.clone()))).collect();
                format!("progress {progress:?} status {status:?}")
            },
            format!("cursor {} {} {} {} pointer {}", display.x, display.y, u8::from(display.visible), u8::from(prompt), display.pointer as i32),
        ];
        for row in rows {
            let line = &row.line;
            let text: String = line.cells.iter().map(|cell| if line.text(*cell).is_empty() || cell.wide == crate::Wide::Spacer { " ".into() } else { line.text(*cell) }).collect();
            let codes: String = line.cells.iter().map(|cell| {
                let style = &line.attr(*cell).style;
                let code = ['.', 'i', 'p'][style.semantic() as usize];
                if style.flags & flag::PROTECTED != 0 { code.to_ascii_uppercase() } else { code }
            }).collect();
            let codes = if codes.chars().all(|code| code == '.') { String::new() } else { format!(" {}", codes.trim_end_matches('.')) };
            out.push(format!("{}{} {:?}{codes}", if line.wrapped { 'w' } else { '.' }, line.prompt as u8, text.trim_end()));
        }
        out
    }
}

/// The viewer's scheme and visibility reach a program that asked for changes (modes 2031, 2033: as the app's terminal
/// reports them) and what it queries (DSR 996, 998); a stock mosh viewer's programs get none of it.
#[test]
fn scheme_and_visibility_changes_are_reported() {
    let run = |answers: Answers| {
        let mut term = Term::new(Config { answers, ..Config::default() });
        let mut out = vec![term.set_scheme(false), term.feed(b"\x1b[?996n\x1b[?998n\x1b[?2031h")];
        for change in [false, true, true] {
            out.push(term.set_scheme(change));
        }
        out.push(term.feed(b"\x1b[?2033h"));
        for change in [false, false, true] {
            out.push(term.set_visible(change));
        }
        out.push(term.feed(b"\x1b[?2031l\x1b[?2033l"));
        out.extend([term.set_scheme(false), term.set_visible(false), term.feed(b"\x1b[?996n\x1b[?998n")]);
        out.into_iter().map(|reply| String::from_utf8(reply).unwrap()).collect::<Vec<_>>()
    };
    let none = String::new();
    let app = ["", "\x1b[?997;2n\x1b[?999;1n", "", "\x1b[?997;1n", "", "\x1b[?999;1n", "\x1b[?999;2n", "", "\x1b[?999;1n", "", "", "", "\x1b[?997;2n\x1b[?999;2n"];
    assert_eq!((run(Answers::GHOSTTY), run(Answers::MOSH)), (app.map(String::from).to_vec(), vec![none; app.len()]));
}

/// What programs announce is the same scanned (`Scanner`: a parser of its own, the bytes cut at random places,
/// sequences across the cuts) as fed (the events `Term::feed` logs, the status it sets); a terminal drawing the same
/// bytes (`Term::draw`, cut elsewhere) with the scanner's notes (`Term::note`) shows what the fed one shows, with the
/// same events, blobs and status. Over every fixture stream, and with `CORPUS=<dir>` every `*.stream` there.
#[test]
fn scanning_announces_what_feeding_does() {
    // After each piece: the view, the events and their blobs, the status.
    type State = (crate::View, Vec<(Event, Vec<Option<Arc<[u8]>>>)>, crate::Status);
    let state = |term: &Term| -> State {
        let events = term.events(0).filter_map(|unit| if let Unit::Event { event, .. } = unit { Some(event) } else { None }).map(|event| {
            let blobs = if let Event::Copy { contents, .. } = &event { contents.iter().map(|content| term.blob(&content.hash)).collect() } else { Vec::new() };
            (event, blobs)
        }).collect();
        (term.snapshot().view(), events, term.status.clone())
    };
    let run = |path: &str| {
        let mut random = Random(0x9E3779B97F4A7C15 ^ path.len() as u64);
        let mut cuts = |bytes: &[u8]| {
            let mut out = Vec::new();
            let mut at = 0;
            while at < bytes.len() {
                let length = 1 + random.below(64) as usize;
                out.push(bytes[at..(at + length).min(bytes.len())].to_vec());
                at += length;
            }
            out
        };
        let (mut terms, mut wrong): (Option<(Term, Term, crate::Scanner)>, Vec<String>) = (None, Vec::new());
        for (piece, record) in fixture::file(path).into_iter().enumerate() {
            match (record.kind.as_str(), &mut terms) {
                ("case", _) => terms = None,
                ("size", None) => {
                    let config = Config { cols: record.number(0) as u16, rows: record.number(1) as u16, images: Config::IMAGES, ..Config::default() };
                    terms = Some((Term::new(config.clone()), Term::new(config.clone()), crate::Scanner::new(&config)));
                }
                ("size", Some((fed, drawn, _))) => {
                    fed.resize(record.number(0) as u16, record.number(1) as u16);
                    drawn.resize(record.number(0) as u16, record.number(1) as u16);
                }
                ("out", Some((fed, drawn, scanner))) => {
                    fed.feed(&record.bytes);
                    for cut in cuts(&record.bytes) {
                        for note in scanner.scan(&cut) {
                            drawn.note(note);
                        }
                    }
                    for cut in cuts(&record.bytes) {
                        drawn.draw(&cut);
                    }
                    if state(fed) != state(drawn) && wrong.len() < 3 {
                        wrong.push(format!("{path} record {piece}"));
                    }
                }
                _ => {}
            }
        }
        wrong
    };
    let list = |dir: &str| -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path().to_string_lossy().into_owned()).filter(|path| path.ends_with(".stream")).collect();
        out.sort();
        out
    };
    let fixtures = format!("{}/fixtures", env!("CARGO_MANIFEST_DIR"));
    let mut paths = [list(&fixtures), list(&format!("{fixtures}/apps"))].concat();
    paths.extend(std::env::var("CORPUS").map(|dir| list(&dir)).unwrap_or_default());
    let wrong: Vec<String> = paths.iter().flat_map(|path| run(path)).collect();
    assert_eq!(wrong, Vec::<String>::new());
}

/// A row as the helper's screen fixtures write it: one byte per cell (ASCII as itself, a cell of any other character
/// `?`, empty cells and spacers blank), trailing blanks dropped.
fn text(line: &crate::cell::Line) -> String {
    let cells: String = line.cells.iter().map(|cell| match (cell.wide, line.text(*cell).chars().next()) {
        (crate::cell::Wide::Tail, _) => '?',
        (_, None) => ' ',
        (_, Some(first)) if first.is_ascii() => first,
        _ => '?',
    }).collect();
    cells.trim_end_matches(' ').to_string()
}

/// Pieces of every stream spliced in random order with random bytes between them, into terminals of random small sizes
/// that resize at random: nothing panics, every row keeps the terminal's width, the cursor stays on the screen, and the
/// renderer still turns a new terminal into each state.
#[test]
fn random_input_keeps_the_state_whole() {
    let pieces: Vec<Vec<u8>> = fixture::STREAMS.iter().flat_map(|name| fixture::read(&format!("{name}.stream")))
        .filter(|record| record.kind == "out").map(|record| record.bytes).collect();
    let mut generator = Random(0x2545F4914F6CDD1D);
    let mut random = |n: u64| generator.below(n);
    let mut wrong = Vec::new();
    for round in 0..40 {
        let mut term = Term::new(Config { cols: 1 + random(30) as u16, rows: 1 + random(12) as u16, scrollback: 50, ..Config::default() });
        for _ in 0..60 {
            let piece = &pieces[random(pieces.len() as u64) as usize];
            let start = random(piece.len() as u64) as usize;
            term.feed(&piece[start..(start + 1 + random(400) as usize).min(piece.len())]);
            let noise: Vec<u8> = (0..random(24)).map(|_| random(256) as u8).collect();
            term.feed(&noise);
            if random(6) == 0 {
                term.resize(1 + random(30) as u16, 1 + random(12) as u16);
            }
            let snapshot = term.snapshot();
            let display = &snapshot.frame.display;
            let whole = snapshot.buffers.iter().flatten().all(|row| row.line.cells.len() == usize::from(display.cols))
                && snapshot.buffers.iter().all(|rows| rows.len() == usize::from(display.rows))
                && display.x < display.cols && display.y < display.rows;
            let mut other = Term::new(Config { cols: display.cols, rows: display.rows, ..Config::default() });
            other.feed(&crate::render::render(None, &snapshot, &crate::render::Target::FULL, &Config::default()));
            if !whole || other.snapshot().view() != snapshot.view() {
                wrong.push(round);
                break;
            }
        }
    }
    assert_eq!(wrong, Vec::<usize>::new());
}

#[test]
fn fractions_match_upstream() {
    upstream("fractions", Config::default());
}

/// A kitty clipboard write (OSC 5522) is a copy of at most 8 MiB, as an OSC 52 one: bytes past that, sent directly or
/// as aliases of one type, fail the write (EFBIG) and copy nothing.
#[test]
fn a_kitty_clipboard_write_copies_at_most_eight_mib() {
    use crate::base64::encode;
    use crate::sync::{Event, Unit};
    let osc = |metadata: &str, payload: &[u8]| format!("\x1b]5522;{metadata};{}\x1b\\", encode(payload)).into_bytes();
    let copies = |term: &Term| term.events(0).filter_map(|unit| match unit { Unit::Event { event: Event::Copy { contents, .. }, .. } => Some(contents.iter().map(|c| c.length).sum::<u64>()), _ => None }).collect::<Vec<_>>();
    let plain = encode(b"text/plain");
    let chunk = vec![b'x'; 3 << 20];
    // Directly: three packets of 3 MiB.
    let mut term = Term::new(Config::default());
    let mut replies = term.feed(b"\x1b]5522;type=write\x1b\\");
    for _ in 0..3 { replies.extend(term.feed(&osc(&format!("type=wdata:mime={plain}"), &chunk))); }
    replies.extend(term.feed(b"\x1b]5522;type=wdata\x1b\\"));
    assert_eq!(copies(&term), Vec::<u64>::new());
    assert!(String::from_utf8_lossy(&replies).contains("status=EFBIG"));
    // As aliases: 1 MiB, then 63 other types naming it.
    let mut term = Term::new(Config::default());
    term.feed(b"\x1b]5522;type=write\x1b\\");
    term.feed(&osc(&format!("type=wdata:mime={plain}"), &chunk[..1 << 20]));
    let names = (0..63).map(|n| format!("text/x-alias-{n}")).collect::<Vec<_>>().join(" ");
    term.feed(&osc(&format!("type=walias:mime={plain}"), names.as_bytes()));
    term.feed(b"\x1b]5522;type=wdata\x1b\\");
    assert_eq!(copies(&term), Vec::<u64>::new(), "aliases count against the write's bytes");
    // Within the limit it is copied as before.
    let mut term = Term::new(Config::default());
    term.feed(b"\x1b]5522;type=write\x1b\\");
    term.feed(&osc(&format!("type=wdata:mime={plain}"), &chunk[..1 << 20]));
    term.feed(&osc(&format!("type=walias:mime={plain}"), b"text/x-one text/x-two"));
    term.feed(b"\x1b]5522;type=wdata\x1b\\");
    assert_eq!(copies(&term), vec![3 << 20]);
}

/// What one short sequence costs stays bounded by what the terminal holds, not by numbers or lengths the program names.
mod bounded {
    use crate::{Config, Term};
    use std::time::{Duration, Instant};

    /// A kitty delete by id range visits the images held in it, not each id it spans (2^32 from one command).
    #[test]
    fn a_kitty_range_delete_visits_only_held_images() {
        let mut term = Term::new(Config { images: Config::IMAGES, ..Config::default() });
        term.feed(b"\x1b_Ga=t,i=7,f=24,s=1,v=1;AAAA\x1b\\");
        let start = Instant::now();
        term.feed(b"\x1b_Ga=d,d=R,x=1,y=4294967295\x1b\\");
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        assert!(term.buffers[0].graphics.images.is_empty(), "the held image in the range went");
    }

    /// A grapheme cluster holds at most 32 code points: more combining marks are dropped, each joined in constant time.
    #[test]
    fn a_cluster_stops_growing() {
        let mut term = Term::new(Config::default());
        let mut bytes = b"e".to_vec();
        for _ in 0..20_000 { bytes.extend("\u{301}".as_bytes()); }
        bytes.extend(b"f");
        term.feed(&bytes);
        let line = &term.snapshot().buffers[0][0].line;
        assert_eq!(line.text(line.cells[0]).chars().count(), 32);
        assert_eq!(line.text(line.cells[1]), "f", "the next character is its own");
    }

    /// A chunked image transmission is refused once its bytes pass the image quota, as they arrive: no buffer holds up to
    /// 400 MiB of chunks before the quota is looked at.
    #[test]
    fn chunks_past_the_image_quota_are_refused_as_they_come() {
        let quota = 64 << 10;
        let mut term = Term::new(Config { images: quota, ..Config::default() });
        let chunk = crate::base64::encode(&vec![0u8; 3072]);
        term.feed(format!("\x1b_Ga=t,i=9,f=24,s=1024,v=1024,m=1;{chunk}\x1b\\").as_bytes());
        for _ in 0..40 { term.feed(format!("\x1b_Gm=1;{chunk}\x1b\\").as_bytes()); }
        let held = term.buffers[0].graphics.loading.as_ref().map_or(0, |loading| loading.data.len());
        assert!(held <= quota, "{held} bytes held for one image past a {quota}-byte quota");
    }

    /// A PNG's header is read through a bounded number of deflate blocks: a stream of empty ones is refused at once.
    #[test]
    fn a_png_header_is_read_through_few_blocks() {
        // zlib header, then fixed-Huffman blocks holding only their end (BFINAL 0): 10 bits each, 4 to 5 bytes.
        let mut data = vec![0x78, 0x01];
        let mut bits = Vec::new();
        for _ in 0..800_000 { bits.extend([0u8, 1, 0, 0, 0, 0, 0, 0, 0, 0]); }
        for byte in bits.chunks(8) { data.push(byte.iter().enumerate().fold(0, |acc, (at, bit)| acc | bit << at)); }
        let start = Instant::now();
        assert_eq!(crate::image::inflate(&data, 24), None);
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }

    /// XTGETTCAP answers each capability once however often a request names it.
    #[test]
    fn a_capability_named_again_is_not_answered_again() {
        let mut term = Term::new(Config::default());
        let names = vec!["436F"; 10_000].join(";");
        let reply = term.feed(format!("\x1bP+q{names}\x1b\\").as_bytes());
        assert_eq!(reply, b"\x1bP1+r436F=323536\x1b\\");
    }

    #[test]
    fn cluster_stops_growing_when_mode_2027_is_disabled() {
        let mut term = Term::new(Config::default());
        let mut input = Vec::from(&b"\x1b[?2027la"[..]);
        for _ in 0..10_000 { input.extend_from_slice("\u{0301}".as_bytes()); }
        let start = Instant::now();
        term.feed(&input);
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
        let line = term.line(0);
        assert!(line.text(line.cells[0]).chars().count() <= crate::print::CLUSTER_POINTS);
    }

    #[test]
    fn wire_decode_line_rejects_control_characters_and_marker_five() {
        let mut bad_cluster = Vec::new();
        crate::wire::varint(&mut bad_cluster, 4); // cols
        crate::wire::varint(&mut bad_cluster, 1 << 2); // written = 1
        bad_cluster.push(1); // narrow cluster
        let payload = b"a\x1b]52;c;eA==\x07";
        crate::wire::varint(&mut bad_cluster, payload.len() as u64);
        bad_cluster.extend_from_slice(payload);
        crate::wire::varint(&mut bad_cluster, 0);
        crate::wire::varint(&mut bad_cluster, 0);
        assert!(crate::wire::decode_line(&mut crate::wire::Reader { data: &bad_cluster, at: 0 }).is_none());

        let mut bad_marker5 = Vec::new();
        crate::wire::varint(&mut bad_marker5, 4);
        crate::wire::varint(&mut bad_marker5, 1 << 2);
        bad_marker5.push(5);
        bad_marker5.push(0x1b);
        crate::wire::varint(&mut bad_marker5, 0);
        crate::wire::varint(&mut bad_marker5, 0);
        assert!(crate::wire::decode_line(&mut crate::wire::Reader { data: &bad_marker5, at: 0 }).is_none());
    }
}
