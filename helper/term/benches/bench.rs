//! Benchmarks on the recorded streams (fixtures/*.stream): parsing and applying (every run's whole state, scrollback and
//! replies checked equal to the first run's), computing changes since a version, the size of change sets and of rendered bytes.
//! Medians of `RUNS` runs. Run pinned to one core: `taskset -c 2 cargo bench --offline`.

use dispatch_protocol_term::{Config, Snapshot, Target, Term, Unit, render};
use std::time::{Duration, Instant};

#[path = "../src/fixture.rs"]
mod fixture;

const RUNS: usize = 9;

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

/// The stream played into a new terminal (`scrollback`: bytes of encoded rows kept); `each` after every piece.
fn play(records: &[fixture::Record], scrollback: usize, each: &mut dyn FnMut(&Term)) -> (Term, Vec<u8>) {
    let (mut term, mut replies): (Option<Term>, Vec<u8>) = (None, Vec::new());
    for record in records {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => {
                term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, scrollback, ..Config::default() }));
            }
            ("size", Some(term)) => replies.extend(term.resize(record.number(0) as u16, record.number(1) as u16)),
            ("out", Some(term)) => {
                replies.extend(term.feed(&record.bytes));
                each(term);
            }
            _ => {}
        }
    }
    (term.unwrap(), replies)
}

/// A unit's size in a plain encoding (an estimate for the datagram budget, not a wire format): numbers as varints, a
/// row as its text (an empty cell one byte) plus each run of one attribute (start, length, style 12 bytes, link URI).
fn size(unit: &Unit) -> usize {
    let varint = |value: u64| (64 - value.leading_zeros() as usize).max(1).div_ceil(7);
    let line = |line: &dispatch_protocol_term::Line| {
        // Trailing empty cells with default attributes are not sent.
        let end = line.cells.iter().rposition(|cell| cell.text != 0 || cell.attr != 0 || cell.wide != dispatch_protocol_term::Wide::Narrow).map_or(0, |end| end + 1);
        let cells = &line.cells[..end];
        let text: usize = cells.iter().map(|cell| line.text(*cell).len().max(1)).sum();
        let runs = cells.windows(2).filter(|pair| pair[0].attr != pair[1].attr).count() + 1;
        let links: usize = line.attrs.iter().filter_map(|attr| attr.link.as_ref()).map(|link| link.uri.len() + 2).sum();
        text + runs * 16 + links + 2
    };
    match unit {
        Unit::Frame(frame) => 24 + varint(frame.version) * 6,
        Unit::Layout { rows, version, .. } => varint(*version) + rows.iter().map(|(id, version)| varint(*id) + varint(*version)).sum::<usize>(),
        Unit::Row(row) => varint(row.id) + varint(row.version) + line(&row.line),
        Unit::Meta { meta, .. } => 8 + meta.title.len() + meta.icon.len() + meta.cwd.len() + meta.palette.len() * 4,
        Unit::Scrollback { line: text, .. } => 8 + line(text),
        Unit::Event { .. } => 16,
        Unit::Placement(_) | Unit::Status { .. } => {
            let mut out = Vec::new();
            unit.encode(&mut out);
            out.len()
        }
    }
}

fn percentile(values: &mut [usize], at: usize) -> usize {
    values.sort();
    values[(values.len() - 1) * at / 100]
}

fn main() {
    // `PROFILE=NAME`: only feed that stream, many times (for a profiler); `SCROLLBACK=BYTES`: the scrollback's budget.
    let scrollback = std::env::var("SCROLLBACK").map_or(Config::default().scrollback, |bytes| bytes.parse().unwrap());
    if let Ok(name) = std::env::var("PROFILE") {
        let records = fixture::read(&format!("{name}.stream"));
        for _ in 0..200 {
            play(&records, scrollback, &mut |_| {});
        }
        return;
    }
    for name in fixture::STREAMS {
        let records = fixture::read(&format!("{name}.stream"));
        let bytes: usize = records.iter().filter(|record| record.kind == "out").map(|record| record.bytes.len()).sum();
        let (reference, reference_replies) = play(&records, scrollback, &mut |_| {});
        let (reference, history): (Snapshot, Vec<Unit>) = (reference.snapshot(), reference.scrollback(0).collect());
        let times: Vec<Duration> = (0..RUNS).map(|_| {
            let start = Instant::now();
            let (term, replies) = play(&records, scrollback, &mut |_| {});
            let time = start.elapsed();
            assert!(term.snapshot() == reference && term.scrollback(0).collect::<Vec<_>>() == history && replies == reference_replies, "{name}: a run differs");
            time
        }).collect();
        let time = median(times);
        println!("{name:>6} {bytes:>7} bytes: {:>6.1} MB/s ({:>6.2} ms)", bytes as f64 / time.as_secs_f64() / 1e6, time.as_secs_f64() * 1e3);

        // Change sets: after each piece, the units since the previous piece (what a receiver that kept up needs).
        let (mut sets, mut rows, mut frames, mut versions, mut renders, mut redraws) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut previous: Option<Snapshot> = None;
        play(&records, scrollback, &mut |term| {
            let since = versions.last().copied().unwrap_or(0);
            versions.push(term.version());
            let units = term.changes(since);
            sets.push(units.iter().map(size).sum::<usize>());
            rows.extend(units.iter().filter(|unit| matches!(unit, Unit::Row(_))).map(size));
            frames.extend(units.iter().filter(|unit| !matches!(unit, Unit::Row(_))).map(size));
            let now = term.snapshot();
            renders.push(render(previous.as_ref(), &now, &Target::FULL, &Config::default()).len());
            redraws.push(render(None, &now, &Target::FULL, &Config::default()).len());
            previous = Some(now);
        });
        let (term, _) = play(&records, scrollback, &mut |_| {});
        let cost = |since: u64| {
            let times: Vec<Duration> = (0..RUNS).map(|_| {
                let start = Instant::now();
                let units = term.changes(since);
                let time = start.elapsed();
                assert!(!units.is_empty());
                time
            }).collect();
            (median(times), term.changes(since).len())
        };
        let (last, last_units) = cost(versions[versions.len() - 2]);
        let (half, half_units) = cost(versions[versions.len() / 2]);
        let (all, all_units) = cost(0);
        println!(
            "        changes since the previous piece {:>6.1} us ({} units), since mid-stream {:>6.1} us ({} units), since 0 {:>6.1} us ({} units)",
            last.as_secs_f64() * 1e6, last_units, half.as_secs_f64() * 1e6, half_units, all.as_secs_f64() * 1e6, all_units,
        );
        let pieces = sets.len();
        println!(
            "        per piece ({pieces}): change set bytes median {} p99 {} max {}; row unit median {} max {}; other units max {}",
            percentile(&mut sets.clone(), 50), percentile(&mut sets.clone(), 99), percentile(&mut sets, 100),
            percentile(&mut rows.clone(), 50), percentile(&mut rows, 100), percentile(&mut frames, 100),
        );
        println!(
            "        rendered per piece: median {} max {} bytes; whole-screen redraw median {} bytes; total {} vs {} redraws",
            percentile(&mut renders.clone(), 50), percentile(&mut renders.clone(), 100), percentile(&mut redraws.clone(), 50),
            renders.iter().sum::<usize>(), redraws.iter().sum::<usize>(),
        );
    }
}
