use super::*;
use crate::fixture::{self, Random};
use crate::sync::Unit;
use crate::term::{Config, Term};

/// Upstream ScrollbackLineLimitTests: no row limit is the original behavior; both limits keep a contiguous newest
/// suffix. Bytes count the rows decoded, as Swift's pages do.
#[test]
fn line_and_byte_limits_keep_the_newest_contiguous_rows() {
    fn kept(bytes: usize, lines: Option<usize>) -> (Vec<String>, usize) {
        let mut t = Term::new(Config { cols: 80, rows: 30, scrollback: bytes, scrollback_lines: lines, ..Config::default() });
        for n in 1..=20_000 { t.feed(format!("line {n}\r\n").as_bytes()); }
        let mut rows: Vec<Line> = t.scrollback(0).filter_map(|u| match u { Unit::Scrollback { line, .. } => Some(line), _ => None }).collect();
        rows.extend((0..30).map(|y| t.line(y).clone()));
        let text = rows.iter().map(|row| row.cells.iter().map(|c| if c.text == 0 { " ".into() } else { row.text(*c) }).collect::<String>().trim_end().to_owned())
            .filter(|row| row.starts_with("line ")).collect();
        (text, t.scrollback.held())
    }
    assert_eq!(kept(50_000_000, None).0.len(), 20_000);
    let (limited, _) = kept(50_000_000, Some(1000));
    assert!(limited.len() <= 1000 + 29, "{} rows", limited.len());
    assert!(limited.len() > 100 + 30, "{} rows", limited.len());
    assert_eq!(limited.last().unwrap(), "line 20000");
    assert_eq!(limited.first().unwrap(), &format!("line {}", 20_000 - limited.len() + 1));
    assert!(limited.windows(2).all(|pair| pair[1][5..].parse::<usize>().unwrap() == pair[0][5..].parse::<usize>().unwrap() + 1));
    let bytes = kept(2000, None);
    assert!(bytes.0.len() < 15_000);
    assert!(bytes.1 <= 2000);
    assert_eq!(kept(2000, Some(15_000)), bytes);
    // A byte budget that does not govern (its rows decoded, 20 MB holds every row here; so do its blocks' shares) keeps
    // what the row limit alone keeps.
    assert_eq!(kept(20_000_000, Some(1000)).0, limited);
    assert_eq!(kept(50_000_000, Some(0)).0.len(), 29);
}

/// A changed policy trims the existing store, including a newest unencoded tail smaller than a page. Zero and a
/// row bound below a screenful must never overrun the bound; ranges still cover every retained position exactly once.
#[test]
fn changing_limits_prunes_blocks_and_small_pending_tails() {
    let mut t = Term::new(Config { cols: 40, rows: 30, ..Config::default() });
    for n in 0..3000 { t.feed(format!("row {n}\r\n").as_bytes()); }
    let end = t.frame().scrollback.1;
    t.set_scrollback_limits(50_000_000, Some(7));
    assert!(end - t.frame().scrollback.0 <= 7);
    assert_eq!(t.frame().scrollback.1, end);
    for n in 0..100 {
        t.feed(format!("new {n}\r\n").as_bytes());
        let (start, end) = t.frame().scrollback;
        assert!(end - start <= 7);
        assert_eq!(t.history().flat_map(|(a, b)| a..b).collect::<Vec<_>>(), (start..end).collect::<Vec<_>>());
    }
    t.set_scrollback_limits(0, None);
    assert_eq!(t.frame().scrollback.0, t.frame().scrollback.1);
    assert_eq!(t.scrollback.held(), 0);
}

/// Upstream TerminalPageMemoryTests: the compressed store has no free-page pool. Clearing must release every owned
/// encoded/decompressed block, rather than keeping them alive through its read cache.
#[test]
fn cleared_scrollback_releases_its_blocks_and_cache() {
    let mut t = Term::new(Config::default());
    for n in 0..20_000 { t.feed(format!("line {n}\r\n").as_bytes()); }
    assert!(t.scrollback.blocks.len() > 10);
    t.scrollback(0).for_each(drop);
    let weak: Vec<_> = t.scrollback.blocks.iter().chain(&t.scrollback.open).map(|b| Arc::downgrade(&b.data))
        .chain(t.scrollback.cache.0.borrow().iter().map(|(_, b)| Arc::downgrade(b))).collect();
    assert!(!weak.is_empty());
    t.feed(b"\x1b[H\x1b[2J\x1b[3J");
    assert_eq!(t.scrollback.held(), 0);
    assert!(t.scrollback.cache.0.borrow().is_empty());
    assert!(weak.iter().all(|block| block.upgrade().is_none()));
}

/// Upstream TerminalPageMemoryTests: recycled rows carry only newly written text, attributes and links; resizing
/// through the same store preserves that text.
#[test]
fn reused_rows_show_only_new_text_and_attributes_after_clear_and_reflow() {
    let mut t = Term::new(Config { cols: 120, rows: 30, ..Config::default() });
    t.feed(b"\x1b[1;31m\x1b]8;;https://example.com\x1b\\");
    for n in 1..=30_000 { t.feed(format!("old {n}\r\n").as_bytes()); }
    t.feed(b"\x1b]8;;\x1b\\\x1b[m\x1b[H\x1b[2J\x1b[3J");
    for n in 1..=20_000 { t.feed(format!("new {n}\r\n").as_bytes()); }
    let rows = |t: &Term| {
        let mut lines: Vec<_> = t.scrollback(0).filter_map(|u| match u { Unit::Scrollback { line, .. } => Some(line), _ => None }).collect();
        lines.extend((0..30).map(|y| t.line(y).clone()));
        lines.into_iter().map(|line| {
            for cell in &line.cells { assert_eq!(line.attr(*cell).style.flags & crate::flag::BOLD, 0); assert!(line.attr(*cell).link.is_none()); }
            line.cells.iter().map(|c| if c.text == 0 { " ".into() } else { line.text(*c) }).collect::<String>().trim_end().to_owned()
        }).filter(|s| !s.is_empty()).collect::<Vec<_>>()
    };
    let text = rows(&t);
    assert_eq!(text.len(), 20_000);
    assert_eq!(text.first().unwrap(), "new 1");
    assert!(!text.iter().any(|s| s.starts_with("old")));
    t.resize(50, 30);
    t.resize(140, 30);
    assert_eq!(rows(&t), text);
}

/// The range catalog covers the retained rows once, without decoding or changing them. Fixed ranges keep their
/// rows after appends, flushes and pruning; cleared/taken positions are never reused.
#[test]
fn ranges_partition_immutable_recorded_rows() {
    let lines = lines();
    for (budget, batch) in [(0, 24), (2_000, 3), (usize::MAX, 24)] {
        let mut store = Scrollback::new(budget, batch);
        let mut seen = std::collections::BTreeMap::new();
        for (index, line) in lines.iter().cycle().take(400).enumerate() {
            if index == 200 { store.clear(); }
            if index == 300 { store.take_all(); }
            store.push(index as u64, &mut line.clone());
            let (floor, end) = store.range();
            let ranges: Vec<_> = store.ranges().collect();
            assert_eq!(ranges.iter().flat_map(|(from, to)| *from..*to).collect::<Vec<_>>(), (floor..end).collect::<Vec<_>>());
            for (from, to) in ranges {
                let rows: Vec<_> = store.since(from).take((to - from) as usize).collect();
                if let Some(old) = seen.insert((from, to), rows.clone()) { assert_eq!(rows, old); }
            }
            for ((from, to), rows) in seen.iter().filter(|((from, to), _)| *from >= floor && *to <= end) {
                assert_eq!(store.since(*from).take((to - from) as usize).collect::<Vec<_>>(), *rows);
            }
        }
    }
}

/// Rows as the streams leave them on screens (both buffers, every 7th piece): text, clusters, wide characters, colors,
/// links, wrap flags; as the screen holds them (tables not compacted).
fn lines() -> Vec<Line> {
    let mut out = Vec::new();
    for name in fixture::STREAMS {
        let mut term: Option<Term> = None;
        for (piece, record) in fixture::read(&format!("{name}.stream")).into_iter().enumerate() {
            match (record.kind.as_str(), &mut term) {
                ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Config::default() })),
                ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
                ("out", Some(term)) => {
                    term.feed(&record.bytes);
                    if piece % 7 == 0 {
                        out.extend(term.buffers.iter().flat_map(|buffer| buffer.rows.iter().map(|row| row.line.clone())));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn compacted(line: &Line) -> Line {
    let mut line = line.clone();
    line.compact();
    line
}

/// Pushes, clears, takes and reads at random against a list of every row pushed: what a scrollback gives from any
/// position is the list's rows (compacted, with their positions and versions) from there, for a budget that keeps all;
/// with a smaller one, the newest of them: a suffix whose rows take at most the budget decoded, and that holds at least
/// the newest rows that fit in half of it.
#[test]
fn the_scrollback_gives_back_what_was_pushed() {
    let lines = lines();
    let mut wrong = Vec::new();
    for (round, (budget, batch)) in [(usize::MAX, 40), (usize::MAX, 1), (0, 24), (3_000, 3), (40_000, 40), (300_000, 24)].into_iter().enumerate() {
        let mut random = Random(round as u64 + 11);
        let mut store = Scrollback::new(budget, batch);
        // Every row pushed: (position, version, compacted line); rows below `floor` were cleared or taken.
        let (mut all, mut floor, mut version): (Vec<(u64, u64, Line)>, u64, u64) = (Vec::new(), 0, 1);
        let mut bytes = vec![0usize];
        for step in 0..6_000 {
            match random.below(1000) {
                0..3 => {
                    store.clear();
                    floor = all.len() as u64;
                }
                3..5 => {
                    let want: Vec<Line> = all[(store.range().0 as usize).max(floor as usize)..].iter().map(|(.., line)| line.clone()).collect();
                    let got: Vec<Line> = store.take_all().iter().map(compacted).collect();
                    if got != want {
                        wrong.push(format!("budget {budget}: take_all at step {step}"));
                    }
                    floor = all.len() as u64;
                }
                5..40 => version += 1,
                _ => {
                    let line = &lines[random.below(lines.len() as u64) as usize];
                    let compact = compacted(line);
                    bytes.push(bytes.last().unwrap() + decoded(line));
                    all.push((all.len() as u64, version, compact));
                    store.push(version, &mut line.clone());
                }
            }
            let (low, end) = store.range();
            let from = random.below(end + 2);
            let got: Vec<(u64, u64, Line)> = store.since(from).collect();
            let want = all[(from.max(low) as usize).min(all.len())..].to_vec();
            // The same minimum suffix budget, using the rows' decoded sizes.
            let needed = bytes.last().unwrap().saturating_sub(budget / 2);
            let first = floor as usize + bytes[floor as usize..].partition_point(|used| *used < needed);
            let fits = (all.len() - first) as u64;
            if end != all.len() as u64 || low < floor || (budget == usize::MAX && low != floor) || got != want
                || store.held() > budget || end - low < fits {
                wrong.push(format!("budget {budget} batch {batch}: step {step}, range {low}..{end} of {floor}..{}", all.len()));
                break;
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// Every stream into a terminal that keeps everything and into ones with small budgets: the same states, and each bounded
/// scrollback is the newest part of the whole one, within its budget.
#[test]
fn a_bounded_scrollback_is_the_newest_part_of_the_whole_one() {
    let mut wrong = Vec::new();
    for name in fixture::STREAMS {
        let mut terms: Vec<Term> = Vec::new();
        for (piece, record) in fixture::read(&format!("{name}.stream")).into_iter().enumerate() {
            let (cols, rows) = if record.kind == "size" { (record.number(0) as u16, record.number(1) as u16) } else { (0, 0) };
            match record.kind.as_str() {
                "size" if terms.is_empty() => {
                    terms = [usize::MAX, 0, 2_000, 60_000].iter().map(|budget| Term::new(Config { cols, rows, scrollback: *budget, ..Config::default() })).collect();
                }
                "size" => terms.iter_mut().for_each(|term| drop(term.resize(cols, rows))),
                "out" => terms.iter_mut().for_each(|term| drop(term.feed(&record.bytes))),
                _ => continue,
            }
            if piece % 25 != 0 || terms.is_empty() {
                continue;
            }
            let whole: Vec<Unit> = terms[0].scrollback(0).collect();
            for term in &terms[1..] {
                let ((low, end), budget) = (term.frame().scrollback, term.config.scrollback);
                let mut snapshot = term.snapshot();
                snapshot.frame.scrollback = terms[0].frame().scrollback;
                let suffix: Vec<Unit> = whole.iter().filter(|unit| matches!(unit, Unit::Scrollback { position, .. } if *position >= low)).cloned().collect();
                if snapshot != terms[0].snapshot() || end != terms[0].frame().scrollback.1 || term.scrollback(0).collect::<Vec<_>>() != suffix || term.scrollback.held() > budget {
                    wrong.push(format!("{name}: piece {piece}, budget {budget}"));
                }
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}


/// Rows of minified JSON extended to 20,480 columns (each row's encoding past a block's 16 KiB),
/// each between rows of the streams: read back as pushed, each such row in a block of its own, every other block within
/// a block's size, no row in two blocks.
#[test]
fn a_row_past_a_block_has_one_of_its_own() {
    let small = lines();
    let mut wide = Term::new(Config { cols: 4096, rows: 4, ..Config::default() });
    for record in fixture::read("json.stream").into_iter().filter(|record| record.kind == "out") {
        wide.feed(&record.bytes);
    }
    // Exercise the block format beyond the width of a live grid.
    let huge: Vec<Line> = wide.scrollback.since(0).map(|(.., mut line)| {
        line.cells = line.cells.repeat(5);
        line
    }).collect();
    let mut store = Scrollback::new(usize::MAX, 24);
    let mut all = Vec::new();
    for (index, line) in huge.iter().enumerate() {
        for each in [&small[index % small.len()], line, &small[(index * 7 + 3) % small.len()]] {
            all.push((all.len() as u64, index as u64 + 1, compacted(each)));
            store.push(index as u64 + 1, &mut each.clone());
        }
    }
    store.flush();
    let size = |line: &Line| {
        let mut out = Vec::new();
        encode_line(&mut out, line);
        out.len()
    };
    let got: Vec<(u64, u64, Line)> = store.since(0).take(all.len()).collect();
    let blocks = store.blocks();
    let alone = blocks.iter().filter(|(rows, raw)| *raw > BLOCK && *rows == 1).count();
    let over = blocks.iter().filter(|(rows, raw)| *raw > BLOCK && *rows > 1).count();
    let rows: u64 = blocks.iter().map(|(rows, _)| rows).sum();
    let huge_rows = huge.iter().filter(|line| size(line) > BLOCK).count();
    assert_eq!((got == all, huge_rows > 3, alone, over, rows, store.range()), (true, true, huge_rows, 0, all.len() as u64, (0, all.len() as u64)));
}

/// The budget counts what the rows take decoded (as Ghostty's counts its uncompressed pages), not their compressed
/// bytes: `seq`'s rows, kept within half of what all of them take, take at most that budget decoded; the oldest blocks
/// go first.
#[test]
fn the_budget_counts_rows_decoded() {
    let play = |budget: usize| {
        let mut term = Term::new(Config { cols: 80, rows: 24, scrollback: budget, ..Config::default() });
        for record in fixture::read("seq.stream").into_iter().filter(|record| record.kind == "out") {
            term.feed(&record.bytes);
        }
        term
    };
    let whole = play(usize::MAX);
    let budget = whole.scrollback.held() / 2;
    let mut term = play(budget);
    let (low, end) = term.scrollback.range();
    let kept: Vec<(u64, u64, Line)> = term.scrollback.since(0).collect();
    let all: Vec<(u64, u64, Line)> = whole.scrollback.since(low).collect();
    let held = term.scrollback.held();
    // Besides the blocks, at most a batch (the screen's rows) not yet encoded.
    let rows: usize = term.scrollback.take_all().iter().map(decoded).sum();
    let batch = 24 * decoded(&Line::new(80, crate::cell::Color::Default));
    assert_eq!((kept == all, low > 0, end, held <= budget, rows <= budget + batch), (true, true, whole.scrollback.range().1, true, true));
}

/// A flood of blank rows, which compress to almost nothing, is kept only as far as its rows fit the budget decoded: a
/// resize (here a program's own, DECCOLM) then decodes at most that, never every row the flood left.
#[test]
fn a_flood_of_blank_rows_is_bounded_decoded() {
    let budget = 4_000_000;
    let mut term = Term::new(Config { cols: 80, rows: 24, scrollback: budget, ..Config::default() });
    term.feed(&vec![b'\n'; 200_000]);
    let (low, end) = term.scrollback.range();
    let row = decoded(&Line::new(80, crate::cell::Color::Default));
    assert!((end - low) as usize * row <= budget, "{} rows of {row} bytes kept for a {budget}-byte budget", end - low);
    assert!(end - low > 1000, "the newest rows stay");
    term.feed(b"\x1b[?40h\x1b[?3h");
    assert_eq!(term.frame().display.cols, 132);
    assert_eq!(term.scrollback.range(), (low, end));
    assert!(term.scrollback.held() <= budget);
    assert!(term.scrollback.since(low).all(|(.., line)| line.cells.len() == 80));
}

/// A terminal moves to another thread (a host's pane may be handed over); it is used from one at a time.
#[test]
fn a_terminal_is_send() {
    fn send<T: Send>(_: &T) {}
    send(&Term::new(Config::default()));
}

#[test]
fn decoded_counts_osc8_hyperlink_bytes() {
    use crate::cell::{Attr, Color, Link, Style};
    let mut plain = Line::new(10, Color::Default);
    let base = decoded(&plain);
    plain.attrs.push(Attr {
        style: Style::default(),
        link: Some(Box::new(Link { id: Some("abc".into()), uri: "https://example.com/".repeat(50) })),
    });
    let with_link = decoded(&plain);
    let expected_extra = size_of::<Attr>() + size_of::<Link>() + 3 + "https://example.com/".len() * 50;
    assert_eq!(with_link - base, expected_extra);
}
