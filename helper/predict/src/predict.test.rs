use super::{Config, Input, Predict, Stats, Write};
use crate::edit::blank;
use crate::input::{Action, decode};
use crate::session::{APPS, COMMANDS, SESSIONS, read};
use crate::sim::{Link, Outcome, run};
use term::{Line, Profile, Snapshot, Term, Wide};

/// Links like the bed's profiles: local, 4g-like (20 ms each way), 3g-like (75), high latency (250), slow 3g (1000).
const LINKS: [Link; 5] = [
    Link { delay: 0, loss: 0, jitter: 0, echo: 50, seed: 1, same: false },
    Link { delay: 20, loss: 0, jitter: 0, echo: 50, seed: 1, same: false },
    Link { delay: 75, loss: 0, jitter: 0, echo: 50, seed: 1, same: false },
    Link { delay: 250, loss: 0, jitter: 0, echo: 50, seed: 1, same: false },
    Link { delay: 1000, loss: 0, jitter: 0, echo: 50, seed: 1, same: false },
];

/// Sessions of line editors and programs typed into as a person does (not random keys).
const SCRIPTED: [&str; 11] = ["bash-edit", "wide", "bash-secret", "whiptail", "zsh", "fish", "dash", "python", "vim", "nano", "tmux"];
const PADDING: [&str; 2] = ["padding-bash", "padding-mc"];

fn median(outcome: &Outcome) -> u64 {
    let mut values: Vec<u64> = outcome.latencies.iter().flatten().copied().collect();
    values.sort();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

/// A row of the table in the README.
pub fn line(name: &str, link: &Link, outcome: &Outcome) -> String {
    let s = outcome.stats;
    let missing = outcome.latencies.iter().filter(|latency| latency.is_none()).count();
    format!("{name:12} {:5} ms: chars {:4} median {:5} ms missing {missing}, guesses {:4} drawn {:4} early {:4} undone {:3} hidden {:3} gone {:3}, waited {:3}, wrong screens {:3}",
        link.delay, outcome.latencies.len(), median(outcome), s.guesses, s.drawn, s.early, s.undone, s.hidden, s.gone, s.waited, outcome.wrong)
}

/// Every session over every link, and over lossy, jittery ones (states lost, late, out of order): the screen ends
/// exactly as the server's with nothing left guessed, and nothing typed into a prompt that does not echo is ever drawn.
#[test]
fn every_session_settles_and_draws_no_secret() {
    let lossy = (1..=3).map(|seed| Link { delay: 40, loss: 15, jitter: 60, echo: 50, seed, same: false });
    let (mut found, mut expected) = (Vec::new(), Vec::new());
    for name in SESSIONS.into_iter().chain(APPS) {
        for link in LINKS.into_iter().chain(lossy.clone()) {
            // Guesses underlined on the lossy links (drawing differs, what settles does not).
            let outcome = run(name, link, Config { underline: link.loss > 0, ..Config::default() });
            found.push((name, link.delay, link.seed, outcome.settled, outcome.secret));
            expected.push((name, link.delay, link.seed, true, 0));
        }
    }
    assert_eq!(found, expected);
}

/// A program typed into as a person does never shows a guess it then takes back: what is drawn is what it echoes. The
/// agents too (codex draws its input box on another row as what is above it grows: guesses follow the line).
/// Not covered: two people typing into the same line at once over a link slower than their typing (tmux, 1000 ms).
/// Known: fish's autosuggestions (text right of the cursor that typed text replaces) are guessed as text the typed
/// text is inserted before; three such guesses are drawn on fast links before inserts back off.
#[test]
fn line_editors_never_show_a_wrong_guess() {
    let (mut found, mut expected) = (Vec::new(), Vec::new());
    for name in SCRIPTED.into_iter().chain(APPS) {
        for link in LINKS.into_iter().filter(|link| name != "tmux" || link.delay <= 250) {
            found.push((name, link.delay, run(name, link, Config::default()).stats.undone));
            expected.push((name, link.delay, if name == "fish" && link.delay <= 20 { 3 } else { 0 }));
        }
    }
    assert_eq!(found, expected);
}

/// Over links up to a high latency most characters typed show before a round trip (median): the first key typed on a
/// new line where no prompt echoed before waits for the program to echo one, the rest show at once.
#[test]
fn typing_shows_before_the_round_trip() {
    let editors = ["bash-edit", "wide", "zsh", "dash", "python", "vim", "nano", "fuzz-bash", "fuzz-fish", "fuzz-vim"];
    let (mut found, mut expected) = (Vec::new(), Vec::new());
    for name in editors {
        for link in &LINKS[1..4] {
            found.push((name, link.delay, median(&run(name, *link, Config::default())) < 2 * link.delay));
            expected.push((name, link.delay, true));
        }
    }
    assert_eq!(found, expected);
}

/// The table in the README (`cargo test -- --ignored --nocapture table`).
#[test]
#[ignore]
fn table() {
    for name in SESSIONS.into_iter().chain(APPS) {
        for link in LINKS {
            eprintln!("{}", line(name, &link, &run(name, link, Config::default())));
        }
    }
}

/// What is guessed and drawn depends on states' contents, not on their versions (states made from different bases
/// share versions in a mosh client): every session plays the same with every state at one version.
#[test]
fn states_are_told_apart_by_content_not_version() {
    let (mut found, mut expected) = (Vec::new(), Vec::new());
    for name in SESSIONS.into_iter().chain(APPS) {
        for link in [LINKS[1], LINKS[3]] {
            found.push((name, link.delay, run(name, Link { same: true, ..link }, Config::default())));
            expected.push((name, link.delay, run(name, link, Config::default())));
        }
    }
    assert_eq!(found, expected);
}

/// Whatever comes in, in any order (any bytes typed, acknowledgments going back, numbers out of order, sizes changing,
/// states of programs from the recordings): no panic, every drawn screen is the state's shape, and once every key is
/// acknowledged and the time is past every deadline the screen is the state's, nothing left guessed. FUZZ_SEEDS runs more.
#[test]
fn any_input_in_any_order_settles() {
    let seeds: u64 = std::env::var("FUZZ_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(24);
    use crate::session::read;
    use crate::sim::Random;
    let pieces: [&[u8]; 16] = [
        b"a", b"Z", b" ", "日".as_bytes(), "é".as_bytes(), "🙂".as_bytes(), b"\x7f", b"\x08", b"\x1b[D", b"\x1bOC", b"\x1b[3~",
        b"\r", b"\x1b", b"\x1b[200~ab\ncd\x1b[201~", b"\xff\xfe", b"\x03",
    ];
    let mut found = Vec::new();
    for seed in 1..=seeds {
        let mut random = Random(seed * 7919);
        let names: Vec<&str> = SESSIONS.into_iter().chain(APPS).collect();
        let name = names[random.below(names.len() as u64) as usize];
        let outputs: Vec<Vec<u8>> = read(name).into_iter().filter(|r| r.kind == "out").map(|r| r.bytes).collect();
        let mut server = term::Term::new(term::Config { cols: 120, rows: 40, scrollback: 0, ..term::Config::default() });
        let mut predict = super::Predict::new(Config { underline: seed % 2 == 0, ..Config::default() });
        let (mut now, mut number, mut fine) = (0, 0, true);
        for output in &outputs {
            server.feed(output);
            for _ in 0..random.below(4) {
                now += random.below(300);
                match random.below(6) {
                    0 | 1 => predict.input(now, pieces[random.below(16) as usize]),
                    2 => {
                        number += random.below(3);
                        predict.sent(if random.below(8) == 0 { number / 2 } else { number });
                    }
                    3 if random.below(20) == 0 => drop(server.resize(40 + random.below(100) as u16, 10 + random.below(40) as u16)),
                    _ => predict.update(now, &server.snapshot(), random.below(number + 2)),
                }
                let state = server.snapshot();
                let mut drawn = state.clone();
                predict.draw(&mut drawn);
                let display = &drawn.frame.display;
                let rows = &drawn.buffers[usize::from(display.alt)];
                fine &= display.x < display.cols && usize::from(display.y) < rows.len()
                    && rows.iter().all(|row| row.line.cells.len() == usize::from(display.cols));
            }
        }
        let state = server.snapshot();
        predict.sent(number + 1);
        for step in 0..3 {
            predict.update(now + 10_000 * (step + 1), &state, number + 1);
        }
        let mut drawn = state.clone();
        predict.draw(&mut drawn);
        found.push((seed, fine, drawn == state, predict.pending()));
    }
    assert_eq!(found, (1..=seeds).map(|seed| (seed, true, true, 0)).collect::<Vec<_>>());
}

/// A line as seen: each cell's text and width (an erased cell a space).
fn seen(line: &Line) -> Vec<(String, Wide)> {
    (0..line.cells.len()).map(|x| if blank(line, x) { (" ".into(), Wide::Narrow) } else { (line.text(line.cells[x]), line.cells[x].wide) }).collect()
}

/// What typing shows: the buffer, the cursor's column and its line as seen.
fn typing(snapshot: &Snapshot) -> (bool, u16, Vec<(String, Wide)>) {
    let display = &snapshot.frame.display;
    (display.alt, display.x, seen(&snapshot.buffers[usize::from(display.alt)][usize::from(display.y)].line))
}

/// Per session and profile: keys typed while frozen by kind (text of zero width, narrow, wide; other keys), those of
/// them guessed when typed, those whose echo was drawn before the server had them; screens drawn that no server state
/// had; whether the screen was the server's own each time it caught up.
type Frozen = (&'static str, &'static str, [usize; 4], [usize; 4], [usize; 4], usize, bool);

/// `server`: the server terminal's profile; `profile`: the one the predictor is given.
fn frozen(name: &'static str, label: &'static str, server: Profile, profile: Profile) -> Frozen {
    let width = |bytes: &[u8]| {
        let mut term = Term::new(term::Config { cols: 8, rows: 1, scrollback: 0, profile: server, ..term::Config::default() });
        term.feed(b"a");
        term.feed(bytes);
        usize::from(term.frame().display.x) - 1
    };
    let mut predict = super::Predict::new(Config { profile, ..Config::default() });
    let (mut terminal, mut line, mut keys) = (None::<Term>, 0, 0);
    // While frozen: the screens the server showed since (the state the predictor has first), and the screen drawn after
    // the last key typed with its kind (judged once the server's echo of it is in).
    let (mut screens, mut drawn) = (Vec::<Snapshot>::new(), None::<(usize, Snapshot)>);
    let (mut typed, mut guessed, mut ahead, mut wrong, mut settled) = ([0; 4], [0; 4], [0; 4], 0, true);
    let mut judge = |server: &Term, screens: &mut Vec<Snapshot>, drawn: &mut Option<(usize, Snapshot)>| {
        screens.push(server.snapshot());
        let Some((kind, shown)) = drawn.take() else { return };
        // The cursor's line is the predictor's, the rest the state the server froze at (a program may redraw it meanwhile).
        let rows = |s: &Snapshot| s.buffers[usize::from(s.frame.display.alt)].iter().map(|row| seen(&row.line)).collect::<Vec<_>>();
        let (y, frozen) = (usize::from(shown.frame.display.y), rows(&screens[0]));
        let rest = rows(&shown).into_iter().enumerate().all(|(at, row)| at == y || frozen.get(at) == Some(&row));
        match screens.iter().rposition(|screen| typing(screen) == typing(&shown)).filter(|_| rest) {
            None => wrong += 1,
            Some(at) if at + 1 == screens.len() && typing(&screens[at - 1]) != typing(&screens[at]) => ahead[kind] += 1,
            _ => {}
        }
    };
    let records = read(name);
    for (index, record) in records.iter().enumerate() {
        let now = record.at / 1000;
        match record.kind.as_str() {
            "size" if terminal.is_none() => {
                terminal = Some(Term::new(term::Config { cols: record.size.0, rows: record.size.1, scrollback: 0, profile: server, ..term::Config::default() }))
            }
            "size" => drop(terminal.as_mut().unwrap().resize(record.size.0, record.size.1)),
            "out" => {
                let server = terminal.as_mut().unwrap();
                server.feed(&record.bytes);
                if screens.is_empty() {
                    predict.update(now, &server.snapshot(), keys);
                }
            }
            "key" | "secret" => {
                let server = terminal.as_ref().unwrap();
                let actions = decode(&record.bytes);
                let barrier = actions.contains(&Action::Barrier);
                if !screens.is_empty() {
                    judge(server, &mut screens, &mut drawn);
                }
                // The line's first two keys go through; the rest wait in the frozen server until the line ends.
                if !screens.is_empty() && barrier {
                    settled &= resume(&mut predict, now, server, keys);
                    screens.clear();
                }
                if screens.is_empty() && !barrier && line >= 2 {
                    screens.push(server.snapshot());
                }
                line = if barrier { 0 } else { line + 1 };
                let before = predict.stats().guesses;
                predict.input(now, &record.bytes);
                keys += 1;
                predict.sent(keys);
                if !screens.is_empty() {
                    let kind = match &actions[..] {
                        [Action::Text(_)] => width(&record.bytes).min(2),
                        _ => 3,
                    };
                    typed[kind] += 1;
                    guessed[kind] += usize::from(predict.stats().guesses > before);
                    let mut shown = screens[0].clone();
                    predict.draw(&mut shown);
                    drawn = Some((kind, shown));
                }
            }
            _ => {}
        }
        if index + 1 == records.len() && !screens.is_empty() {
            judge(terminal.as_ref().unwrap(), &mut screens, &mut drawn);
            settled &= resume(&mut predict, now, terminal.as_ref().unwrap(), keys);
        }
    }
    (name, label, typed, guessed, ahead, wrong, settled)
}

/// The server catches up: its state with every key acknowledged, then again at the predictor's deadline (the guesses'
/// time past); the screen is the state.
fn resume(predict: &mut super::Predict, now: u64, server: &Term, keys: u64) -> bool {
    let state = server.snapshot();
    predict.update(now, &state, keys);
    if let Some(at) = predict.deadline() {
        predict.update(at, &state, keys);
    }
    let mut drawn = state.clone();
    predict.draw(&mut drawn);
    drawn == state
}

/// The server frozen (SIGSTOP) while text is typed: on every line of every session, the keys after the line's first two
/// reach the server only when the line ends (at its barrier key, or the session's end); no state or acknowledgment comes
/// meanwhile. Every screen drawn during the freeze is the state it froze at but for the line the cursor is on, and that
/// line and the cursor are what the server shows then or after some of the keys (guesses of its echo, nothing else);
/// when it catches up the screen is its own. Wide
/// characters are guessed like narrow ones; a zero-width one (a combining mark) is not. With both profiles: widths are
/// the server's terminal's, the predictor given the same; given another (`mixed`), an emoji the tables disagree on is
/// guessed wrong.
#[test]
fn a_frozen_server_shows_only_what_it_then_draws() {
    let (ghostty, mosh) = (Profile::GHOSTTY, Profile::MOSH_SERVER);
    let mut found: Vec<Frozen> = SESSIONS.into_iter().chain(APPS)
        .flat_map(|name| [frozen(name, "ghostty", ghostty, ghostty), frozen(name, "mosh", mosh, mosh)]).collect();
    found.push(frozen("wide", "mixed", ghostty, mosh));
    const G: &str = "ghostty";
    const M: &str = "mosh";
    const X: &str = "mixed";
    // Screens no state had: fish's autosuggestions (typed text replaces them; guessed as inserted before them), the second
    // tmux client's text landing in the line, zsh without a configuration inserting `~` for Delete, a tty's own echo
    // (python's input() without readline, cat: cursor keys and Delete echo as `^[[D`, a wide character is erased one
    // column), and mixed widths. None is taken back before the server catches up (nothing is judged without a state).
    #[rustfmt::skip]
    let expected: Vec<Frozen> = vec![
        ("bash-edit", G, [0, 40, 4, 8], [0, 40, 4, 8], [0, 40, 4, 8], 0, true),
        ("bash-edit", M, [0, 40, 4, 8], [0, 40, 4, 8], [0, 40, 4, 8], 0, true),
        ("wide", G, [1, 141, 66, 10], [0, 118, 59, 10], [0, 118, 59, 10], 0, true),
        ("wide", M, [1, 142, 65, 10], [0, 119, 58, 10], [0, 119, 58, 10], 0, true),
        ("bash-secret", G, [0, 149, 0, 1], [0, 149, 0, 1], [0, 121, 0, 1], 0, true),
        ("bash-secret", M, [0, 149, 0, 1], [0, 149, 0, 1], [0, 121, 0, 1], 0, true),
        ("whiptail", G, [0, 11, 0, 1], [0, 11, 0, 1], [0, 0, 0, 0], 0, true),
        ("whiptail", M, [0, 11, 0, 1], [0, 11, 0, 1], [0, 0, 0, 0], 0, true),
        ("zsh", G, [0, 22, 0, 7], [0, 22, 0, 7], [0, 22, 0, 7], 0, true),
        ("zsh", M, [0, 22, 0, 7], [0, 22, 0, 7], [0, 22, 0, 7], 0, true),
        ("fish", G, [0, 36, 0, 0], [0, 36, 0, 0], [0, 0, 0, 0], 17, true),
        ("fish", M, [0, 36, 0, 0], [0, 36, 0, 0], [0, 0, 0, 0], 17, true),
        ("dash", G, [0, 15, 0, 1], [0, 15, 0, 1], [0, 15, 0, 1], 0, true),
        ("dash", M, [0, 15, 0, 1], [0, 15, 0, 1], [0, 15, 0, 1], 0, true),
        ("python", G, [0, 29, 0, 2], [0, 29, 0, 2], [0, 18, 0, 0], 0, true),
        ("python", M, [0, 29, 0, 2], [0, 29, 0, 2], [0, 18, 0, 0], 0, true),
        ("vim", G, [0, 29, 0, 4], [0, 29, 0, 4], [0, 29, 0, 4], 0, true),
        ("vim", M, [0, 29, 0, 4], [0, 29, 0, 4], [0, 29, 0, 4], 0, true),
        ("nano", G, [0, 17, 0, 3], [0, 17, 0, 3], [0, 5, 0, 3], 0, true),
        ("nano", M, [0, 17, 0, 3], [0, 17, 0, 3], [0, 5, 0, 3], 0, true),
        ("tmux", G, [0, 61, 0, 0], [0, 61, 0, 0], [0, 50, 0, 0], 11, true),
        ("tmux", M, [0, 61, 0, 0], [0, 61, 0, 0], [0, 50, 0, 0], 11, true),
        ("fuzz-bash", G, [0, 156, 13, 32], [0, 132, 10, 21], [0, 95, 6, 14], 0, true),
        ("fuzz-bash", M, [0, 156, 13, 32], [0, 132, 10, 21], [0, 95, 6, 14], 0, true),
        ("fuzz-zsh", G, [0, 200, 13, 47], [0, 125, 9, 19], [0, 71, 3, 4], 14, true),
        ("fuzz-zsh", M, [0, 200, 13, 47], [0, 125, 9, 19], [0, 71, 3, 4], 14, true),
        ("fuzz-fish", G, [0, 156, 11, 36], [0, 111, 10, 17], [0, 111, 10, 11], 0, true),
        ("fuzz-fish", M, [0, 156, 11, 36], [0, 111, 10, 17], [0, 111, 10, 11], 0, true),
        ("fuzz-python", G, [0, 165, 15, 46], [0, 125, 9, 30], [0, 32, 1, 5], 51, true),
        ("fuzz-python", M, [0, 165, 15, 46], [0, 125, 9, 30], [0, 32, 1, 5], 51, true),
        ("fuzz-cat", G, [0, 163, 0, 31], [0, 126, 0, 17], [0, 43, 0, 4], 57, true),
        ("fuzz-cat", M, [0, 163, 0, 31], [0, 126, 0, 17], [0, 43, 0, 4], 57, true),
        ("fuzz-vim", G, [0, 173, 18, 52], [0, 141, 13, 43], [0, 104, 11, 39], 0, true),
        ("fuzz-vim", M, [0, 173, 18, 52], [0, 141, 13, 43], [0, 104, 11, 39], 0, true),
        ("app-codex", G, [0, 54, 0, 0], [0, 54, 0, 0], [0, 39, 0, 0], 0, true),
        ("app-codex", M, [0, 54, 0, 0], [0, 54, 0, 0], [0, 39, 0, 0], 0, true),
        ("app-claude", G, [0, 67, 0, 0], [0, 67, 0, 0], [0, 67, 0, 0], 0, true),
        ("app-claude", M, [0, 67, 0, 0], [0, 67, 0, 0], [0, 67, 0, 0], 0, true),
        ("app-pi", G, [0, 48, 0, 0], [0, 48, 0, 0], [0, 37, 0, 0], 0, true),
        ("app-pi", M, [0, 48, 0, 0], [0, 48, 0, 0], [0, 37, 0, 0], 0, true),
        ("wide", X, [1, 141, 66, 10], [0, 118, 59, 10], [0, 118, 58, 10], 1, true),
    ];
    assert_eq!(found, expected);
}

/// The same real recording on both sides of a delayed link. Only log metadata is synthesized: terminal output is
/// always the program's recorded output. A write's end counts its source's bytes, never another source's bytes.
fn logged(name: &str, delay: u64, gaps: bool) -> (Stats, bool, usize, [u32; 4], Vec<Option<u64>>) {
    use std::collections::BTreeMap;
    enum Event { Record(usize), Written(Write), Frame(Snapshot, Vec<Write>, u64) }
    let records = read(name);
    let size = records[0].size;
    let mut server = Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, ..term::Config::default() });
    let config = Config::default();
    let runs = crate::sim::runs(&records, &config);
    let mut predict = Predict::new(config);
    let mut events = BTreeMap::new();
    let (mut own, mut other, mut order) = (0, 0, 0);
    for (index, record) in records.iter().enumerate() {
        let at = record.at / 1000;
        order += 1;
        if matches!(record.kind.as_str(), "key" | "secret" | "other") {
            let offset = if record.kind == "other" { &mut other } else { &mut own };
            *offset += record.bytes.len() as u64;
            events.insert((at + delay, order), Event::Written(Write { own: record.kind != "other", end: *offset }));
        }
        order += 1;
        events.insert((at + if matches!(record.kind.as_str(), "key" | "secret") { 0 } else { delay }, order), Event::Record(index));
    }
    let (mut writes, mut written, mut sent, mut secret) = (Vec::new(), 0, 0, 0);
    let mut secrets = std::collections::HashSet::new();
    let mut last = None;
    let (mut typed, mut shown, mut pending, mut latencies) = (0, String::new(), Vec::new(), vec![None; runs.len()]);
    for _ in 0..events.len() * 3 + 1 {
        let Some(((now, _), event)) = events.pop_first() else { break };
        let mut capture = false;
        match event {
            Event::Record(index) => {
                let record = &records[index];
                match record.kind.as_str() {
                    "key" | "secret" => {
                        if let Some(run) = &runs[typed] { pending.push((typed, now, shown.matches(run.as_str()).count())); }
                        typed += 1;
                        let before = predict.stats().inputs;
                        let drawn = predict.stats().drawn;
                        predict.input(now, &record.bytes);
                        if decode(&record.bytes) == [Action::Barrier] {
                            assert_eq!(predict.stats().drawn, drawn, "{name} {delay}: a barrier must not validate an old guess");
                        }
                        sent += record.bytes.len() as u64;
                        predict.sent(sent);
                        if record.kind == "secret" { secrets.extend(before + 1..=predict.stats().inputs); }
                    }
                    "out" => { server.feed(&record.bytes); capture = true; }
                    "size" => { server.resize(record.size.0, record.size.1); capture = true; }
                    _ => {}
                }
            }
            Event::Written(write) => {
                if write.own { written = write.end; }
                writes.push(write);
                capture = true;
            }
            Event::Frame(state, log, ack) => {
                let start = if gaps { log.len() } else { 0 };
                predict.observe(now, &state, Input { start: start as u64, written: ack, writes: &log[start..] });
                last = Some((state, log, ack, now));
            }
        }
        secret += predict.drawn_inputs().iter().filter(|input| secrets.contains(input)).count();
        if let Some((state, ..)) = &last {
            let mut drawn = state.clone();
            predict.draw(&mut drawn);
            shown = crate::sim::picture(&drawn);
            pending.retain(|(key, at, count)| {
                let visible = shown.matches(runs[*key].as_deref().unwrap()).count() > *count;
                if visible { latencies[*key] = Some(now - at); }
                !visible
            });
        }
        if capture {
            order += 1;
            events.insert((now + delay, order), Event::Frame(server.snapshot(), writes.clone(), written));
        }
    }
    let (state, log, ack, now) = last.unwrap();
    let start = if gaps { log.len() } else { 0 };
    for step in 1..=3 {
        predict.observe(now + 10_000 * step, &state, Input { start: start as u64, written: ack, writes: &log[start..] });
    }
    let mut drawn = state.clone();
    predict.draw(&mut drawn);
    let latencies = latencies.into_iter().zip(runs).filter(|(_, run)| run.is_some()).map(|(latency, _)| latency).collect();
    (predict.stats(), drawn == state && predict.pending() == 0, secret, predict.need, latencies)
}

#[test]
fn log_confirms_only_input_the_host_wrote() {
    // A real first key and its echo, with another viewer credited for the echo. Equal text must not confirm our
    // still-unwritten key. Repeating that frame/log and later receiving an older boundary must be idempotent.
    let records = read("bash-edit");
    let size = records[0].size;
    let mut server = Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, ..term::Config::default() });
    let mut predict = Predict::new(Config::default());
    let mut key = None;
    for record in records {
        if record.kind == "out" { server.feed(&record.bytes); }
        if record.kind == "key" {
            if key.is_some() { break; }
            predict.observe(0, &server.snapshot(), Input { start: 0, written: 0, writes: &[] });
            predict.input(1, &record.bytes);
            predict.sent(record.bytes.len() as u64);
            key = Some(record.bytes.len() as u64);
        }
    }
    let state = server.snapshot();
    let writes = [Write { own: false, end: key.unwrap() }];
    predict.observe(2, &state, Input { start: 0, written: 0, writes: &writes });
    let stats = predict.stats();
    for _ in 0..2 {
        predict.observe(2, &state, Input { start: 0, written: 0, writes: &writes });
    }
    predict.observe(2, &state, Input { start: 0, written: 0, writes: &[] });
    assert_eq!((stats.confirmed, stats.hidden_attributed, predict.stats() == stats, predict.pending()), (0, 1, true, 1));
}

#[test]
fn log_attributes_other_viewers_without_teaching_a_miss() {
    let mut found = Vec::new();
    for delay in [0, 20, 75, 250, 1000] {
        let (stats, settled, secret, need, _) = logged("tmux", delay, false);
        eprintln!("logged tmux {delay}: {stats:?}; need {need:?}");
        found.push((settled, secret, stats.undone, stats.unknown, stats.hidden_unknown, stats.attributed > 0 || delay < 1000, need));
    }
    assert_eq!(found, vec![(true, 0, 0, 0, 0, true, [0; 4]); 5]);
}

#[test]
fn log_gaps_do_not_train_failures_and_all_recordings_settle() {
    let mut found = Vec::new();
    for name in SESSIONS.into_iter().chain(APPS) {
        for gaps in [false, true] {
            let (stats, settled, secret, need, _) = logged(name, 75, gaps);
            found.push((name, gaps, settled, secret, !gaps || (stats.undone == 0 && need == [0; 4])));
        }
    }
    let expected: Vec<_> = SESSIONS.into_iter().chain(APPS).flat_map(|name| [false, true].map(|gap| (name, gap, true, 0, true))).collect();
    assert_eq!(found, expected);
}

/// Reproducible before/after counts with the exact completed-write log, not the legacy delayed echo ack.
#[test]
#[ignore]
fn logged_table() {
    for name in SESSIONS.into_iter().chain(APPS).chain(COMMANDS).chain(PADDING) {
        for delay in [0, 20, 75, 250, 1000] {
            let (stats, settled, secret, _, latencies) = logged(name, delay, false);
            let mut visible: Vec<_> = latencies.iter().flatten().copied().collect();
            visible.sort_unstable();
            let median = visible.get(visible.len() / 2).copied();
            let p95 = visible.get(visible.len() * 95 / 100).copied();
            let missing = latencies.len() - visible.len();
            eprintln!("log {name} {delay}: {stats:?}, settled {settled}, secret {secret}, latency {median:?}/{p95:?}, missing {missing}/{}", latencies.len());
        }
    }
}

#[test]
fn command_lines_alone_and_shared_settle_without_secrets() {
    let found: Vec<_> = COMMANDS.into_iter().flat_map(|name| [0, 20, 75, 250, 1000].map(move |delay| {
        let (_, settled, secret, _, _) = logged(name, delay, false);
        (name, delay, settled, secret)
    })).collect();
    let expected: Vec<_> = COMMANDS.into_iter().flat_map(|name| [0, 20, 75, 250, 1000].map(move |delay| (name, delay, true, 0))).collect();
    assert_eq!(found, expected);
}

/// Spatial learning must remove repeated visible failures without taking away confirmed guesses on this recording.
/// The reference counts were captured before limits; delays only affect replay, never the recorded program output.
#[test]
fn learned_columns_reduce_rollbacks_without_losing_confirmations() {
    let reference = [
        ("fish", 0, 4, 20), ("fish", 20, 4, 20), ("fish", 75, 4, 11), ("fish", 250, 3, 26), ("fish", 1000, 0, 0),
        ("shared-mc", 0, 3, 160), ("shared-mc", 20, 5, 154), ("shared-mc", 75, 11, 148),
        ("shared-mc", 250, 34, 135), ("shared-mc", 1000, 101, 123),
        ("fuzz-cat", 75, 11, 164),
    ];
    let (mut found, mut total) = (Vec::new(), 0);
    for (name, delay, undone, confirmed) in reference {
        let (stats, settled, secret, _, _) = logged(name, delay, false);
        eprintln!("limits {name} {delay}: {stats:?}");
        total += stats.undone;
        found.push((settled, secret, stats.undone <= undone, stats.confirmed >= confirmed));
    }
    assert_eq!((found, total < 180), (vec![(true, 0, true, true); 11], true));
}

/// Repeated real Backspace keys at bash's prompt and mc's command field, including wide text and typing again after
/// the field is empty. While output is withheld the whole drawn row/cursor must be one the program actually shows.
#[test]
fn backspace_spam_preserves_left_padding() {
    let mut found = Vec::new();
    for name in PADDING {
        for profile in [Profile::GHOSTTY, Profile::MOSH_SERVER] {
            let (_, _, _, _, ahead, wrong, settled) = frozen(name, "padding", profile, profile);
            found.push((wrong, settled, ahead.iter().sum::<usize>() > 0));
        }
        for delay in [0, 20, 75, 250, 1000] {
            let (stats, settled, secret, _, _) = logged(name, delay, false);
            found.push((stats.undone as usize, settled && secret == 0, stats.early > 0));
        }
    }
    assert_eq!(found, vec![(0, true, true); 14]);
}

#[test]
fn drawing_borrows_until_a_guess_can_change_the_screen() {
    use std::borrow::Cow;
    use term::Unit;

    let bytes = |state: &Snapshot| {
        let mut units = vec![Unit::Frame(state.frame.clone())];
        units.extend(state.buffers.iter().flatten().cloned().map(Unit::Row));
        term::frames::write(1, &units)
    };
    let mut server = Term::new(term::Config { cols: 20, rows: 2, scrollback: 0, ..Default::default() });
    let mut predict = Predict::new(Config { underline: true, ..Default::default() });
    server.feed(b"$ ");
    let idle = server.snapshot();
    predict.update(0, &idle, 0);
    predict.input(1, b"a");
    predict.sent(1);
    assert!(matches!(predict.drawing(&idle), Cow::Borrowed(s) if std::ptr::eq(s, &idle)), "unconfirmed guesses must not require a copy");

    server.feed(b"a");
    let base = server.snapshot();
    predict.update(2, &base, 1);
    predict.input(3, b"b");
    let mut reference = base.clone();
    predict.draw(&mut reference);
    assert_ne!(bytes(&reference), bytes(&base), "fixture must draw an active guess");
    let drawing = predict.drawing(&base);
    assert!(matches!(drawing, Cow::Owned(_)), "a visible guess requires a copy");
    assert_eq!(bytes(&drawing), bytes(&reference));

    let mut replaced = base;
    replaced.buffers[0][0].id += 100;
    assert!(matches!(predict.drawing(&replaced), Cow::Borrowed(s) if std::ptr::eq(s, &replaced)));
}

/// A new foreground program cannot inherit pending text, a proven prompt or failure learning, even when its screen
/// is identical. Stream offsets/log positions and lifetime counters still refer to this viewer's same connection.
#[test]
fn a_program_change_drops_predictions_and_learning() {
    let records = read("bash-edit");
    let size = records[0].size;
    let mut server = Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, ..term::Config::default() });
    let mut predict = Predict::new(Config::default());
    let (mut end, mut count, mut writes) = (0, 0, Vec::new());
    for record in records {
        match record.kind.as_str() {
            "out" => { server.feed(&record.bytes); }
            "key" => {
                count += 1;
                predict.observe(count, &server.snapshot(), Input { start: 0, written: end, writes: &writes });
                predict.input(count, &record.bytes);
                end += record.bytes.len() as u64;
                predict.sent(end);
                writes.push(Write { own: true, end });
                if count == 3 { break; }
            }
            _ => {}
        }
    }
    assert!(!predict.prompts.is_empty() && predict.pending() > 0);
    predict.need = [1, 2, 4, 8];
    let stats = predict.stats();
    let history = predict.history.clone();
    let (sent, ack, gone) = (predict.sent, predict.ack, predict.guesses.len() as u64);
    let state = server.snapshot();
    predict.reset();
    let mut shown = state.clone();
    predict.draw(&mut shown);
    assert_eq!(((shown, predict.pending(), predict.need, predict.streak, predict.prompts.len(),
        predict.context.is_none(), predict.base.is_none(), predict.limit.is_none(), predict.barrier.is_none(), predict.requeued),
        (predict.history.clone(), predict.sent, predict.ack, predict.stats())),
        ((state, 0, [0; 4], [0; 4], 0, true, true, true, true, false),
        (history, sent, ack, Stats { gone: stats.gone + gone, ..stats })));
}
