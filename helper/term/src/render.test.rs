use super::*;
use crate::degrade::degrade;
use crate::fixture;
use crate::sync::{Status, View};

/// States of every stream (and of pi showing images, the kitty graphics cases played into one terminal, and each of the
/// upstream parity cases) after some of its pieces (every 40th, every one of the kitty and parity streams, and the
/// last), kitty graphics on. But the parity case that clears the screen at a continuation prompt: its pen writes a
/// prompt with no row marked, which a receiver can only be told by marking a row (README, Limits).
fn states() -> Vec<(&'static str, Snapshot)> {
    let mut out = Vec::new();
    for name in fixture::STREAMS.iter().chain(&["apps/pi-image", "kitty", "parity"]) {
        let name: &'static str = name;
        let (mut term, mut pieces, mut skip): (Option<Term>, usize, bool) = (None, 0, false);
        let every = if name.contains("pi-image") || name == "kitty" || name == "parity" { 1 } else { 40 };
        for record in fixture::read(&format!("{name}.stream")) {
            match (record.kind.as_str(), &mut term) {
                ("case", _) if name == "parity" => (term, skip) = (None, record.words.join(" ") == "clear at a continuation"),
                ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, images: Config::IMAGES, ..Config::default() })),
                ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
                ("out", Some(term)) => {
                    term.feed(&record.bytes);
                    pieces += 1;
                    if pieces % every == 0 && !skip {
                        out.push((name, term.snapshot()));
                    }
                }
                _ => {}
            }
        }
        out.push((name, term.unwrap().snapshot()));
    }
    out
}

/// A receiver that reached `a` by parsing: a new terminal (clustering as the target does, kitty graphics on) fed
/// `render(None, a)`.
fn receiver(a: &Snapshot, target: &Target) -> Term {
    let display = &a.frame.display;
    let profile = crate::term::Profile { clusters: target.clusters, overflow: false, wcwidth: target.wcwidth };
    let mut term = Term::new(Config { cols: display.cols, rows: display.rows, profile, images: Config::IMAGES, ..Config::default() });
    term.feed(&render(None, a, target, &Config::default()));
    term
}

fn view(term: &Term) -> View {
    term.snapshot().view()
}

/// A state as a receiver can be told it: its title, icon name and folder without the controls `osc_text` keeps out of
/// every string the renderer emits (a C1 code point the program put in its title does not reach the receiver).
fn told(mut view: View) -> View {
    for text in [&mut view.meta.title, &mut view.meta.icon, &mut view.meta.cwd] {
        *text = osc_text(text).into_owned();
    }
    view
}

/// From a new terminal, each state is drawn whole: the receiver shows exactly it.
#[test]
fn a_new_terminal_shows_each_state() {
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for (name, state) in states() {
        got.push((name, view(&receiver(&state, &Target::FULL))));
        want.push((name, told(state.view())));
    }
    assert_eq!(got, want);
}

/// From any state to any other of the same stream (earlier or later; another size: the receiver resized itself first),
/// the receiver shows exactly the target state. But from a state whose prompt takes clicks one way to one where it takes
/// none: no sequence takes the way back (README, Limits).
#[test]
fn any_state_turns_into_any_other() {
    let states = states();
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for (index, (name, a)) in states.iter().enumerate() {
        let lost = |b: &Snapshot| a.frame.display.click != crate::sync::Click::None && b.frame.display.click == crate::sync::Click::None;
        for (other, b) in states.iter().filter(|(other, b)| other == name && !lost(b)).step_by(3).take(6) {
            let mut term = receiver(a, &Target::FULL);
            let size = (b.frame.display.cols, b.frame.display.rows);
            term.resize(size.0, size.1);
            term.feed(&render(Some(&a), b, &Target::FULL, &Config::default()));
            got.push((index, *other, view(&term)));
            want.push((index, *other, told(b.view())));
        }
    }
    assert_eq!(got, want);
}

/// For a target that shows less, the receiver shows the state degraded to it: one that lacks most (256 colors, a few
/// renditions, no hyperlinks, alternate screen, title, mouse or shortcuts) and a stock mosh client (helper/protocol/ssp 8.7).
#[test]
fn a_lesser_target_shows_the_degraded_state() {
    let lesser = Target {
        colors: 1,
        flags: flag::BOLD | flag::INVERSE | flag::UNDERLINE,
        underlines: false,
        underline_color: false,
        links: false,
        alternate: false,
        title: false,
        icon: false,
        cwd: false,
        palette: false,
        cursor_shape: false,
        modes: MODE_CURSOR_KEYS | MODE_PASTE | MODE_VISIBLE,
        pixels: false,
        spacer: false,
        title_limit: 0,
        clusters: false,
        wcwidth: false,
        scroll: false,
        erase_chars: false,
        repeat: false,
        graphics: false,
        prompts: false,
        pointer: false,
        status: false,
        drops: false,
    };
    let states = states();
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for (kind, target) in [("lesser", &lesser), ("mosh", &Target::MOSH)] {
        for pair in states.windows(2).filter(|pair| pair[0].0 == pair[1].0) {
            let palette = crate::term::Colors::default().palette;
            let a = degrade(&pair[0].1, target, &palette);
            let mut term = receiver(&a, target);
            let b = &pair[1].1;
            term.resize(b.frame.display.cols, b.frame.display.rows);
            term.feed(&render(Some(&a), b, target, &Config::default()));
            got.push((kind, pair[0].0, view(&term)));
            want.push((kind, pair[0].0, told(degrade(b, target, &palette).view())));
        }
    }
    assert_eq!(got, want);
}

/// A receiver that shows a state already is sent nothing, and a degraded state needs no more degrading: for every
/// state of every stream and the full, a lesser (`a_lesser_target_shows_the_degraded_state`'s) and a stock mosh target.
#[test]
fn a_state_shown_already_takes_nothing() {
    let palette = crate::term::Colors::default().palette;
    let lesser = Target { colors: 0, flags: flag::BOLD, alternate: false, links: false, clusters: false, spacer: false, ..Target::MOSH };
    let mut wrong = Vec::new();
    for (name, state) in states() {
        for target in [&Target::FULL, &lesser, &Target::MOSH] {
            let shown = degrade(&state, target, &palette);
            if degrade(&shown, target, &palette) != shown || !render(Some(&shown), &state, target, &Config::default()).is_empty() {
                wrong.push(name);
            }
        }
    }
    assert_eq!(wrong, Vec::<&str>::new());
}

/// The wide character and cluster cases' states (fixtures/wide.stream): drawn from a new terminal and from each other
/// state of the same size, for the full target and for a stock mosh client (no clustering: clusters whose code points
/// add up to another width are degraded; spacer heads are not relied on).
#[test]
fn wide_characters_and_clusters_round_trip() {
    let mut states = Vec::new();
    let mut term: Option<Term> = None;
    for record in fixture::read("wide.stream") {
        match (record.kind.as_str(), &mut term) {
            ("case", _) => {
                if let Some(term) = term.take() {
                    states.push(term.snapshot());
                }
            }
            ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Config::default() })),
            ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
            ("out", Some(term)) => drop(term.feed(&record.bytes)),
            _ => {}
        }
    }
    states.extend(term.map(|term| term.snapshot()));
    let palette = crate::term::Colors::default().palette;
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for target in [&Target::FULL, &Target::MOSH] {
        for (index, a) in states.iter().enumerate() {
            let a = degrade(a, target, &palette);
            got.push((index, None, view(&receiver(&a, target))));
            want.push((index, None, a.view()));
            for (other, b) in states.iter().enumerate().filter(|(_, b)| b.frame.display.cols == a.frame.display.cols) {
                let mut term = receiver(&a, target);
                term.resize(b.frame.display.cols, b.frame.display.rows);
                term.feed(&render(Some(&a), b, target, &Config::default()));
                got.push((index, Some(other), view(&term)));
                want.push((index, Some(other), degrade(b, target, &palette).view()));
            }
        }
    }
    assert_eq!(got, want);
}

/// A row's cells: text (a wide character's second cell as `-`) and whether wide.
fn cells(line: &Line) -> Vec<(String, bool)> {
    line.cells.iter().map(|cell| (if cell.wide == Wide::Tail { "-".to_string() } else { line.text(*cell) }, cell.wide == Wide::Wide)).collect()
}

/// A program on a server whose viewer is a stock mosh client (`Profile::MOSH_SERVER`) prints a joined emoji, a flag,
/// U+2764 U+FE0F, U+263A U+FE0E, a skin-tone modifier and a combining accent (observed with stock mosh 1.4.0: its
/// server keeps every code point, zero-width ones joined to the cell before them, each regional indicator and each
/// modifier in a cell of its own, at its C library's widths, and sends them all in order). The state keeps them all,
/// the stock client's target needs nothing degraded, and the bytes it gets print the row as the program wrote it.
#[test]
fn a_stock_mosh_viewer_gets_every_code_point_the_program_printed() {
    let output = "\x1b[H\x1b[2J\u{1F469}\u{200D}\u{1F4BB} \u{1F1FA}\u{1F1F8} \u{2764}\u{FE0F} \u{263A}\u{FE0E} \u{1F44D}\u{1F3FD} e\u{301} end";
    let mut term = Term::new(Config { cols: 40, rows: 6, profile: crate::term::Profile::MOSH_SERVER, ..Config::default() });
    term.feed(output.as_bytes());
    let snapshot = term.snapshot();
    let row = &snapshot.buffers[0][0].line;
    let mut want: Vec<(String, bool)> = [
        ("\u{1F469}\u{200D}", true), ("-", false), ("\u{1F4BB}", true), ("-", false), (" ", false), ("\u{1F1FA}", false),
        ("\u{1F1F8}", false), (" ", false), ("\u{2764}\u{FE0F}", false), (" ", false), ("\u{263A}\u{FE0E}", false), (" ", false),
        ("\u{1F44D}", true), ("-", false), ("\u{1F3FD}", true), ("-", false), (" ", false), ("e\u{301}", false), (" ", false),
        ("e", false), ("n", false), ("d", false),
    ].iter().map(|(text, wide)| (text.to_string(), *wide)).collect();
    want.resize(40, (String::new(), false));
    // What a stock server sent for the row (the observed host bytes), and what the row's bytes print here.
    let stock = "\u{1F469}\u{200D}\u{1F4BB} \u{1F1FA}\u{1F1F8} \u{2764}\u{FE0F} \u{263A}\u{FE0E} \u{1F44D}\u{1F3FD} e\u{301} end";
    let bytes = String::from_utf8(render(None, &snapshot, &Target::MOSH, &Config::default())).unwrap();
    let mut printed = String::new();
    let mut chars = bytes.chars().peekable();
    while let Some(char) = chars.next() {
        if char == '\x1b' {
            // A CSI sequence: up to its final byte.
            chars.next();
            while chars.next_if(|char| !('\x40'..='\x7e').contains(char)).is_some() {}
            chars.next();
        } else if char >= ' ' {
            printed.push(char);
        }
    }
    let degraded = degrade(&snapshot, &Target::MOSH, &crate::term::Colors::default().palette);
    assert_eq!((cells(row), cells(&degraded.buffers[0][0].line), printed), (want.clone(), want, stock.to_string()));
}

/// A non-clustering target never gets half of a flag: a target whose regional indicators are narrow (a stock mosh
/// client) gets a flag as its two narrow halves side by side, and a lone regional indicator Ghostty made wide as a
/// replacement character; one with Ghostty's widths gets the flag (four cells' worth in two) as a replacement
/// character and keeps the lone one, which takes its two cells there.
#[test]
fn a_flag_is_never_cut_in_half() {
    let mut term = Term::new(Config { cols: 8, rows: 1, ..Config::default() });
    term.feed("\u{1F1FA}\u{1F1F8} \u{1F1FA}".as_bytes());
    let snapshot = term.snapshot();
    let ghostty_widths = Target { wcwidth: false, ..Target::MOSH };
    let got: Vec<Vec<(String, bool)>> = [Target::MOSH, ghostty_widths].iter()
        .map(|target| cells(&degrade(&snapshot, target, &crate::term::Colors::default().palette).buffers[0][0].line)).collect();
    let row = |cells: &[(&str, bool)]| -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = cells.iter().map(|(text, wide)| (text.to_string(), *wide)).collect();
        out.resize(8, (String::new(), false));
        out
    };
    let want = vec![
        row(&[("\u{1F1FA}", false), ("\u{1F1F8}", false), (" ", false), ("\u{FF1F}", true), ("-", false)]),
        row(&[("\u{FF1F}", true), ("-", false), (" ", false), ("\u{1F1FA}", true), ("-", false)]),
    ];
    assert_eq!(got, want);
}

/// The status apart from frames (`Status::render`): from every status the parity cases go through to every other (and
/// from a new terminal's), a receiver ends with what the program reported of the target status (not what the host
/// keeps: password input, bells and origin report counters; a receiver numbers the replayed reports locally); a target
/// without status gets nothing.
#[test]
fn any_status_turns_into_any_other() {
    let content = |mut status: Status| {
        for record in &mut status.records { record.serial = 0; }
        status
    };
    let mut statuses = vec![Status::default()];
    let mut term = Term::new(Config::default());
    for record in fixture::read("parity.stream") {
        match record.kind.as_str() {
            "case" => term = Term::new(Config::default()),
            "out" => {
                term.feed(&record.bytes);
                if !statuses.contains(term.status()) {
                    statuses.push(term.status().clone());
                }
            }
            _ => {}
        }
    }
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for a in &statuses {
        for b in &statuses {
            let mut receiver = Term::new(Config::default());
            receiver.feed(&Status::render(None, a, &Target::FULL));
            receiver.feed(&Status::render(Some(a), b, &Target::FULL));
            got.push((content(receiver.status().clone()), Status::render(Some(a), b, &Target::MOSH)));
            want.push((content(Status { password_input: false, bell: 0, ..b.clone() }), Vec::new()));
        }
    }
    assert_eq!((statuses.len() > 4, got), (true, want));
}

/// Events as a receiving terminal is told them (`Event::render`, the clipboards' bytes from a replica): fed to a new
/// terminal, the bells, notifications and clipboards written (their text) of every parity case come back the same.
#[test]
fn events_reach_a_receiver() {
    use crate::sync::{Event, Replica, Unit};
    let (mut got, mut want) = (Vec::new(), Vec::new());
    let mut term: Option<Term> = None;
    let mut done = |term: &Term| {
        let events: Vec<Event> = term.events(0).filter_map(|unit| if let Unit::Event { event, .. } = unit { Some(event) } else { None }).collect();
        let mut replica = Replica::new();
        let mut receiver = Term::new(Config::default());
        for event in &events {
            if let Event::Copy { contents, .. } = event {
                for content in contents {
                    replica.put(term.blob(&content.hash).unwrap().to_vec());
                }
            }
            receiver.feed(&event.render(&replica));
        }
        got.push(receiver.events(0).filter_map(|unit| if let Unit::Event { event, .. } = unit { Some(event) } else { None }).collect::<Vec<_>>());
        want.push(events.into_iter().filter_map(|event| match event {
            Event::Bell | Event::Notify { .. } => Some(event),
            Event::Copy { location, contents } => {
                let text: Vec<_> = contents.iter().filter(|content| content.mime == "text/plain").cloned().collect();
                (contents.is_empty() || !text.is_empty()).then_some(Event::Copy { location, contents: text })
            }
            _ => None,
        }).collect::<Vec<_>>());
    };
    for record in fixture::read("parity.stream") {
        match (record.kind.as_str(), &mut term) {
            ("case", Some(old)) => {
                done(old);
                term = None;
            }
            ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Config::default() })),
            ("out", Some(term)) => drop(term.feed(&record.bytes)),
            _ => {}
        }
    }
    done(&term.unwrap());
    assert_eq!((want.iter().flatten().count() > 10, got), (true, want));
}

/// A host's or program's text in a string this renderer emits (titles, a notification, a link) carries no control into
/// the terminal that reads it: what spelled another sequence (here an embedded clipboard write after an ESC or a C1)
/// stays text, and an OSC 52 selection is one of xterm's.
#[test]
fn text_in_emitted_strings_never_starts_a_sequence() {
    use crate::sync::{Event, Replica, Unit};
    let forged = "a\x1b]52;c;ZXZpbA==\x07b\u{9d}52;c;ZXZpbA==\u{9c}c";
    let mut state = Term::new(Config::default()).snapshot();
    (state.meta.title, state.meta.icon, state.meta.cwd) = (forged.into(), forged.into(), forged.into());
    let mut receiver = Term::new(Config::default());
    receiver.feed(&render(None, &state, &Target::FULL, &Config::default()));
    let copies = |term: &Term| term.events(0).filter(|unit| matches!(unit, Unit::Event { event: Event::Copy { .. }, .. })).count();
    assert_eq!(copies(&receiver), 0, "no clipboard write came out of a title");
    assert_eq!(receiver.snapshot().meta.title, "a]52;c;ZXZpbA==b52;c;ZXZpbA==c");
    let notify = Event::Notify { title: forged.into(), body: forged.into() }.render(&Replica::new());
    assert_eq!(notify.iter().filter(|byte| matches!(byte, 0x1b | 0x07)).count(), 2, "only its own OSC and ST");
    receiver.feed(&notify);
    assert_eq!(copies(&receiver), 0);
    assert_eq!(Event::Copy { location: b';', contents: Vec::new() }.render(&Replica::new()), b"\x1b]52;c;\x1b\\");
}
