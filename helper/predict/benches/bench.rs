//! `taskset -c N cargo bench --offline`: every recorded session (fixtures/*.session, agents too) as a client over a link of 75 ms
//! each way sees it (states after output, acknowledged 50 ms after keys arrive): time per `input` (a key guessed), per
//! `update` (a state judged), per `draw`; then `edit` (fast path) against `plain` (written through a terminal) on the
//! row under every key, checked equal. Medians of 9 runs; every run's counts equal the first run's.

#[path = "../src/session.rs"]
mod session;

use dispatch_protocol_predict::{Action, Config, Predict, Stats, decode, edit, plain};
use session::{APPS, COMMANDS, Record, SESSIONS, read};
use std::time::{Duration, Instant};
use term::{Attr, Snapshot, Term};

const DELAY: u64 = 75_000;
const ECHO: u64 = 50_000;

/// Time spent in, and calls of: input, update, draw.
type Spent = [(Duration, u64); 3];

fn timed<T>(spent: &mut (Duration, u64), call: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = call();
    spent.0 += start.elapsed();
    spent.1 += 1;
    out
}

/// A session over the link: states (made after each output, arriving a delay later with the keys acknowledged then).
fn replay(records: &[Record], spent: &mut Spent) -> Stats {
    let size = records[0].size;
    let mut server = Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, ..term::Config::default() });
    let mut predict = Predict::new(Config::default());
    let (mut states, mut keys, mut shown) = (std::collections::VecDeque::<(u64, Snapshot, u64)>::new(), Vec::new(), None::<(Snapshot, u64)>);
    let deliver = |until: u64, predict: &mut Predict, states: &mut std::collections::VecDeque<(u64, Snapshot, u64)>, shown: &mut Option<(Snapshot, u64)>, spent: &mut Spent| {
        while states.front().is_some_and(|state| state.0 <= until) {
            let (at, snapshot, ack) = states.pop_front().unwrap();
            timed(&mut spent[1], || predict.update(at / 1000, &snapshot, ack));
            let mut drawn = snapshot.clone();
            timed(&mut spent[2], || predict.draw(&mut drawn));
            *shown = Some((snapshot, ack));
        }
    };
    for record in records {
        match record.kind.as_str() {
            "key" | "secret" => {
                deliver(record.at, &mut predict, &mut states, &mut shown, spent);
                timed(&mut spent[0], || predict.input(record.at / 1000, &record.bytes));
                keys.push(record.at);
                predict.sent(keys.len() as u64);
                if let Some((snapshot, _)) = &shown {
                    let mut drawn = snapshot.clone();
                    timed(&mut spent[2], || predict.draw(&mut drawn));
                }
            }
            "out" => {
                server.feed(&record.bytes);
                let ack = keys.iter().filter(|at| **at + ECHO <= record.at).count() as u64;
                states.push_back((record.at + 2 * DELAY, server.snapshot(), ack));
            }
            _ => {}
        }
    }
    let end = states.back().map_or(0, |state| state.0) + 2_000_000;
    deliver(end, &mut predict, &mut states, &mut shown, spent);
    if let Some((snapshot, _)) = &shown {
        timed(&mut spent[1], || predict.update(end / 1000, snapshot, keys.len() as u64));
    }
    predict.stats()
}

/// `edit` and `plain` on the row under every single-action key of a session (typing started where the cursor was at
/// the first key after a barrier): their times, and whether they gave the same edit every time.
fn edits(records: &[Record], spent: &mut [(Duration, u64); 4]) -> bool {
    let size = records[0].size;
    let mut term = Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, ..term::Config::default() });
    let (mut start, mut equal) = (None, true);
    for record in records {
        match record.kind.as_str() {
            "out" => drop(term.feed(&record.bytes)),
            "key" | "secret" => {
                let snapshot = term.snapshot();
                let display = &snapshot.frame.display;
                let row = &snapshot.buffers[usize::from(display.alt)][usize::from(display.y)];
                let x = usize::from(display.x);
                let actions = decode(&record.bytes);
                let [action] = &actions[..] else { start = None; continue };
                if *action == Action::Barrier {
                    start = None;
                    continue;
                }
                let from = *start.get_or_insert(x);
                let pen = Attr::default();
                // The fast path's own cases: printable ASCII typed where the text ends.
                let ascii = matches!(action, Action::Text(t) if t.bytes().all(|b| (0x20..0x7f).contains(&b)));
                let at = if ascii && (x..row.line.cells.len()).all(|at| row.line.cells[at].text == 0) { 2 } else { 0 };
                let fast = timed(&mut spent[at], || edit(&row.line, x, from, action, &pen, term::Profile::GHOSTTY));
                let reference = timed(&mut spent[at + 1], || plain(&row.line, x, from, action, &pen, term::Profile::GHOSTTY));
                equal &= fast == reference;
            }
            _ => {}
        }
    }
    equal
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn main() {
    let sessions: Vec<Vec<Record>> = SESSIONS.iter().chain(&APPS).chain(&COMMANDS).map(|name| read(name)).collect();
    let (mut runs, mut first) = (Vec::new(), None);
    for _ in 0..9 {
        let mut spent: Spent = Default::default();
        let mut edited: [(Duration, u64); 4] = Default::default();
        let stats: Vec<Stats> = sessions.iter().map(|records| replay(records, &mut spent)).collect();
        assert!(sessions.iter().all(|records| edits(records, &mut edited)), "the fast path differs from the plain one");
        assert_eq!(*first.get_or_insert(stats.clone()), stats, "a run's counts differ from the first run's");
        runs.push((spent, edited));
    }
    // Microseconds per call (median over the runs) and calls in a run, of the time and count `pick` takes from a run.
    type Run = (Spent, [(Duration, u64); 4]);
    let per = |pick: &dyn Fn(&Run) -> (Duration, u64)| {
        median(runs.iter().map(|run| { let (time, calls) = pick(run); time.as_nanos() as f64 / calls.max(1) as f64 / 1000.0 }).collect())
    };
    let rows: [(&str, &dyn Fn(&Run) -> (Duration, u64)); 7] = [
        ("input (a key)", &|run| run.0[0]),
        ("update (a state)", &|run| run.0[1]),
        ("draw", &|run| run.0[2]),
        ("edit, typing where the text ends", &|run| run.1[2]),
        ("plain, the same keys", &|run| run.1[3]),
        ("edit, every other key", &|run| run.1[0]),
        ("plain, every other key", &|run| run.1[1]),
    ];
    let total: Stats = first.unwrap().iter().fold(Stats::default(), |sum, s| Stats {
        inputs: sum.inputs + s.inputs, waited: sum.waited + s.waited, guesses: sum.guesses + s.guesses, drawn: sum.drawn + s.drawn,
        confirmed: sum.confirmed + s.confirmed, early: sum.early + s.early, undone: sum.undone + s.undone, hidden: sum.hidden + s.hidden,
        gone: sum.gone + s.gone,
        attributed: sum.attributed + s.attributed,
        hidden_attributed: sum.hidden_attributed + s.hidden_attributed,
        unknown: sum.unknown + s.unknown,
        hidden_unknown: sum.hidden_unknown + s.hidden_unknown,
    });
    println!("{} sessions, 9 runs, medians; counts {total:?}", sessions.len());
    for (name, pick) in rows {
        println!("{name:36} {:8.2} us per call ({} calls a run)", per(pick), pick(&runs[0]).1);
    }
}
