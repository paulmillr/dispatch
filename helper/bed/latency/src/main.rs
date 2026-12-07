//! Client-clock typing measurements from certified helper frontend captures. Payloads stay in the recording.
use captures::{Event, Kind, Reader};
use helper::parts::pty::Receiver;
use messages::{api::{self, Envelope}, wire::Cursor};
use codegen::json::Json;
use std::{collections::{BTreeMap, VecDeque}, fs::File, io::{self, Read, Write}};

type Point = (u64, u64); // record, relative nanoseconds

#[derive(Default)]
struct Report { available: bool, samples: Vec<Sample>, prefixes: Vec<String> }

struct Sample {
    call: u64,
    input: u64,
    key: Option<Point>,
    drawn: Option<Point>,
    observed: Option<Point>,
    confirmed: Option<Point>,
    prefix: Option<(usize, usize)>,
    seen: [usize; 2],
    epoch: u64,
}

impl Sample {
    fn observe(&mut self, prefixes: &[String], text: &str, server: bool, written: bool, point: Point) {
        if if server { self.confirmed.is_some() } else { self.drawn.is_some() } { return; }
        let Some((burst, end)) = self.prefix else { return; };
        let prefix = &prefixes[burst][..end];
        if text.matches(prefix).count() <= self.seen[usize::from(server)] { return; }
        if server {
            self.observed.get_or_insert(point);
            if written { self.confirmed.get_or_insert(point); }
        } else { self.drawn.get_or_insert(point); }
    }

    fn predicted(&self) -> Option<Point> {
        self.drawn.filter(|drawn| self.observed.is_none_or(|server| drawn.0 < server.0))
    }
}

fn unsigned(value: u64) -> Json { i64::try_from(value).map_or_else(|_| Json::Decimal(value.to_string()), Json::Number) }
fn number(value: Option<u64>) -> Json { value.map_or(Json::Null, unsigned) }
fn object(fields: Vec<(&str, Json)>) -> Json { Json::Object(fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()) }

impl Report {
    fn counts(&self) -> (usize, usize, usize, usize) {
        (self.samples.len(), self.samples.iter().filter(|s| s.drawn.is_some()).count(),
         self.samples.iter().filter(|s| s.predicted().is_some()).count(), self.samples.iter().filter(|s| s.confirmed.is_some()).count())
    }

    fn write(&self, mut out: impl Write) -> io::Result<()> {
        let samples = self.samples.iter().map(|s| {
            let ns = |point: Option<Point>| number(s.key.zip(point).map(|(key, end)| end.1 - key.1));
            object(vec![
                ("call", unsigned(s.call)), ("input_record", unsigned(s.input)),
                ("keypress_record", number(s.key.map(|p| p.0))), ("keypress_clock_ns", number(s.key.map(|p| p.1))),
                ("drawn_record", number(s.drawn.map(|p| p.0))), ("confirmed_record", number(s.confirmed.map(|p| p.0))),
                ("keypress_to_drawn_ns", ns(s.drawn)), ("keypress_to_predicted_glyph_ns", ns(s.predicted())),
                ("keypress_to_confirmed_ns", ns(s.confirmed)),
                ("status", Json::Text(if s.prefix.is_none() { "nonliteral" } else if s.key.is_none() { "keypress-unavailable" }
                    else if s.confirmed.is_some() { "confirmed" } else { "unconfirmed" }.into())),
            ])
        }).collect();
        let (inputs, drawn, predicted, confirmed) = self.counts();
        let data = object(vec![
            ("metric", Json::Text("helper_prediction".into())), ("complete", Json::Bool(true)),
            ("available", Json::Bool(self.available)), ("boundary", Json::Text("terminal-write".into())),
            ("counts", object(vec![("inputs", unsigned(inputs as u64)), ("drawn", unsigned(drawn as u64)),
                ("predicted", unsigned(predicted as u64)), ("confirmed", unsigned(confirmed as u64))])),
            ("samples", Json::List(samples)),
        ]);
        out.write_all(data.write().as_bytes())?;
        writeln!(out)
    }
}

/// The bed's text observation: wrapped rows joined, trailing blanks dropped, cursor retaining a typed space.
fn text(snapshot: &term::Snapshot) -> String {
    let d = &snapshot.frame.display;
    snapshot.buffers[usize::from(d.alt)].iter().enumerate().map(|(y, row)| {
        let mut text = String::new();
        for (x, cell) in row.line.cells.iter().enumerate() {
            if (x, y) == (usize::from(d.x), usize::from(d.y)) { text.push('\u{e000}'); }
            text.push_str(&row.line.text(*cell));
        }
        let mut text = text.trim_end_matches(' ').to_string();
        if !row.line.wrapped { text.push('\n'); }
        text
    }).collect()
}

fn invalid(why: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, why) }

fn measure(input: impl Read, limit: usize) -> io::Result<Report> {
    let mut reader = Reader::new(input, limit)?;
    let (mut kinds, mut calls) = (BTreeMap::new(), BTreeMap::new());
    let mut receiver = Receiver::default();
    let mut terminal = term::Term::new(term::Config::default());
    let mut report = Report { prefixes: vec![String::new()], ..Default::default() };
    let mut keys = VecDeque::new();
    let (mut burst, mut server) = (0, String::new());
    let (mut epoch, mut source, mut view, mut written) = (0, None, None, None);
    let (mut host_stream, mut terminal_stream) = (false, false);
    for record in 0.. {
        let Some(entry) = reader.next()? else { break; };
        if entry.error.is_some() { return Err(invalid("frontend I/O failed")); }
        match &entry.event {
            Event::Open(open) => {
                kinds.insert(entry.stream.clone(), open.kind);
                host_stream |= entry.stream == "host" && open.kind == Kind::FRAMES;
                terminal_stream |= entry.stream == "terminal" && open.kind == Kind::BYTES;
                continue;
            }
            Event::Close => { kinds.remove(&entry.stream); continue; }
            _ => {}
        }
        let point = (record, entry.clock);
        match &entry.event {
            Event::Read(bytes, _) if entry.stream == "terminal" => { keys.push_back((point, bytes.clone())); continue; }
            Event::Write(bytes, _) if entry.stream == "terminal" => {
                terminal.feed(bytes);
                // A short stdout write can end inside a synchronized render. That prefix is not a finished drawing.
                if !terminal.frame().display.modes.sync {
                    let screen = text(&terminal.snapshot());
                    for s in report.samples.iter_mut().filter(|s| s.epoch == epoch) { s.observe(&report.prefixes, &screen, false, false, point); }
                }
                continue;
            }
            _ => {}
        }
        let incoming = matches!(entry.event, Event::Read(..));
        let bytes = match &entry.event {
            Event::Read(bytes, _) | Event::Write(bytes, _) if entry.stream == "host" && kinds.get("host") == Some(&Kind::FRAMES) => bytes,
            _ => continue,
        };
        let envelope = Envelope::decode(Cursor::new(bytes).bytes().expect("Reader checked frame")).expect("Reader checked envelope");
        if !incoming {
            if let Envelope::Call(c) = &envelope && let Some(api::Command::Pty(command)) = api::Command::read(c.part, c.command, &c.params) {
                match command {
                    api::command::Pty::Open(p) => {
                        epoch += 1; source = None; written = None; calls.clear(); server.clear();
                        report.prefixes.push(String::new()); burst = report.prefixes.len() - 1;
                        view = Some((c.route, p.object));
                    }
                    api::command::Pty::Send(p) if view == Some((c.route, p.object)) => {
                        let key = keys.pop_front().filter(|(_, bytes)| bytes == &p.bytes).map(|(point, _)| point);
                        let literal = std::str::from_utf8(&p.bytes).ok().filter(|s| !s.is_empty() && !s.chars().any(char::is_control));
                        if let Some(literal) = literal { report.prefixes[burst].push_str(literal); }
                        else { report.prefixes.push(String::new()); burst = report.prefixes.len() - 1; }
                        let prefix = literal.map(|_| (burst, report.prefixes[burst].len()));
                        let seen = prefix.map_or([0, 0], |(burst, end)| {
                            let p = &report.prefixes[burst][..end];
                            [text(&terminal.snapshot()).matches(p).count(), server.matches(p).count()]
                        });
                        calls.insert(c.call, report.samples.len());
                        report.samples.push(Sample { call: c.call, input: record, key, drawn: None, observed: None,
                            confirmed: None, prefix, seen, epoch });
                        // Do not feed keys to this reconstruction: its states must remain authoritative.
                        continue;
                    }
                    api::command::Pty::Send(_) | api::command::Pty::Key(_) | api::command::Pty::Paste(_) => continue,
                    _ => {}
                }
            }
            receiver.relay(envelope, entry.clock / 1_000_000);
            continue;
        }
        let route = match &envelope { Envelope::Notify(n) => n.route, Envelope::Result(r) => r.route, _ => continue };
        for envelope in receiver.heard(route, envelope, entry.clock / 1_000_000) {
            let Envelope::Notify(n) = envelope else { continue; };
            let Some(api::Notify::Pty(api::notify::Pty::State(update))) = api::Notify::read(n.part, n.notify, &n.data) else { continue; };
            if view != Some((n.route, update.object)) { continue; }
            let Some(state) = update.state else { epoch += 1; continue; };
            let mut snapshot = term::Term::new(term::Config { cols: state.cols, rows: state.rows, ..Default::default() }).snapshot();
            let d = &mut snapshot.frame.display;
            d.alt = state.flags.alt;
            if let Some(cursor) = state.cursor { (d.x, d.y) = (cursor.x, cursor.y); }
            if state.lines.len() != usize::from(state.rows) { return Err(invalid("incomplete authoritative screen")); }
            for (row, line) in snapshot.buffers[usize::from(d.alt)].iter_mut().zip(&state.lines) {
                row.line = term::frames::reading(line).ok_or_else(|| invalid("authoritative row does not decode"))?;
            }
            terminal.resize(state.cols, state.rows);
            server = text(&snapshot);
            let checkpoint = state.prediction.as_ref().is_some_and(|p| p.written.is_some());
            if let Some(meta) = state.prediction {
                if source.is_some_and(|old| old != meta.source) {
                    epoch += 1; written = None; calls.clear();
                    report.prefixes.push(String::new()); burst = report.prefixes.len() - 1;
                }
                source = Some(meta.source);
                if let Some(index) = meta.written.and_then(|call| calls.get(&call)).copied() { written = Some(written.map_or(index, |old: usize| old.max(index))); }
            }
            for (index, s) in report.samples.iter_mut().enumerate().filter(|(_, s)| s.epoch == epoch) {
                s.observe(&report.prefixes, &server, true, checkpoint && written.is_some_and(|last| index <= last), point);
            }
        }
    }
    if !kinds.is_empty() { return Err(invalid("frontend capture has unclosed streams")); }
    report.available = host_stream && terminal_stream;
    Ok(report)
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next().ok_or_else(|| invalid("usage: dispatch-protocol-bed-latency [--inspect] FILE [expanded-limit-bytes]"))?;
    let inspect = first == "--inspect";
    let path = if inspect { args.next().ok_or_else(|| invalid("missing capture"))? } else { first };
    let limit = args.next().map(|s| s.to_str().and_then(|s| s.parse().ok()).ok_or_else(|| invalid("invalid expanded limit"))).transpose()?.unwrap_or(64 << 20);
    if args.next().is_some() { return Err(invalid("too many arguments")); }
    let mut out = io::BufWriter::new(io::stdout().lock());
    if inspect { captures::inspect(File::open(path)?, limit, &mut out)?; }
    else { measure(File::open(path)?, limit)?.write(&mut out)?; }
    out.flush()
}
