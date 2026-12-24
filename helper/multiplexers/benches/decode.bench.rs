//! Speed of the byte-heavy paths on recorded streams (fixtures/): tmux `%output` unescaping, herdr frame lines
//! (JSON + base64) and newline search, each the plain way and the vector way. Every run checks that both give the
//! same output. Prints the median of the runs. Then the replicated tree's size on the wire (no timing).
//! Run on one core: `cargo bench --no-run`, then `taskset -c <core> <bench binary> [runs]`.
use dispatch_protocol_mux::herdr::Herdr;
use dispatch_protocol_mux::{
    Adapter, Axis, Body, Cell, Channel, Event, Id, Layout, Lines, Model, Pane,
};
use dispatch_protocol_mux::{
    Backend, Session, Snapshot, Unit, Version, Window, json, simd, tmux::Tmux,
};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::time::{Duration, Instant};

/// (received, channel, line) of a fixture's multiplexer lines (its `app` records left out).
fn fixture(name: &str) -> Vec<(bool, String, Vec<u8>)> {
    let data = std::fs::read(format!(
        "{}/fixtures/{name}.lines",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let mut records = Vec::new();
    let mut at = 0;
    for _ in 0..data.len() {
        if at == data.len() {
            break;
        }
        let end = at + data[at..].iter().position(|b| *b == b'\n').unwrap();
        let head = String::from_utf8(data[at..end].to_vec()).unwrap();
        let fields: Vec<&str> = head.split(' ').collect();
        let length: usize = fields[2].parse().unwrap();
        // `app` records are what the recorded helper told the app, not multiplexer lines.
        records.extend((fields[0] != "app").then(|| {
            (
                fields[0] == "in",
                fields[1].to_owned(),
                data[end + 1..end + 1 + length].to_vec(),
            )
        }));
        at = end + 2 + length;
    }
    records
}

fn payloads(name: &str) -> Vec<Vec<u8>> {
    fixture(name)
        .into_iter()
        .filter(|(received, _, line)| *received && line.starts_with(b"%output %"))
        .map(|(_, _, line)| {
            // A pty can double the `\r` it puts before `\n` (the recordings hold some `\r\r\n`): every one goes.
            let line = &line[..line
                .iter()
                .rposition(|b| *b != b'\r')
                .map_or(0, |at| at + 1)];
            let start = 8 + line[8..].iter().position(|b| *b == b' ').unwrap() + 1;
            line[start..].to_vec()
        })
        .collect()
}

/// Runs both ways `runs` times, each over the inputs `repeat` times; the outputs of every run must be equal.
fn bench(
    name: &str,
    runs: usize,
    repeat: usize,
    inputs: &[Vec<u8>],
    plain: impl Fn(&[u8], &mut Vec<u8>),
    fast: impl Fn(&[u8], &mut Vec<u8>),
) {
    let bytes: usize = inputs.iter().map(Vec::len).sum::<usize>() * repeat;
    let time = |f: &dyn Fn(&[u8], &mut Vec<u8>), out: &mut Vec<u8>| {
        let start = Instant::now();
        for _ in 0..repeat {
            out.clear();
            for input in inputs {
                f(black_box(input), out);
            }
        }
        start.elapsed()
    };
    let (mut slow, mut quick) = (Vec::new(), Vec::new());
    for _ in 0..runs {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        slow.push(time(&plain, &mut a));
        quick.push(time(&fast, &mut b));
        assert!(
            a == b,
            "{name}: the vector path's output differs from the plain path's"
        );
    }
    let median = |times: &mut Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };
    let (slow, quick) = (median(&mut slow), median(&mut quick));
    let rate = |time: Duration| bytes as f64 / time.as_secs_f64() / 1e6;
    println!(
        "{name:<34} {:>8.1} MB/s plain {:>8.1} MB/s vector  x{:.2}  ({} runs, {} MB each, outputs equal)",
        rate(slow),
        rate(quick),
        slow.as_secs_f64() / quick.as_secs_f64(),
        runs,
        bytes / 1_000_000
    );
}

fn main() {
    let runs: usize = std::env::args()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(9);
    for (name, file) in [
        ("tmux %output, find listing", "tmux-find"),
        ("tmux %output, agent TUI", "tmux-tui"),
    ] {
        let inputs = payloads(file);
        bench(
            name,
            runs,
            200,
            &inputs,
            |input, out| simd::plain::unescape(input, out).unwrap(),
            |input, out| simd::unescape(input, out).unwrap(),
        );
    }
    let frames: Vec<Vec<u8>> = fixture("herdr-frames")
        .into_iter()
        .filter(|r| r.0)
        .map(|r| r.2)
        .collect();
    let frame =
        |find: fn(&[u8], u8, u8) -> Option<usize>,
         base64: fn(&[u8], &mut Vec<u8>) -> Result<(), dispatch_protocol_mux::Error>| {
            move |line: &[u8], out: &mut Vec<u8>| {
                let json = json::parse_with(line, find).unwrap();
                base64(json.root().get("bytes").unwrap().bytes().unwrap(), out).unwrap();
            }
        };
    bench(
        "herdr frame lines, JSON + base64",
        runs,
        200,
        &frames,
        frame(simd::plain::find, simd::plain::base64),
        frame(simd::find, simd::base64),
    );
    let stream: Vec<u8> = fixture("tmux-tui")
        .into_iter()
        .filter(|r| r.0)
        .flat_map(|r| r.2.into_iter().chain(*b"\n"))
        .collect();
    let lines = |find: fn(&[u8], u8, u8) -> Option<usize>| {
        move |input: &[u8], out: &mut Vec<u8>| {
            let mut at = 0;
            for _ in 0..input.len() {
                let Some(end) = find(&input[at..], b'\n', b'\n') else {
                    break;
                };
                out.extend_from_slice(&(end as u32).to_le_bytes());
                at += end + 1;
            }
        }
    };
    bench(
        "newline search, tmux stream",
        runs,
        200,
        &[stream],
        lines(simd::plain::find),
        lines(simd::find),
    );
    // The whole way in: the recorded stream cut into lines and read by an observing tmux adapter into a model, the
    // pane output taken from its events. Checked against the plain decoding of the same `%output` lines.
    for file in ["tmux-find", "tmux-tui"] {
        let records = fixture(file);
        let stream: Vec<u8> = records
            .iter()
            .filter(|r| r.0)
            .flat_map(|r| r.2.iter().copied().chain(*b"\n"))
            .collect();
        let mut expected = Vec::new();
        for payload in payloads(file) {
            simd::plain::unescape(&payload, &mut expected).unwrap();
        }
        let mut times = Vec::new();
        for _ in 0..runs {
            let start = Instant::now();
            let mut out = Vec::new();
            for _ in 0..20 {
                out.clear();
                let (mut model, mut lines, mut sends) =
                    (Model::new(), Lines::new(usize::MAX), Vec::new());
                let mut tmux = Tmux::new(false, model.backend("tmux", Backend::default()));
                for chunk in stream.chunks(65536) {
                    lines.feed(chunk, |line| {
                        tmux.receive(&mut model, Channel::Control, line.unwrap(), &mut sends)
                            .unwrap()
                    });
                    model.commit();
                    for event in model.events() {
                        if let Event::Output(_, bytes) = event {
                            out.extend_from_slice(&bytes);
                        }
                    }
                }
            }
            times.push(start.elapsed());
            assert!(
                out == expected,
                "{file}: the adapter's output differs from the plain decoding"
            );
        }
        times.sort();
        let rate = (stream.len() * 20) as f64 / times[runs / 2].as_secs_f64() / 1e6;
        println!(
            "{:<34} {rate:>8.1} MB/s of control stream ({runs} runs, output equals plain decoding)",
            format!("{file}, whole adapter path")
        );
    }
    wire();
}

/// The bytes of a number as LEB128.
fn varint(value: u64) -> usize {
    (64 - value.max(1).leading_zeros() as usize).div_ceil(7)
}

fn bytes(units: impl IntoIterator<Item = Unit>) -> usize {
    let mut out = Vec::new();
    for unit in units {
        unit.encode(&mut out);
    }
    out.len()
}

/// The trees a recording gave the model, one per version the tree had.
fn trees(name: &str) -> Vec<Snapshot> {
    let (mut model, mut trees) = (Model::new(), Vec::<Snapshot>::new());
    let backend = model.backend(name, Backend::default());
    let (mut tmux, mut herdr) = (Tmux::new(false, backend), Herdr::new(false, backend));
    let mut out = Vec::new();
    let adapter: &mut dyn Adapter = if name.starts_with("tmux") {
        &mut tmux
    } else {
        &mut herdr
    };
    for (received, channel, line) in fixture(name) {
        let channel = match channel.strip_prefix("pane:") {
            Some(key) => match adapter.id(key) {
                Some(id) => Channel::Pane(id),
                None => continue,
            },
            None => Channel::Control,
        };
        if !received {
            adapter.sent(channel, &line);
            continue;
        }
        adapter
            .receive(&mut model, channel, &line, &mut out)
            .unwrap();
        model.commit();
        let tree = model.snapshot();
        if trees.last().is_none_or(|last| last.version != tree.version) {
            trees.push(tree);
        }
    }
    trees
}

/// Per change of the tree, as sent (each container names its children's versions, so a change sends the changed
/// nodes and the containers above them) and as a flat frame would send it (every node's id and version as runs,
/// nodes sent only when their own content changes): (median, max) bytes; and the largest whole tree and unit.
fn costs(trees: &[Snapshot]) -> [usize; 6] {
    let (mut sent, mut flat) = (Vec::new(), Vec::new());
    let mut own: BTreeMap<Id, Version> = (trees[0].nodes.values())
        .map(|u| (u.id, u.version))
        .collect();
    for pair in trees.windows(2) {
        let (old, new) = (&pair[0], &pair[1]);
        sent.push(bytes(
            new.nodes
                .values()
                .filter(|u| u.version > old.version)
                .cloned(),
        ));
        let changed: Vec<Unit> = (new.nodes.values())
            .filter(|u| old.nodes.get(&u.id).is_none_or(|o| o.body != u.body))
            .map(|u| Unit {
                versions: vec![],
                ..u.clone()
            })
            .collect();
        for unit in &changed {
            own.insert(unit.id, new.version);
        }
        let ids: Vec<Id> = new.nodes.keys().copied().collect();
        let distances: Vec<u64> = ids
            .iter()
            .map(|id| u64::from(new.version - own[id]))
            .collect();
        let mut frame = 0;
        for (at, id) in ids.iter().enumerate() {
            if at == 0 || ids[at - 1] + 1 != *id {
                frame += varint(u64::from(*id)) + 1;
            }
            if at == 0 || distances[at - 1] != distances[at] {
                frame += varint(distances[at]) + 1;
            }
        }
        flat.push(frame + bytes(changed));
    }
    let middle = |sizes: &mut Vec<usize>| {
        sizes.sort();
        [sizes[sizes.len() / 2], *sizes.last().unwrap()]
    };
    let units = trees.iter().flat_map(|tree| tree.nodes.values());
    let largest = units.map(|u| bytes([u.clone()])).max().unwrap();
    let whole = (trees.iter().map(|tree| bytes(tree.nodes.values().cloned())))
        .max()
        .unwrap();
    let [a, b] = middle(&mut sent);
    let [c, d] = middle(&mut flat);
    [a, b, c, d, whole, largest]
}

/// A large tree: 20 sessions of 10 windows of 4 panes, every pane retitled a few times (versions spread out).
fn large() -> Vec<Snapshot> {
    let mut model = Model::new();
    let mut panes = Vec::new();
    let mut sessions = Vec::new();
    for s in 0..20 {
        let mut windows = Vec::new();
        for w in 0..10 {
            let ids: Vec<Id> = (0..4)
                .map(|p| {
                    let pane = Pane {
                        title: format!("{s}.{w}.{p} ~/src"),
                        cols: 50,
                        rows: 20,
                        ..Pane::default()
                    };
                    model.create(&format!("${s}:%{}", w * 4 + p), Body::Pane(pane))
                })
                .collect();
            let leaves = ids.iter().enumerate().map(|(at, id)| Layout {
                x: at as u16 * 51,
                y: 0,
                cols: 50,
                rows: 20,
                cell: Cell::Pane(*id),
            });
            let layout = Layout {
                x: 0,
                y: 0,
                cols: 203,
                rows: 20,
                cell: Cell::Split(Axis::Columns, leaves.collect()),
            };
            let window = Window {
                name: format!("w{w}"),
                active: Some(ids[0]),
                layout: Some(layout),
                ..Window::default()
            };
            windows.push(model.create(&format!("${s}:@{w}"), Body::Window(window)));
            panes.extend(ids);
        }
        let session = Session {
            name: format!("s{s}"),
            active: Some(windows[0]),
            windows,
            ..Session::default()
        };
        sessions.push(model.create(&format!("${s}"), Body::Session(session)));
    }
    let backend = Backend {
        kind: "tmux".into(),
        label: "tmux".into(),
        sessions,
        ..Backend::default()
    };
    model.backend("tmux:server:501:4321:[1700000000, 0]", backend);
    model.commit();
    let mut trees = vec![model.snapshot()];
    let mut seed = 1u64;
    for step in 0..2000 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let pane = panes[(seed >> 33) as usize % panes.len()];
        model.set(
            pane,
            |p: &mut Pane| &mut p.title,
            format!("step {step} ~/src"),
        );
        model.commit();
        trees.push(model.snapshot());
    }
    trees
}

fn wire() {
    println!(
        "\nwire bytes, before compression       per change: as sent (median/max) | flat frame (median/max) | whole tree | largest unit"
    );
    let named = [
        "tmux-control",
        "tmux-layouts",
        "tmux-session",
        "herdr-moves",
        "herdr-agents",
    ]
    .map(|name| (name, trees(name)));
    for (name, trees) in named
        .into_iter()
        .chain([("1021 nodes, 2000 retitles", large())])
    {
        let [a, b, c, d, whole, largest] = costs(&trees);
        let nodes = trees.iter().map(|tree| tree.nodes.len()).max().unwrap();
        println!(
            "{name:<26} {:>4} trees {nodes:>5} nodes   {a:>5} / {b:>5}   | {c:>5} / {d:>5}   | {whole:>6} | {largest:>4}",
            trees.len()
        );
    }
}
