//! Independent native references against this crate on recorded streams (../fixtures),
//! each side computing the same observed projection, both outputs checked equal on every run. Prints the median
//! of the runs for each side.
//!
//! - tmux stream: the control stream to every pane's output. Reference: `control::Decoder` (lines, reply blocks,
//!   `%output` decoding). Crate: `Lines`, an observing `Tmux` and its model (which also applies notifications).
//! - tmux snapshots: the reference's own snapshot queries and their reply blocks to windows, layouts and panes. Reference:
//!   `control::Decoder` and `snapshot::Snapshot::parse`. Crate: `Tmux` reading the same blocks into its model.
//! - herdr frames: `terminal.frame` lines to bytes. Reference: independent JSON and `native::Decoder::frame`. Crate: `Herdr`.
//! - herdr snapshots: `session_snapshot` replies to workspaces, tabs, panes and layouts. Reference: independent JSON,
//!   `native::Snapshot::read` and `native::Graph::topology`. Crate: `Herdr` into its model.
//!
//! Run on one core: `cargo build --release --manifest-path oracle/Cargo.toml` (or `--profile ship` for native
//! deployment optimization), then `taskset -c <core> <binary> [runs]`.
mod native;
use codegen::json::Json;
use native::herdr as reference;
use native::tmux::{control,snapshot::Snapshot};
use dispatch_protocol_mux::herdr::Herdr;
use dispatch_protocol_mux::tmux::Tmux;
use dispatch_protocol_mux::{Adapter, Backend, Body, Channel, Event, Id, Lines, Model, Pane};
use std::hint::black_box;
use std::time::{Duration, Instant};

/// (direction, channel, bytes) of a fixture.
fn fixture(name: &str) -> Vec<(String, String, Vec<u8>)> {
    let data = std::fs::read(format!("{}/../fixtures/{name}.lines", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (mut records, mut at) = (Vec::new(), 0);
    for _ in 0..data.len() {
        if at == data.len() {
            break;
        }
        let end = at + data[at..].iter().position(|b| *b == b'\n').unwrap();
        let head = String::from_utf8(data[at..end].to_vec()).unwrap();
        let fields: Vec<&str> = head.split(' ').collect();
        let length: usize = fields[2].parse().unwrap();
        records.push((fields[0].to_owned(), fields[1].to_owned(), data[end + 1..end + 1 + length].to_vec()));
        at = end + 2 + length;
    }
    records
}

/// Times both sides `runs` times, interleaved; every run's outputs must be equal.
fn bench<T: PartialEq + std::fmt::Debug>(name: &str, bytes: usize, runs: usize, reference: impl Fn() -> T, ours: impl Fn() -> T) {
    // A second argument picks the benchmarks whose names hold it (for a profiler); a third, `crate` or `reference`, runs
    // only that side.
    let pick: Vec<String> = std::env::args().skip(2).collect();
    if pick.first().is_some_and(|pick| !name.contains(pick.as_str())) {
        return;
    }
    if let Some(side) = pick.get(1) {
        for _ in 0..runs {
            if side == "crate" { black_box(ours()); } else { black_box(reference()); }
        }
        return;
    }
    let (mut theirs, mut mine) = (Vec::new(), Vec::new());
    for _ in 0..runs {
        let start = Instant::now();
        let a = black_box(reference());
        theirs.push(start.elapsed());
        let start = Instant::now();
        let b = black_box(ours());
        mine.push(start.elapsed());
        if a != b {
            let (a, b) = (format!("{a:?}"), format!("{b:?}"));
            let at = a.chars().zip(b.chars()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
            let near = |text: &str| text.chars().skip(at.saturating_sub(300)).take(600).collect::<String>();
            panic!("{name}: outputs differ at {at} of {} / {}\nreference: {}\ncrate:  {}", a.len(), b.len(), near(&a), near(&b));
        }
    }
    let median = |times: &mut Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };
    let (theirs, mine) = (median(&mut theirs), median(&mut mine));
    let rate = |time: Duration| bytes as f64 / time.as_secs_f64() / 1e6;
    println!(
        "{name:<30} reference {:>8.1} MB/s  crate {:>8.1} MB/s  x{:.2}  ({runs} runs, {:.1} MB each, outputs equal)",
        rate(theirs),
        rate(mine),
        theirs.as_secs_f64() / mine.as_secs_f64(),
        bytes as f64 / 1e6
    );
}

/// A model with a backend for an adapter to fill.
fn model() -> (Model, Id) {
    let mut model = Model::new();
    let backend = model.backend("backend", Backend::default());
    (model, backend)
}

/// The control stream as the multiplexer sent it.
fn stream(name: &str) -> Vec<u8> {
    fixture(name).into_iter().filter(|r| r.0 == "in").flat_map(|r| r.2.into_iter().chain(*b"\n")).collect()
}

/// The stream as the reference gets it: one piece per control session (the app hands it each session's bytes after
/// the DCS that starts it, up to `%exit`).
fn sessions(stream: &[u8]) -> Vec<Vec<u8>> {
    let mut sessions: Vec<Vec<u8>> = Vec::new();
    for line in stream.split_inclusive(|b| *b == b'\n') {
        match line.strip_prefix(b"\x1bP") {
            Some(rest) => sessions.push(rest[rest.iter().position(|b| *b == b'p').unwrap() + 1..].to_vec()),
            None => sessions.last_mut().unwrap().extend_from_slice(line),
        }
    }
    sessions
}

fn tmux_stream(name: &str, runs: usize, repeat: usize) {
    let stream = stream(name);
    let sessions = sessions(&stream);
    let reference = || {
        let mut out = Vec::new();
        for _ in 0..repeat {
            out.clear();
            for session in &sessions {
                let mut decoder = control::Decoder::default();
                for chunk in session.chunks(65536) {
                    for event in decoder.feed(chunk).unwrap() {
                        if let control::Event::Output { bytes, .. } = event {
                            out.extend_from_slice(&bytes);
                        }
                    }
                }
            }
        }
        out
    };
    let ours = || {
        let mut out = Vec::new();
        for _ in 0..repeat {
            out.clear();
            let (mut model, backend) = model();
            let (mut tmux, mut lines, mut sends) = (Tmux::new(false, backend), Lines::new(usize::MAX), Vec::new());
            for chunk in stream.chunks(65536) {
                lines.feed(chunk, |line| tmux.receive(&mut model, Channel::Control, line.unwrap(), &mut sends).unwrap());
                model.commit();
                for event in model.events() {
                    if let Event::Output(_, bytes) = event {
                        out.extend_from_slice(&bytes);
                    }
                }
            }
        }
        out
    };
    bench(&format!("tmux stream, {name}"), stream.len() * repeat, runs, reference, ours);
}

/// The reference's snapshot queries (its `list-windows ... ; list-panes ... ; display-message ...` lines) and the
/// reply blocks that answer them, as received.
fn tmux_snapshots(name: &str, runs: usize, repeat: usize) {
    let records = fixture(name);
    let opening = records.iter().find(|r| r.2.starts_with(b"%session-changed")).unwrap().2.clone();
    // Replies answer commands in order, one block each; after a failing command tmux skips the rest of its line.
    let mut asked: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut pending: std::collections::VecDeque<(usize, bool)> = Default::default();
    let mut blocks: std::collections::BTreeMap<usize, (Vec<u8>, Vec<u8>, usize, bool)> = Default::default();
    let mut block: Option<Vec<u8>> = None;
    for (index, (direction, _, line)) in records.iter().enumerate() {
        if direction == "out" {
            let snapshot = line.starts_with(b"list-windows -F \"#{automatic-rename}");
            let count = line.windows(3).filter(|w| w == b" ; ").count() + 1;
            pending.extend((0..count).map(|_| (index, snapshot)));
            if snapshot {
                blocks.insert(index, (line.clone(), Vec::new(), count, true));
            }
            continue;
        }
        if direction != "in" {
            continue;
        }
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if block.is_none() && line.starts_with(b"%begin ") && line.ends_with(b" 1") {
            block = Some(Vec::new());
        }
        let Some(lines) = block.as_mut() else { continue };
        lines.extend_from_slice(line);
        lines.push(b'\n');
        let failed = line.starts_with(b"%error ");
        if !(line.starts_with(b"%end ") || failed) {
            continue;
        }
        let lines = block.take().unwrap();
        let Some((owner, snapshot)) = pending.pop_front() else { continue };
        if failed {
            pending.retain(|(next, _)| *next != owner);
        }
        if let Some((query, blob, left, ok)) = blocks.get_mut(&owner).filter(|_| snapshot) {
            blob.extend_from_slice(&lines);
            (*left, *ok) = (*left - 1, *ok && !failed);
            if *left == 0 || failed {
                if *ok && *left == 0 {
                    asked.push((query.clone(), std::mem::take(blob)));
                }
                blocks.remove(&owner);
            }
        }
    }
    let bytes: usize = asked.iter().map(|(_, blob)| blob.len()).sum();
    let reference = || {
        let mut last = Vec::new();
        for _ in 0..repeat {
            let mut decoder = control::Decoder::default();
            for (_, blob) in &asked {
                let replies: Vec<control::Lines> = decoder
                    .feed(blob)
                    .unwrap()
                    .into_iter()
                    .filter_map(|event| if let control::Event::Reply { lines, .. } = event { Some(lines) } else { None })
                    .collect();
                let snapshot = Snapshot::parse(&replies[0], &replies[1], &replies[2], &replies[4]).unwrap();
                last = snapshot.windows.iter().map(|w| (format!("@{}", w.id), w.name.clone(), w.layout.ids().len())).collect();
            }
        }
        last
    };
    let ours = || {
        let mut last = Vec::new();
        for _ in 0..repeat {
            let (mut model, backend) = model();
            let (mut tmux, mut lines, mut sends) = (Tmux::new(false, backend), Lines::new(usize::MAX), Vec::new());
            tmux.receive(&mut model, Channel::Control, &opening, &mut sends).unwrap();
            for (query, blob) in &asked {
                tmux.sent(Channel::Control, query);
                lines.feed(blob, |line| tmux.receive(&mut model, Channel::Control, line.unwrap(), &mut sends).unwrap());
                model.commit();
            }
            let session = model.nodes().values().find_map(|node| if let Body::Session(s) = &node.body { Some(s.clone()) } else { None });
            last = session
                .unwrap()
                .windows
                .iter()
                .map(|id| match &model.node(*id).unwrap().body {
                    Body::Window(w) => (tmux.key(*id).unwrap().to_owned(), w.name.clone(), w.layout.as_ref().unwrap().panes().len()),
                    _ => unreachable!(),
                })
                .collect();
        }
        last
    };
    bench(&format!("tmux snapshots, {name}"), bytes * repeat, runs, reference, ours);
}

fn herdr_frames(runs: usize, repeat: usize) {
    let frames: Vec<Vec<u8>> = fixture("herdr-frames")
        .into_iter()
        .filter(|r| r.0 == "in" && r.2.windows(16).any(|w| w == b"\"terminal.frame\""))
        .map(|r| r.2)
        .collect();
    let bytes: usize = frames.iter().map(Vec::len).sum();
    let reference = || {
        let mut out = Vec::new();
        for _ in 0..repeat {
            out.clear();
            let mut decoder = reference::Decoder::default();
            for line in &frames {
                let json = Json::parse(std::str::from_utf8(line).unwrap()).unwrap();
                if let Some(bytes) = decoder.frame(&json).unwrap() {
                    out.extend_from_slice(&bytes);
                }
            }
        }
        out
    };
    let ours = || {
        let mut out = Vec::new();
        for _ in 0..repeat {
            out.clear();
            let (mut model, backend) = model();
            let (mut herdr, mut sends) = (Herdr::new(false, backend), Vec::new());
            let pane = model.create("pane", Body::Pane(Pane::default()));
            for line in &frames {
                herdr.receive(&mut model, Channel::Pane(pane), line, &mut sends).unwrap();
                for event in model.events() {
                    if let Event::Output(_, bytes) = event {
                        out.extend_from_slice(&bytes);
                    }
                }
            }
        }
        out
    };
    bench("herdr frames", bytes * repeat, runs, reference, ours);
}

fn herdr_snapshots(runs: usize, repeat: usize) {
    let snapshots: Vec<Vec<u8>> = fixture("herdr-moves")
        .into_iter()
        .filter(|r| r.0 == "in" && r.1 == "control" && r.2.windows(18).any(|w| w == b"\"session_snapshot\""))
        .map(|r| r.2)
        .collect();
    let bytes: usize = snapshots.iter().map(Vec::len).sum();
    let reference = || {
        let mut keys = Vec::new();
        for _ in 0..repeat {
            let mut graph = reference::Graph::default();
            for line in &snapshots {
                let json = Json::parse(std::str::from_utf8(line).unwrap()).unwrap();
                let snapshot = json.get("result").and_then(|result| result.get("snapshot")).unwrap();
                let snapshot = reference::Snapshot::read(snapshot).unwrap();
                let (nodes, _layouts) = graph.topology(0, &snapshot).unwrap();
                keys = nodes.into_iter().map(|node| node.key).collect();
            }
        }
        keys.sort();
        keys
    };
    let ours = || {
        let mut keys = Vec::new();
        for _ in 0..repeat {
            let (mut model, backend) = model();
            let (mut herdr, mut sends) = (Herdr::new(false, backend), Vec::new());
            for line in &snapshots {
                herdr.receive(&mut model, Channel::Control, line, &mut sends).unwrap();
                model.commit();
            }
            keys = model.nodes().keys().filter_map(|id| herdr.key(*id).map(str::to_owned)).collect();
        }
        keys.sort();
        keys
    };
    bench("herdr snapshots", bytes * repeat, runs, reference, ours);
    // The JSON reading alone, both sides: the count of string values seen.
    let reference = || {
        let mut count = 0;
        for _ in 0..repeat {
            for line in &snapshots {
                let json = Json::parse(std::str::from_utf8(line).unwrap()).unwrap();
                count = json.get("result").and_then(|r| r.get("snapshot")).and_then(|s| s.get("panes")).and_then(|p| p.list()).map_or(0, |a| a.len());
            }
        }
        count
    };
    let ours = || {
        let mut count = 0;
        for _ in 0..repeat {
            for line in &snapshots {
                let json = dispatch_protocol_mux::json::parse(line).unwrap();
                count = json.root().get("result").and_then(|r| r.get("snapshot")).and_then(|s| s.get("panes")).map_or(0, |p| p.array().count());
            }
        }
        count
    };
    bench("herdr snapshots, JSON only", bytes * repeat, runs, reference, ours);
}

fn main() {
    let runs: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(21);
    // Usage: [runs] [benchmark name part] [crate|reference]
    for name in ["tmux-find", "tmux-tui", "tmux-control"] {
        tmux_stream(name, runs, 40);
    }
    tmux_snapshots("tmux-layouts", runs, 40);
    herdr_frames(runs, 40);
    herdr_snapshots(runs, 100);
}
