//! A recorded session (session.rs) as a client of a mosh-like link sees it. The program's output keeps its recorded
//! timing relative to the keys; keys reach it `delay` after they are typed; the server sends its state 8 ms after
//! output (collecting it) and when the echo acknowledgment moves (keys received `echo` ago); states arrive `delay`
//! later plus jitter, some are lost (the server sends its newest state again a round trip later), and only a newer state
//! replaces the one shown. The person typing waits as the recording did (its `wait` records): the keys after a wait are
//! typed, at their recorded pace, once the client's screen shows what was waited for. The client feeds a `Predict` and
//! draws after every event. Measured: per typed character, when the screen first held the text typed so far one more
//! time than when it was typed (the bed's typing rows); screens whose text no state ever had (a wrong character shown);
//! guesses drawn from keys typed into prompts that do not echo; whether the screen ends exactly as the server's.

use crate::predict::{Config, Predict, Stats};
use crate::session::{Record, read};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;
use term::{CLUSTER, Line, Snapshot, Term, Wide};

#[derive(Clone, Copy, Debug)]
pub struct Link {
    /// One way, ms.
    pub delay: u64,
    /// States lost, percent; their arrival spread by up to this many ms.
    pub loss: u64,
    pub jitter: u64,
    /// The echo acknowledgment's delay (mosh: 50 ms).
    pub echo: u64,
    pub seed: u64,
    /// Every state carries the same version (a mosh client applies each diff to the base the server named: states made
    /// from different bases can share a version).
    pub same: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// Per character typed in a run of text, ms until the screen held it (None: never).
    pub latencies: Vec<Option<u64>>,
    pub stats: Stats,
    /// Screens with a row holding a guess no state had there (before or after): a wrong character shown.
    pub wrong: usize,
    /// Guesses drawn from keys typed into prompts that do not echo.
    pub secret: usize,
    /// The screen ended as the server's newest state, nothing left to guess.
    pub settled: bool,
}

/// Collecting output before a state goes out (mosh's server: 8 ms).
const COLLECT: u64 = 8_000;

enum Event {
    /// The server: a record's output reaches its terminal; it sends its state.
    Feed(usize),
    Send,
    /// The client: a key typed (record, which typed key), a state arriving (it, the ack, when it was made).
    Key(usize, usize),
    State(Snapshot, u64, u64),
}

#[derive(Default)]
struct Queue {
    events: BTreeMap<(u64, u64), Event>,
    order: u64,
    /// When each typed key reaches the server.
    arrivals: Vec<u64>,
}

impl Queue {
    fn push(&mut self, at: u64, event: Event) {
        self.order += 1;
        self.events.insert((at, self.order), event);
    }

    /// A part of the recording typed from `offset` on (client time = recorded time + offset); returns when its last key
    /// is typed.
    fn schedule(&mut self, records: &[Record], part: &[usize], offset: u64, delay: u64, echo: u64) -> u64 {
        let mut last = 0;
        for &index in part {
            let at = records[index].at + offset;
            if matches!(records[index].kind.as_str(), "key" | "secret") {
                self.push(at, Event::Key(index, self.arrivals.len()));
                self.arrivals.push(at + delay);
                self.push(at + delay + echo, Event::Send);
                last = at;
            } else {
                self.push(at + delay, Event::Feed(index));
                self.push(at + delay + COLLECT, Event::Send);
            }
        }
        last
    }
}

/// The text a screen shows: each row of the shown buffer (a wide character once), then the cursor.
pub(crate) fn picture(snapshot: &Snapshot) -> String {
    let display = &snapshot.frame.display;
    let mut out = String::new();
    for row in &snapshot.buffers[usize::from(display.alt)] {
        picture_line(&row.line, &mut out);
    }
    write!(out, "{} {}", display.x, display.y).unwrap();
    out
}

fn picture_line(line: &Line, out: &mut String) {
    for cell in line.cells.iter().filter(|cell| !matches!(cell.wide, Wide::Tail | Wide::Spacer)) {
        match cell.text {
            text if text & CLUSTER != 0 => {
                let cluster = &line.clusters[(text & !CLUSTER) as usize];
                out.push_str(if cluster.is_empty() { " " } else { cluster });
            }
            0 => out.push(' '),
            text => out.push(char::from_u32(text).unwrap_or(' ')),
        }
    }
    out.push('\n');
}

#[derive(Default)]
struct Picture {
    lines: Vec<(Line, String)>,
    text: String,
}

impl Picture {
    fn render(&mut self, snapshot: &Snapshot) {
        let display = &snapshot.frame.display;
        let rows = &snapshot.buffers[usize::from(display.alt)];
        self.lines.truncate(rows.len());
        self.text.clear();
        for (index, row) in rows.iter().enumerate() {
            if let Some((line, text)) = self.lines.get_mut(index) {
                // Predicted or independently reconstructed rows can share versions without sharing content.
                if *line != row.line {
                    line.clone_from(&row.line);
                    text.clear();
                    picture_line(line, text);
                }
            } else {
                let mut text = String::new();
                picture_line(&row.line, &mut text);
                self.lines.push((row.line.clone(), text));
            }
            self.text.push_str(&self.lines[index].1);
        }
        write!(self.text, "{} {}", display.x, display.y).unwrap();
    }
}

/// Each row of the shown buffer: where it is and its text.
fn rows(snapshot: &Snapshot, text: &str) -> Vec<(usize, String)> {
    text.lines().take(snapshot.buffers[usize::from(snapshot.frame.display.alt)].len()).map(String::from).enumerate().collect()
}

pub fn run(name: &str, link: Link, config: Config) -> Outcome {
    let records = read(name);
    let runs = runs(&records, &config);
    let (delay, echo) = (link.delay * 1000, link.echo * 1000);
    let mut random = Random(link.seed | 1);
    let size = records[0].size;
    let mut server = Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, profile: config.profile, ..term::Config::default() });
    // The recording in parts, each typed once the screen shows what the part before waited for. A part begins with its
    // first key: output before it is the program going on (it keeps the part before's timing).
    let mut parts: Vec<(Vec<usize>, Option<usize>)> = vec![(Vec::new(), None)];
    for (index, record) in records.iter().enumerate().skip(1) {
        let waited = parts.last().unwrap().1.is_some();
        match record.kind.as_str() {
            "wait" if !waited => parts.last_mut().unwrap().1 = Some(index),
            "key" | "secret" if waited => parts.push((vec![index], None)),
            "out" | "size" | "key" | "secret" => parts.last_mut().unwrap().0.push(index),
            _ => {}
        }
    }
    let mut queue = Queue::default();
    let (mut part, mut now, mut offset) = (0, 0, 0);
    let mut typed_until = queue.schedule(&records, &parts[0].0, 0, delay, echo);
    // How often the screen showed what the part waits for when its last key was typed (it waits for once more).
    let mut seen = None;
    let mut predict = Predict::new(config);
    let (mut state, mut made, mut ack, mut number) = (None::<Snapshot>, 0, 0, 0);
    let (mut secrets, mut pictures, mut states, mut shown) = (HashSet::new(), Vec::new(), HashSet::new(), String::new());
    let mut base_rows = Vec::new();
    let (mut base_picture, mut drawn_picture) = (Picture::default(), Picture::default());
    let (mut pending, mut latencies, mut secret) = (Vec::<(usize, u64, usize)>::new(), vec![None; runs.len()], 0);
    loop {
        let wake = predict.deadline().map(|ms| ms * 1000).filter(|wake| *wake >= now);
        let next = queue.events.first_key_value().map(|(key, _)| key.0);
        now = match wake.into_iter().chain(next).min() {
            Some(at) => at,
            // Nothing left to happen and the wait never showed: the person goes on.
            None if part + 1 < parts.len() => {
                // A person waits at least as long as the recording did: the program's output keeps its order.
                offset = now.saturating_sub(records[parts[part].1.unwrap()].at).max(offset);
                part += 1;
                (typed_until, seen) = (queue.schedule(&records, &parts[part].0, offset, delay, echo), None);
                continue;
            }
            None => break,
        };
        if next == Some(now) {
            match queue.events.pop_first().unwrap().1 {
                Event::Feed(index) if records[index].kind == "size" => drop(server.resize(records[index].size.0, records[index].size.1)),
                Event::Feed(index) => drop(server.feed(&records[index].bytes)),
                Event::Send => {
                    let acked = queue.arrivals.iter().filter(|arrival| **arrival + echo <= now).count() as u64;
                    if random.below(100) < link.loss {
                        queue.push(now + 2 * delay + 50_000, Event::Send);
                    } else {
                        let mut snapshot = server.snapshot();
                        if link.same {
                            snapshot.frame.version = 1;
                        }
                        queue.push(now + delay + random.below(link.jitter * 1000 + 1), Event::State(snapshot, acked, now));
                    }
                }
                Event::Key(index, key) => {
                    let before = predict.stats().inputs;
                    predict.input(now / 1000, &records[index].bytes);
                    number += 1;
                    predict.sent(number);
                    if records[index].kind == "secret" {
                        secrets.extend(before + 1..=predict.stats().inputs);
                    }
                    if let Some(run) = &runs[key] {
                        pending.push((key, now, shown.matches(run.as_str()).count()));
                    }
                }
                Event::State(snapshot, acked, at) if at > made => {
                    base_picture.render(&snapshot);
                    base_rows = rows(&snapshot, &base_picture.text);
                    states.extend(base_rows.iter().cloned());
                    (made, ack) = (at, acked);
                    predict.update(now / 1000, &snapshot, ack);
                    state = Some(snapshot);
                }
                Event::State(..) => {}
            }
        } else if let Some(snapshot) = &state {
            predict.update(now / 1000, snapshot, ack);
        }
        let Some(snapshot) = &state else { continue };
        // Use the receiving helper's copy-on-draw path.
        let drawn = predict.drawing(snapshot);
        secret += predict.drawn_inputs().iter().filter(|input| secrets.contains(input)).count();
        drawn_picture.render(&drawn);
        if drawn_picture.text != shown {
            // The rows a guess is drawn on, as (row, text): a wrong character shown is such a row no state had.
            let rows = rows(&drawn, &drawn_picture.text);
            pictures.push(rows.into_iter().filter(|row| base_rows.get(row.0) != Some(row)).collect::<Vec<_>>());
            std::mem::swap(&mut shown, &mut drawn_picture.text);
            pending.retain(|(key, at, count)| {
                let seen = shown.matches(runs[*key].as_deref().unwrap()).count() > *count;
                if seen {
                    latencies[*key] = Some((now - at) / 1000);
                }
                !seen
            });
        }
        // The person goes on once the screen shows what the part waited for once more than when its keys were typed.
        if let Some(wait) = parts[part].1.filter(|_| now >= typed_until) {
            let count = shown.matches(std::str::from_utf8(&records[wait].bytes).unwrap()).count();
            if *seen.get_or_insert(count) < count {
                offset = now.saturating_sub(records[wait].at).max(offset);
                part += 1;
                (typed_until, seen) = (queue.schedule(&records, &parts[part].0, offset, delay, echo), None);
            }
        }
    }
    let typed = latencies.into_iter().zip(&runs).filter(|(_, run)| run.is_some()).map(|(latency, _)| latency).collect();
    let wrong = pictures.iter().filter(|rows| rows.iter().any(|row| !states.contains(row))).count();
    let settled = state.is_some_and(|state| {
        let mut drawn = state.clone();
        predict.draw(&mut drawn);
        drawn == state && predict.pending() == 0
    });
    Outcome { latencies: typed, stats: predict.stats(), wrong, secret, settled }
}

/// Per typed key, the run of text typed so far that the program's screen holds once more after it (the bed's typing
/// rows: from when it was typed until the screen holds it); None for a key not echoed as text (a command, a control key,
/// a secret).
pub(crate) fn runs(records: &[Record], config: &Config) -> Vec<Option<String>> {
    let size = records[0].size;
    let mut term = Term::new(term::Config { cols: size.0, rows: size.1, scrollback: 0, profile: config.profile, ..term::Config::default() });
    let mut feed = records.iter().filter(|r| r.kind == "out").peekable();
    let typed: Vec<&Record> = records.iter().filter(|r| matches!(r.kind.as_str(), "key" | "secret")).collect();
    let (mut out, mut run) = (Vec::new(), String::new());
    for (index, record) in typed.iter().enumerate() {
        while let Some(output) = feed.next_if(|r| r.at <= record.at) {
            term.feed(&output.bytes);
        }
        let before = picture(&term.snapshot());
        let next = typed.get(index + 1).map_or(u64::MAX, |r| r.at);
        while let Some(output) = feed.next_if(|r| r.at < next) {
            term.feed(&output.bytes);
        }
        let after = picture(&term.snapshot());
        let text = std::str::from_utf8(&record.bytes).ok().filter(|t| t.chars().count() == 1 && !t.chars().any(char::is_control));
        let echoed = |run: &str| after.matches(run).count() > before.matches(run).count();
        run = match text.filter(|_| record.kind == "key") {
            Some(text) if echoed(&(run.clone() + text)) => run + text,
            Some(text) if echoed(text) => text.to_string(),
            _ => String::new(),
        };
        out.push((!run.is_empty()).then(|| run.clone()));
    }
    out
}

/// xorshift64*: a fixed seed, the same run every time.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D) % n.max(1)
    }
}
