//! Feeds recorded streams and cases (*.stream, fixtures/corpus.py's format; `case` records start a new terminal) to this
//! crate's terminal and to upstream Ghostty's (libghostty-vt) side by side and compares, after every piece, everything
//! both expose (`screen::State`: cells with their protection and semantic content, rows' wrap flags and prompt marks,
//! the cursor, modes, pointer, title, working directory, colors, progress, program status, the scrollback's length and
//! newest rows, kitty graphics placements), every reply (but those the app's side gives otherwise: `effects::replies`)
//! and what the program made happen (bell, notifications, prompt steps, clipboard, window resizes: `effects`). Kitty
//! graphics on; libghostty-vt answers as the app does (`effects::install`). Both start with grapheme clustering and
//! cursor blinking on (the app's defaults).
//! Prints each stream's count of pieces that differ and its first differences.
//! With `bench` first: how fast each takes the bytes in (see `bench`); with `SWIFT_TERM` naming a build of the app's
//! Swift terminal (Vendor/Term with `swift/Glue.swift`, helper/verify.md), that one too. With `kitty` or `parity`
//! first: libghostty-vt's transcript of kitty graphics or of the parity cases (`transcript`, `parity`). With `keys`: key
//! encoding against libghostty-vt's key encoder (`keys`).
//! Usage: GHOSTTY_VT=PREFIX cargo run --release --manifest-path ghostty/Cargo.toml -- [bench|kitty|parity] STREAM_OR_DIRECTORY...
//! or `-- keys`
//! (run with LD_LIBRARY_PATH=PREFIX/lib)

mod effects;
mod keys;
mod kitty;
mod screen;
mod swift;

use dispatch_protocol_term::{Config, Event, Note, Scanner, Term, Unit};
use effects::Effects;
use screen::{ModeConfig, State, differences, ghostty, mine};
use std::ffi::c_void;
use swift::{Swift, text};

unsafe extern "C" {
    fn ghostty_terminal_new(allocator: *const c_void, terminal: *mut *mut c_void, cols: u16, rows: u16) -> i32;
    fn ghostty_terminal_free(terminal: *mut c_void);
    fn ghostty_terminal_set(terminal: *mut c_void, option: i32, value: *const c_void) -> i32;
    fn ghostty_terminal_vt_write(terminal: *mut c_void, data: *const u8, len: usize);
    fn ghostty_terminal_resize(terminal: *mut c_void, cols: u16, rows: u16, width: u32, height: u32) -> i32;
    fn clock_gettime(clock: i32, time: *mut [i64; 2]) -> i32;
}

/// The calling thread's CPU time in seconds (Linux CLOCK_THREAD_CPUTIME_ID): the machine is shared, and time other
/// programs take on the core is not the terminals'.
fn cpu() -> f64 {
    let mut time = [0i64; 2];
    // SAFETY: a timespec (seconds, nanoseconds) to fill.
    assert_eq!(unsafe { clock_gettime(3, &mut time) }, 0);
    time[0] as f64 + time[1] as f64 * 1e-9
}

/// A libghostty-vt terminal and what it wrote back and did (`effects::install`; kitty graphics on: `kitty::enable`).
struct Ghostty(*mut c_void, Box<Effects>);

impl Ghostty {
    /// `bytes`: the scrollback's limit in bytes of its pages (pruned a page at a time; 0: none kept), else no limit (its
    /// default keeps about one page).
    fn new(cols: u16, rows: u16, bytes: Option<usize>) -> Ghostty {
        let mut terminal = std::ptr::null_mut();
        // SAFETY: the C API as its headers declare it; a null allocator is the default one.
        unsafe {
            assert_eq!(ghostty_terminal_new(std::ptr::null(), &mut terminal, cols, rows), 0);
            // Bytes (27) limited or not, lines (28) not.
            let limit = bytes.as_ref().map_or(std::ptr::null(), |value| (value as *const usize).cast());
            assert_eq!(ghostty_terminal_set(terminal, 27, limit), 0);
            assert_eq!(ghostty_terminal_set(terminal, 28, std::ptr::null()), 0);
            if std::env::var_os("GHOSTTY_REPORTS").is_some() {
                let enabled = true;
                for option in [32, 44] {
                    assert_eq!(ghostty_terminal_set(terminal, option, (&enabled as *const bool).cast()), 0);
                }
            }
            // Modes it refuses as reset defaults (cursor blinking) are set by their sequence instead.
            for mode in [2027u16, 12] {
                let config = ModeConfig { mode, value: true };
                if ghostty_terminal_set(terminal, 33, (&config as *const ModeConfig).cast()) != 0 {
                    let set = format!("\x1b[?{mode}h");
                    ghostty_terminal_vt_write(terminal, set.as_ptr(), set.len());
                }
            }
        }
        let mut effects = Box::new(Effects::default());
        effects::install(terminal, &mut *effects);
        kitty::enable(terminal);
        // SAFETY: as above; a cell of 10x20 pixels (what kitty graphics count cells with), as this crate's default.
        unsafe { ghostty_terminal_resize(terminal, cols, rows, 10, 20) };
        Ghostty(terminal, effects)
    }

    fn state(&self) -> State {
        ghostty(self.0, &self.1)
    }
}

impl Drop for Ghostty {
    fn drop(&mut self) {
        // SAFETY: made by ghostty_terminal_new.
        unsafe { ghostty_terminal_free(self.0) };
    }
}

/// This crate's terminal as the comparison makes it: the scrollback unlimited (as libghostty-vt's), kitty graphics on,
/// the default colors known (libghostty-vt has them: color queries are answered alike), prompts not redrawn after a
/// resize unless a shell says so (libghostty-vt's default for its embedders).
fn term(cols: u16, rows: u16) -> Term {
    let reports = std::env::var_os("GHOSTTY_REPORTS").is_some();
    Term::new(Config { cols, rows, scrollback: usize::MAX, images: Config::IMAGES, colors: Some(Default::default()), redraw: false, title_report: reports, checksum: reports.then_some(0), ..Config::default() })
}

/// This crate's events since `from` as effect lines, and where the log ends.
fn events(term: &Term, from: u64) -> (Vec<String>, u64) {
    let events: Vec<Event> = term.events(from).filter_map(|unit| match unit {
        dispatch_protocol_term::Unit::Event { event, .. } => Some(event),
        _ => None,
    }).collect();
    (effects::lines(&events, term), term.frame().events.1)
}

/// Each stream (its resizes included) fed to a new terminal of each, from the bytes in to the state applied, both with a
/// 50 MB scrollback (the app's: Ghostty's pages, this crate's encoded rows), then both none; medians of 9 runs of CPU time,
/// the two taking turns (pinned to one core). Each run's end states must agree as the comparison checks them (the
/// scrollback's length aside: the two prune differently). With `swift`, the app's terminal takes its turn too and its
/// shown screen (text, wrap flags, cursor) must be this crate's.
fn bench(paths: &[std::path::PathBuf], swift: Option<&Swift>) {
    let median = |mut times: Vec<f64>| {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    };
    for (path, limit) in paths.iter().flat_map(|path| [(path, 50_000_000), (path, 0)]) {
        let records = records(&std::fs::read(path).unwrap());
        let bytes: usize = records.iter().filter(|(kind, ..)| kind == "out").map(|(.., bytes)| bytes.len()).sum();
        let size = |words: &[String]| -> (u16, u16) { (words[0].parse().unwrap(), words[1].parse().unwrap()) };
        let (mut theirs, mut ours, mut port, mut scanned) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for _ in 0..9 {
            let start = cpu();
            let mut ghostty: Option<Ghostty> = None;
            for (kind, words, bytes) in &records {
                let (cols, rows) = if kind == "size" { size(words) } else { (0, 0) };
                // SAFETY: the C API as its headers declare it.
                match (kind.as_str(), &ghostty) {
                    ("size", None) => ghostty = Some(Ghostty::new(cols, rows, Some(limit))),
                    ("size", Some(ghostty)) => drop(unsafe { ghostty_terminal_resize(ghostty.0, cols, rows, 10, 20) }),
                    ("out", Some(ghostty)) => unsafe { ghostty_terminal_vt_write(ghostty.0, bytes.as_ptr(), bytes.len()) },
                    _ => {}
                }
            }
            theirs.push(cpu() - start);
            let start = cpu();
            let mut term: Option<Term> = None;
            for (kind, words, bytes) in &records {
                let (cols, rows) = if kind == "size" { size(words) } else { (0, 0) };
                match (kind.as_str(), &mut term) {
                    ("size", None) => term = Some(Term::new(Config { cols, rows, scrollback: limit, ..Config::default() })),
                    ("size", Some(term)) => drop(term.resize(cols, rows)),
                    ("out", Some(term)) => drop(term.feed(bytes)),
                    _ => {}
                }
            }
            ours.push(cpu() - start);
            // The scanner alone over the same bytes: the events the terminal logged (its newest, as many as it keeps).
            let start = cpu();
            let mut scanner = Scanner::new(&Config::default());
            let mut notes = Vec::new();
            for (_, _, bytes) in records.iter().filter(|(kind, ..)| kind == "out") {
                notes.extend(scanner.scan(bytes));
            }
            scanned.push(cpu() - start);
            let term = term.unwrap();
            let logged: Vec<Event> = term.events(0).filter_map(|unit| if let Unit::Event { event, .. } = unit { Some(event) } else { None }).collect();
            let events: Vec<Event> = notes.into_iter().filter_map(|note| if let Note::Event(event, _) = note { Some(event) } else { None }).collect();
            assert_eq!(events[events.len() - logged.len()..], logged, "{}: the scanner's events differ", path.display());
            let mine = mine(&term);
            if let Some(swift) = swift {
                let start = cpu();
                let mut pane: *mut c_void = std::ptr::null_mut();
                for (kind, words, bytes) in &records {
                    let (cols, rows) = if kind == "size" { size(words) } else { (0, 0) };
                    // SAFETY: Glue.swift's functions on the pane it made.
                    match (kind.as_str(), pane.is_null()) {
                        ("size", true) => pane = unsafe { (swift.new)(cols, rows, limit as isize) },
                        ("size", false) => unsafe { (swift.resize)(pane, cols, rows) },
                        ("out", false) => unsafe { (swift.feed)(pane, bytes.as_ptr(), bytes.len()) },
                        _ => {}
                    }
                }
                port.push(cpu() - start);
                assert_eq!(swift.text(pane), text(&mine), "{}: the app's terminal shows another screen", path.display());
                // SAFETY: the pane `new` made, freed once.
                unsafe { (swift.free)(pane) };
            }
            let found: Vec<String> = differences(&ghostty.unwrap().state(), &mine).into_iter()
                .filter(|found| !found.starts_with("scrollback length")).collect();
            assert!(found.is_empty(), "{}: the end states differ: {found:?}", path.display());
        }
        let (theirs, ours, scanned) = (median(theirs), median(ours), median(scanned));
        let port = if port.is_empty() { String::new() } else {
            let port = median(port);
            format!(", the app's terminal {:>7.1} MB/s ({:.2}x)", bytes as f64 / port / 1e6, port / ours)
        };
        println!("{:>10} {bytes:>7} bytes, scrollback {:>5}: libghostty-vt {:>7.1} MB/s, this crate {:>7.1} MB/s ({:.2}x){port}, scanner {:>7.1} MB/s",
            path.file_stem().unwrap().to_string_lossy(), if limit > 0 { "50 MB" } else { "none" }, bytes as f64 / theirs / 1e6, bytes as f64 / ours / 1e6, theirs / ours,
            bytes as f64 / scanned / 1e6);
    }
    flood(paths, median);
}

/// 500 panes flooding: a scanner each, every stream's output given to each in turn, 4 KiB at a time.
fn flood(paths: &[std::path::PathBuf], median: impl Fn(Vec<f64>) -> f64) {
    const PANES: usize = 500;
    let output: Vec<u8> = paths.iter().flat_map(|path| records(&std::fs::read(path).unwrap())).filter(|(kind, ..)| kind == "out").flat_map(|(.., bytes)| bytes).collect();
    let times: Vec<f64> = (0..9).map(|_| {
        let mut scanners: Vec<Scanner> = (0..PANES).map(|_| Scanner::new(&Config::default())).collect();
        let start = cpu();
        let mut notes = 0;
        for chunk in output.chunks(4096) {
            for scanner in &mut scanners {
                notes += scanner.scan(chunk).len();
            }
        }
        assert!(notes > 0);
        cpu() - start
    }).collect();
    let time = median(times);
    println!("flood: {PANES} scanners, {} bytes each in 4 KiB pieces taking turns: {:.1} MB/s", output.len(), (PANES * output.len()) as f64 / time / 1e6);
}

fn records(data: &[u8]) -> Vec<(String, Vec<String>, Vec<u8>)> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < data.len() {
        let end = at + data[at..].iter().position(|byte| *byte == b'\n').unwrap();
        let mut words: Vec<String> = String::from_utf8_lossy(&data[at..end]).split(' ').map(str::to_string).collect();
        let kind = words.remove(0);
        at = end + 1;
        let mut bytes = Vec::new();
        if matches!(kind.as_str(), "out" | "in" | "text") {
            let count: usize = words[0].parse().unwrap();
            bytes = data[at..at + count].to_vec();
            at += count + 1;
        }
        out.push((kind, words, bytes));
    }
    out
}

/// libghostty-vt's kitty graphics as a transcript (`kitty STREAM...`, fixtures/kitty.expected): per stream and case, after
/// each resize and each piece that changed the placements or wrote a reply, the replies and every placement
/// (`kitty::Shown::line`). Kitty graphics on with a 64 MiB limit per screen (`images BYTES` records set another),
/// cells of 10x20 pixels; `scrollback 0` records keep no scrollback.
fn transcript(paths: &[std::path::PathBuf]) {
    for path in paths {
        println!("stream {}", path.file_name().unwrap().to_string_lossy());
        let (mut ghostty, mut last, mut pieces): (Option<Ghostty>, Vec<kitty::Shown>, usize) = (None, Vec::new(), 0);
        let (mut limit, mut history): (u64, Option<usize>) = (64 << 20, None);
        for (kind, words, bytes) in records(&std::fs::read(path).unwrap()) {
            let mut head = None;
            match kind.as_str() {
                "case" => {
                    (ghostty, limit, last, history) = (None, 64 << 20, Vec::new(), None);
                    println!("case {}", words.join(" "));
                }
                "images" => {
                    limit = words[0].parse().unwrap();
                    if let Some(ghostty) = &ghostty {
                        kitty::limit(ghostty.0, limit);
                        head = Some(format!("images {limit}"));
                    }
                }
                "scrollback" => history = Some(words[0].parse().unwrap()),
                "size" => {
                    let (cols, rows): (u16, u16) = (words[0].parse().unwrap(), words[1].parse().unwrap());
                    if ghostty.is_none() {
                        let made = Ghostty::new(cols, rows, history);
                        kitty::limit(made.0, limit);
                        ghostty = Some(made);
                    }
                    // SAFETY: the C API as its headers declare it (also the cell's pixels, 10x20, for a new one).
                    unsafe { ghostty_terminal_resize(ghostty.as_ref().unwrap().0, cols, rows, 10, 20) };
                    head = Some(format!("size {cols} {rows}"));
                }
                "out" => {
                    let Some(ghostty) = &ghostty else { continue };
                    // SAFETY: as above.
                    unsafe { ghostty_terminal_vt_write(ghostty.0, bytes.as_ptr(), bytes.len()) };
                    pieces += 1;
                    head = Some(format!("piece {pieces} {:?}", kitty::replies(&effects::replies(&ghostty.1.replies))));
                }
                _ => {}
            }
            let (Some(head), Some(ghostty)) = (head, &mut ghostty) else { continue };
            let now = kitty::ghostty(ghostty.0);
            if now != last || !kitty::replies(&effects::replies(&ghostty.1.replies)).is_empty() || head.starts_with("size") {
                println!("{head}");
                for shown in &now {
                    println!("{}", shown.line());
                }
            }
            last = now;
            ghostty.1.replies.clear();
        }
    }
}

/// libghostty-vt's transcript of parity cases (`parity STREAM...`, fixtures/parity.expected): per case, after each
/// resize and each piece, the replies and effect lines (`effects`), then the screen (`screen::lines`) and the colors,
/// progress and program status when changed. Cells of 10x20 pixels, scrollback unlimited.
fn parity(paths: &[std::path::PathBuf]) {
    for path in paths {
        println!("stream {}", path.file_name().unwrap().to_string_lossy());
        let (mut ghostty, mut last): (Option<Ghostty>, Vec<String>) = (None, Vec::new());
        for (kind, words, bytes) in records(&std::fs::read(path).unwrap()) {
            let head = match kind.as_str() {
                "case" => {
                    (ghostty, last) = (None, Vec::new());
                    println!("case {}", words.join(" "));
                    continue;
                }
                "size" => {
                    let (cols, rows): (u16, u16) = (words[0].parse().unwrap(), words[1].parse().unwrap());
                    let made = ghostty.get_or_insert_with(|| Ghostty::new(cols, rows, None));
                    // SAFETY: the C API as its headers declare it.
                    unsafe { ghostty_terminal_resize(made.0, cols, rows, 10, 20) };
                    format!("size {cols} {rows}")
                }
                "out" => {
                    let Some(ghostty) = &ghostty else { continue };
                    // SAFETY: as above.
                    unsafe { ghostty_terminal_vt_write(ghostty.0, bytes.as_ptr(), bytes.len()) };
                    format!("out {:?}", String::from_utf8_lossy(&bytes))
                }
                _ => continue,
            };
            let ghostty = ghostty.as_mut().unwrap();
            let state = ghostty.state();
            println!("{head}");
            println!("replies {:?}", String::from_utf8_lossy(&effects::replies(&ghostty.1.replies)));
            for line in ghostty.1.lines.drain(..) {
                println!("{line}");
            }
            ghostty.1.replies.clear();
            let now = screen::extras(&state).into_iter().chain(screen::lines(&state)).collect::<Vec<_>>();
            if now != last {
                now.iter().for_each(|line| println!("{line}"));
            }
            last = now;
        }
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("kitty") => return transcript(&args[1..].iter().map(std::path::PathBuf::from).collect::<Vec<_>>()),
        Some("parity") => return parity(&args[1..].iter().map(std::path::PathBuf::from).collect::<Vec<_>>()),
        Some("keys") => return keys::compare(),
        _ => {}
    }
    let timed = args.first().is_some_and(|arg| arg == "bench");
    let mut paths = Vec::new();
    for arg in args.drain(usize::from(timed)..) {
        match std::fs::read_dir(&arg) {
            Ok(entries) => paths.extend(entries.map(|entry| entry.unwrap().path())),
            Err(_) => paths.push(arg.into()),
        }
    }
    paths.sort();
    paths.retain(|path| path.extension().is_some_and(|extension| extension == "stream"));
    if timed {
        return bench(&paths, Swift::load().as_ref());
    }
    // Pieces that differ in each kind of thing (row and column numbers dropped).
    let (mut total, mut differ, mut kinds) = (0, 0, std::collections::BTreeMap::<String, usize>::new());
    for path in &paths {
        let data = std::fs::read(path).unwrap();
        let (mut pair, mut case, mut logged): (Option<(Ghostty, Term)>, String, u64) = (None, String::new(), 0);
        let (mut pieces, mut bad, mut shown) = (0, 0, Vec::new());
        for (kind, words, bytes) in records(&data) {
            match kind.as_str() {
                "case" => (pair, case, logged) = (None, words.join(" "), 0),
                "size" => {
                    let (cols, rows): (u16, u16) = (words[0].parse().unwrap(), words[1].parse().unwrap());
                    match &mut pair {
                        Some((ghostty, term)) => {
                            // SAFETY: the C API as its headers declare it.
                            unsafe { ghostty_terminal_resize(ghostty.0, cols, rows, 10, 20) };
                            term.resize(cols, rows);
                        }
                        None => {
                            let made = term(cols, rows);
                            logged = made.frame().events.1;
                            pair = Some((Ghostty::new(cols, rows, None), made));
                        }
                    }
                }
                "out" => {
                    let Some((ghostty, term)) = &mut pair else { continue };
                    // SAFETY: as above.
                    unsafe { ghostty_terminal_vt_write(ghostty.0, bytes.as_ptr(), bytes.len()) };
                    let replies = effects::replies(&term.feed(&bytes));
                    pieces += 1;
                    let (want, got) = (ghostty.state(), mine(term));
                    let mut found = differences(&want, &got);
                    let theirs = effects::replies(&ghostty.1.replies);
                    if theirs != replies {
                        found.push(format!("replies: ghostty {:?} / mine {:?}", String::from_utf8_lossy(&theirs), String::from_utf8_lossy(&replies)));
                    }
                    let (lines, end) = events(term, logged);
                    if ghostty.1.lines != lines {
                        found.push(format!("effects: ghostty {:?} / mine {lines:?}", ghostty.1.lines));
                    }
                    (logged, ghostty.1.replies, ghostty.1.lines) = (end, Vec::new(), Vec::new());
                    if !found.is_empty() && bad == 0 && std::env::var_os("GHOSTTY_ALL").is_some() {
                        // Both whole: the scrollback rows compared, a rule, the screen; each row's wrap flag and text.
                        let rows = |state: &State| {
                            let screen = state.rows.iter().map(|(wrap, _, cells)| (*wrap, screen::joined(cells.iter().map(|cell| cell.text.clone()))));
                            let all: Vec<_> = state.history.1.iter().cloned().chain([(false, "-".repeat(20))]).chain(screen).collect();
                            all.iter().map(|(wrap, text)| format!("{} {text}", if *wrap { 'w' } else { '.' })).collect::<Vec<_>>().join("\n      ")
                        };
                        println!("  ghostty at piece {pieces}, cursor {:?}:\n      {}\n  mine, cursor {:?}:\n      {}", want.cursor, rows(&want), got.cursor, rows(&got));
                    }
                    let mut seen: Vec<String> = found.iter().map(|line| {
                        let name = line.split(':').next().unwrap();
                        name.split(' ').filter(|word| !word.trim_start_matches('-').chars().all(|char| char.is_ascii_digit())).collect::<Vec<_>>().join(" ")
                    }).collect();
                    seen.dedup();
                    for kind in seen {
                        *kinds.entry(kind).or_default() += 1;
                    }
                    if !found.is_empty() {
                        bad += 1;
                        if shown.len() < 3 {
                            shown.push(format!("  piece {pieces}{}:\n    {}", if case.is_empty() { String::new() } else { format!(" of case {case:?}") },
                                found.iter().take(4).cloned().collect::<Vec<_>>().join("\n    ")));
                        }
                    }
                }
                _ => {}
            }
        }
        total += pieces;
        differ += bad;
        println!("{} pieces {pieces} differ {bad}", path.file_name().unwrap().to_string_lossy());
        for line in shown {
            println!("{line}");
        }
    }
    println!("total pieces {total} differ {differ}");
    for (kind, count) in kinds {
        println!("  {kind}: {count} pieces");
    }
}
