//! The wire codec (src/wire.rs) on the recorded streams: after every piece, the change set since the previous piece and
//! the shown screen for a new receiver (frame, layout, meta, its rows), as bytes; their sizes against the estimate
//! `bench` prints, and the CPU of encoding and decoding them (medians of `RUNS` runs, every run's result checked equal
//! to the first's, every unit decoded checked equal to the unit). Run pinned to one core:
//! `taskset -c 2 cargo bench --offline --bench wire`.

use dispatch_protocol_term::{Config, Line, Term, Unit};
use std::time::{Duration, Instant};

#[path = "../src/fixture.rs"]
mod fixture;

const RUNS: usize = 9;
/// The programs in ordinary use (fixtures/apps/apps.md).
const APPS: [&str; 8] = ["apps/codex", "apps/claude", "apps/pi", "apps/batcat", "apps/nano", "apps/vim", "apps/micro", "apps/mc"];

/// `bench`'s estimate: a row as its text plus 16 bytes per run of one attribute.
fn estimate(unit: &Unit) -> usize {
    let varint = |value: u64| (64 - value.leading_zeros() as usize).max(1).div_ceil(7);
    let line = |line: &Line| {
        let end = line.cells.iter().rposition(|cell| *cell != Default::default()).map_or(0, |end| end + 1);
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

fn encode(sets: &[Vec<Unit>]) -> Vec<Vec<u8>> {
    sets.iter().map(|units| {
        let mut out = Vec::new();
        for unit in units {
            unit.encode(&mut out);
        }
        out
    }).collect()
}

/// Decodes every unit of every set; the rows found.
fn decode(sets: &[Vec<u8>]) -> usize {
    sets.iter().map(|bytes| {
        let (mut at, mut rows) = (0, 0);
        while at < bytes.len() {
            let (unit, used) = Unit::decode(&bytes[at..]).unwrap();
            at += used;
            rows += usize::from(matches!(unit, Unit::Row(_)));
        }
        rows
    }).sum()
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

fn percentile(values: &[usize], at: usize) -> usize {
    let mut values = values.to_vec();
    values.sort();
    values[(values.len() - 1) * at / 100]
}

fn main() {
    println!("| stream | change set: estimate | encoded | shown screen encoded | encode, decode per change set | per screen |");
    println!("| --- | --- | --- | --- | --- | --- |");
    for name in fixture::STREAMS.iter().chain(&APPS) {
        let (mut term, mut changes, mut screens, mut since): (Option<Term>, Vec<Vec<Unit>>, Vec<Vec<Unit>>, u64) = (None, Vec::new(), Vec::new(), 0);
        for record in fixture::read(&format!("{name}.stream")) {
            match (record.kind.as_str(), &mut term) {
                ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..Config::default() })),
                ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
                ("out", Some(term)) => {
                    term.feed(&record.bytes);
                    if term.version() == since {
                        continue;
                    }
                    changes.push(term.changes(since));
                    since = term.version();
                    let alt = usize::from(term.frame().display.alt);
                    let shown: Vec<u64> = term.snapshot().buffers[alt].iter().map(|row| row.id).collect();
                    screens.push(term.changes(0).into_iter().filter(|unit| match unit {
                        Unit::Layout { buffer, .. } => *buffer == alt,
                        Unit::Row(row) => shown.contains(&row.id),
                        _ => true,
                    }).collect());
                }
                _ => {}
            }
        }
        let (change_bytes, screen_bytes) = (encode(&changes), encode(&screens));
        for (units, bytes) in changes.iter().zip(&change_bytes).chain(screens.iter().zip(&screen_bytes)) {
            let mut at = 0;
            for unit in units {
                let (back, used) = Unit::decode(&bytes[at..]).unwrap();
                assert!(back == *unit, "{name}: a unit does not round trip");
                at += used;
            }
        }
        let time = |work: &mut dyn FnMut() -> usize| {
            let check = work();
            median((0..RUNS).map(|_| {
                let start = Instant::now();
                assert_eq!(work(), check, "{name}: a run differs");
                start.elapsed()
            }).collect())
        };
        let per = |duration: Duration, count: usize| duration.as_secs_f64() * 1e6 / count.max(1) as f64;
        let times = [
            per(time(&mut || encode(&changes).iter().map(Vec::len).sum()), changes.len()),
            per(time(&mut || decode(&change_bytes)), changes.len()),
            per(time(&mut || encode(&screens).iter().map(Vec::len).sum()), screens.len()),
            per(time(&mut || decode(&screen_bytes)), screens.len()),
        ];
        let estimates: Vec<usize> = changes.iter().map(|units| units.iter().map(estimate).sum()).collect();
        let sizes: Vec<usize> = change_bytes.iter().map(Vec::len).collect();
        let full: Vec<usize> = screen_bytes.iter().map(Vec::len).collect();
        let span = |values: &[usize]| format!("{} / {} B", percentile(values, 50), percentile(values, 100));
        println!("| {name} | {} | {} | {} | {:.1}, {:.1} us | {:.1}, {:.1} us |", span(&estimates), span(&sizes), span(&full), times[0], times[1], times[2], times[3]);
    }
}
