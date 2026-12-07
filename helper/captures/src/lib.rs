//! Captures (spec "Parts", captures/replays): N streams of what one process read and wrote, in Dispatch's trace
//! container (helper core `system/capture/trace.rs`, as the old corpus uses it, so old recordings read as before).
//! A stream is one thing the process had open: the surface's frames (each read or write is one whole frame as
//! helper/protocol/messages encodes it: the app's calls, cancels and values in, replies and ends out), bytes (a pty, a pipe, a
//! file), datagrams (each read or write is one datagram, with its other end) or the old engine's calls (helper/
//! core `calls`: each write one call as it was made, each read one answer or event as it was taken, one plain value of
//! core's wire grammar each) or a part's own records (the helper's tape: what its links and files did, each an
//! operation, its arguments and what came back, core's plain values; the system's answer, never the program's guess).
//! Nothing else is recorded: no protocol version or hash (the header's wire version is 0), no capture-only message
//! types besides the three below.
//!
//! A record: section = its stream, clock = nanoseconds since the capture started, op = open, read, write, record or
//! close, args = the operation's body (`Open`, a datagram's `Peer`, a record's operation and arguments; empty
//! otherwise), output = the bytes read or written (a record's answer), error = the protocol's `ErrorCode` when the
//! operation failed (the same number on every system; a failed record's answer is core's error object).
#[cfg(feature = "mosh")]
pub mod mosh;
mod inspect;
pub mod records;
#[cfg(feature = "reader")]
mod latency;
#[cfg(feature = "reader")]
pub use latency::latency;
pub use inspect::{inspect, label, name};
#[cfg(feature = "reader")]
pub use inspect::tools;
pub use trace::Unfinished;
mod mask;
pub use mask::{public_value, public_envelope};
use mask::schema::Walks;


pub use trace;
use trace::{Header, Layer};
use messages::{ErrorCode, api::{self, Envelope, Outcome}, wire::{self, Cursor}};
use std::{collections::{BTreeMap, VecDeque}, io::{self, Read, Write}};

/// A private live capture, locked until its writer finishes and drops the file.
/// Collectors use the shared lock to wait for the actual footer and compressor close.
pub fn file(path: &std::path::Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::File::options().write(true).create_new(true).mode(0o600).open(path)?;
    file.try_lock().map_err(io::Error::other)?;
    Ok(file)
}

/// `file` under `path`'s name, or the first free `<stem>-<n>` beside it: a record named by its process id (frontend-PID,
/// link-NAME-N, ...) is not unique, as an exec keeps the id while another image records (a login's passthrough runs
/// the helper's `exec` in its own process).
pub fn fresh(path: &std::path::Path) -> io::Result<std::fs::File> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy().into_owned();
    let (stem, extension) = name.split_once('.').unwrap_or((&name, ""));
    let names = std::iter::once(name.clone()).chain((1..).map(|n| format!("{stem}-{n}.{extension}")));
    for name in names {
        match file(&path.with_file_name(name)) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            result => return result,
        }
    }
    unreachable!("the names never end")
}

/// How much a capture's streams may expand to when read: what the recorder may write (helper core capture.rs, its
/// default DISPATCH_CAPTURE_LIMIT budget). A reader taking less refuses a recording its own recorder wrote.
pub const LIMIT: usize = 4 << 30;

/// What a stream carries (to be the protocol enum `capture_kind`, one byte).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Kind(pub u8);

impl Kind {
    pub const FRAMES: Kind = Kind(0);
    pub const BYTES: Kind = Kind(1);
    pub const DATAGRAMS: Kind = Kind(2);
    pub const ENGINE: Kind = Kind(3);
    pub const RECORDS: Kind = Kind(4);
}

/// A stream's start (to be the protocol message `capture_open`): what it carries, and what the system called it (a
/// path, a command line, an address), as its raw bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Open {
    pub kind: Kind,
    pub name: Vec<u8>,
    /// The recording process, when known; absent in older captures.
    pub pid: Option<u32>,
}

/// A datagram's other end (to be the protocol message `capture_peer`): its address as the system gave it, and the IP
/// traffic class byte it carried (ECN in the low two bits).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peer {
    pub address: String,
    pub tos: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Open(Open),
    /// The bytes read or written: one frame on a frames stream, one datagram (with its peer) on a datagrams stream.
    Read(Vec<u8>, Option<Peer>),
    Write(Vec<u8>, Option<Peer>),
    /// On a records stream: an operation's name and arguments, and what came back.
    Record(String, Vec<u8>, Vec<u8>),
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub stream: String,
    pub clock: u64,
    pub event: Event,
    pub error: Option<ErrorCode>,
}

/// A recorded whole value with its secret markers retained after the reader advances. Clocks may change during a
/// network replay; public values, shape, direction, stream and errors still compare exactly. A frame compares as the
/// values it holds (`canonical`); one with secret markers, and every other stream's bytes, compare byte for byte.
#[derive(Clone)]
pub struct Expected {
    pub record: u64,
    pub entry: Entry,
    mask: Option<mask::Plan>,
    /// On a frames stream: Some, holding a result's command (its call's, recorded before it on the stream).
    frame: Option<Option<(u16, u16)>>,
}

impl Expected {
    pub fn matches(&self, actual: &Entry) -> bool {
        if actual.stream != self.entry.stream || actual.error != self.entry.error { return false }
        let mut event = actual.event.clone();
        if let Some(plan) = &self.mask {
            let (Event::Read(bytes,_) | Event::Write(bytes,_)) = &mut event else { return false };
            let Some(masked) = plan.apply(bytes) else { return false };
            *bytes = masked;
            return event == self.entry.event;
        }
        event == self.entry.event || self.frame.is_some_and(|command| match (&event, &self.entry.event) {
            (Event::Read(a, None), Event::Read(b, None)) | (Event::Write(a, None), Event::Write(b, None)) =>
                within(b, a, command).and_then(|a| canonical(&a, command)).is_some_and(|a| canonical(b, command) == Some(a)),
            _ => false,
        })
    }
}

impl Expected {
    /// Whether `actual` is this whole state of its object as captures compare states, where only the newest matters
    /// (spec mosh.md:128-130: an update may be skipped): as `matches`, but for its `version`, which orders the states
    /// of its own stream and nothing else. Any other frame: `matches`.
    /// Whether `actual` is byte for byte what was recorded (no secret was masked out of it): it matches, at no cost.
    pub fn identical(&self, actual: &Entry) -> bool {
        self.mask.is_none() && actual.stream == self.entry.stream && actual.error == self.entry.error && actual.event == self.entry.event
    }

    pub fn converges(&self, actual: &Entry) -> bool {
        let (Event::Write(recorded, None), Event::Write(live, None)) = (&self.entry.event, &actual.event) else { return self.matches(actual) };
        if self.mask.is_some() || actual.stream != self.entry.stream || actual.error != self.entry.error { return self.matches(actual) }
        let (Some(recorded), Some(live)) = (unversioned(recorded), unversioned(live)) else { return self.matches(actual) };
        Expected { entry: Entry { event: Event::Write(recorded, None), ..self.entry.clone() }, ..self.clone() }
            .matches(&Entry { event: Event::Write(live, None), ..actual.clone() })
    }
}

/// One stream of a reactor's peer link (spec mosh.md:24-25: order only within a stream): a call's result; an object's
/// whole state (`Notify::state`); an object's other notifications of one kind (its payload's `object`, if any); the
/// calls of one command the helper makes; anything else by its kind.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stream {
    Result { route: u64, call: u64 },
    State { route: u64, part: u16, notify: u16, object: Vec<u8> },
    Notify { route: u64, part: u16, notify: u16, object: Option<Vec<u8>> },
    Call { route: u64, part: u16, command: u16 },
    Other(String),
}

impl Stream {
    /// The stream of one whole frame (its size, then the envelope); None when it is not one.
    pub fn of(frame: &[u8]) -> Option<Self> {
        let mut c = Cursor::new(frame);
        let size = usize::try_from(c.varint()?).ok()?;
        let envelope = Envelope::decode(c.take(size)?)?;
        if c.more() { return None }
        Some(Self::from(&envelope))
    }

    /// Whether the stream is an object's whole state: only its newest value matters.
    pub fn state(&self) -> bool { matches!(self, Self::State { .. }) }
}

/// The stream of one envelope.
impl From<&Envelope> for Stream {
    fn from(envelope: &Envelope) -> Self {
        match envelope {
            Envelope::Result(result) => Self::Result { route: result.route, call: result.call },
            Envelope::Notify(note) => match api::Notify::state(note.part, note.notify, &note.data) {
                Some(object) => Self::State { route: note.route, part: note.part, notify: note.notify, object },
                None => Self::Notify { route: note.route, part: note.part, notify: note.notify,
                    object: api::SCHEMA.notify((note.part, note.notify)).and_then(|form| object(form, &note.data)) },
            },
            Envelope::Call(call) => Self::Call { route: call.route, part: call.part, command: call.command },
            other => Self::Other(label(other)),
        }
    }
}

/// The payload's own `object` field (its first field of that scalar), as encoded.
fn object(form: messages::schema::Form, data: &[u8]) -> Option<Vec<u8>> {
    let (mut depth, mut found) = (0, None);
    api::SCHEMA.visit(form, data, &mut |visit| match visit {
        messages::schema::Visit::Enter { scalar, bytes, .. } => {
            depth += 1;
            if depth == 2 && found.is_none() && scalar == "object" { found = Some(bytes.to_vec()) }
        }
        messages::schema::Visit::Leave => depth -= 1,
    })?;
    found
}

/// A whole state's frame with its `version` written as zero; None for any other frame.
fn unversioned(frame: &[u8]) -> Option<Vec<u8>> {
    let mut c = Cursor::new(frame);
    let size = usize::try_from(c.varint()?).ok()?;
    let mut envelope = Envelope::decode(c.take(size)?)?;
    if c.more() { return None }
    let Envelope::Notify(note) = &mut envelope else { return None };
    api::Notify::state(note.part, note.notify, &note.data)?;
    note.data = match api::Notify::read(note.part, note.notify, &note.data)? {
        api::Notify::Mux(api::notify::Mux::Tree(value)) => api::MuxTreeState { version: 0, ..value }.encoded(),
        api::Notify::Mux(api::notify::Mux::Backends(value)) => api::MuxBackendsState { version: 0, ..value }.encoded(),
        api::Notify::Pty(api::notify::Pty::State(value)) => api::PtyUpdate { version: 0, ..value }.encoded(),
        _ => return None,
    };
    let mut out = Vec::new();
    wire::sized(&mut out, |out| envelope.write(out));
    Some(out)
}

include!(concat!(env!("OUT_DIR"), "/results.rs"));

fn written<C: api::Call>(bytes: &[u8]) -> Option<Vec<u8>> {
    let value = C::read_result(bytes)?;
    let mut out = Vec::new();
    C::write_result(&value, &mut out);
    Some(out)
}

/// One whole frame's envelope, its payload (a call's params, a result's value, a notification's data) as this
/// version's definitions write the value they read from it: a value recorded before a definition gained a field reads
/// with that field's default ("behave as before", spec), so an old capture compares equal to the same value written
/// now and never needs re-recording for an appended field. A payload this version does not read stays as recorded.
/// Its clock fields hold zero, their presence kept: a clock compares by its presence only (spec: time is relative to
/// protocol start, never state).
fn canonical(bytes: &[u8], command: Option<(u16, u16)>) -> Option<Vec<u8>> {
    let mut c = Cursor::new(bytes);
    let size = usize::try_from(c.varint()?).ok()?;
    let mut envelope = Envelope::decode(c.take(size)?)?;
    if c.more() { return None }
    let schema = &api::SCHEMA;
    match &mut envelope {
        Envelope::Call(call) => if let Some(value) = api::Command::read(call.part, call.command, &call.params) {
            call.params = schema.unclocked(schema.command((call.part, call.command)).map(|e| e.2), value.encoded())
        },
        Envelope::Notify(note) => if let Some(value) = api::Notify::read(note.part, note.notify, &note.data) {
            note.data = schema.unclocked(schema.notify((note.part, note.notify)), value.encoded())
        },
        Envelope::Result(reply) => if let (Outcome::Ok(value), Some(id)) = (&mut reply.outcome, command)
            && let Some(canonical) = result(id).and_then(|write| write(value)) { *value = schema.unclocked(schema.command(id).and_then(|e| e.3), canonical) },
        _ => {}
    }
    let mut out = Vec::new();
    wire::sized(&mut out, |out| envelope.write(out));
    Some(out)
}

/// The `actual` frame with only the fields its `recorded` counterpart's payload has (`Schema::within`): a field a
/// definition gained since the recording is not compared. As it is when the two are not the same kind of envelope.
fn within(recorded: &[u8], actual: &[u8], command: Option<(u16, u16)>) -> Option<Vec<u8>> {
    let read = |bytes: &[u8]| { let mut c = Cursor::new(bytes); let size = usize::try_from(c.varint()?).ok()?; let envelope = Envelope::decode(c.take(size)?)?; (!c.more()).then_some(envelope) };
    let (recorded, mut envelope) = (read(recorded)?, read(actual)?);
    let schema = &api::SCHEMA;
    match (&recorded, &mut envelope) {
        (Envelope::Call(r), Envelope::Call(a)) if (r.part, r.command) == (a.part, a.command) =>
            a.params = schema.within(schema.command((a.part, a.command)).map(|e| e.2), &r.params, &a.params)?,
        (Envelope::Notify(r), Envelope::Notify(a)) if (r.part, r.notify) == (a.part, a.notify) =>
            a.data = schema.within(schema.notify((a.part, a.notify)), &r.data, &a.data)?,
        (Envelope::Result(r), Envelope::Result(a)) => if let (Outcome::Ok(r), Outcome::Ok(a), Some(id)) = (&r.outcome, &mut a.outcome, command) {
            *a = schema.within(schema.command(id).and_then(|e| e.3), r, a)?;
        },
        _ => {}
    }
    let mut out = Vec::new();
    wire::sized(&mut out, |out| envelope.write(out));
    Some(out)
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("invalid capture: {why}"))
}

/// `bytes` as whole surface envelopes (each its size, then `messages::api::Envelope`), or None when they are not.
pub fn frames(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut c = Cursor::new(bytes);
    let mut found = Vec::new();
    for _ in 0.. {
        if !c.more() {
            break;
        }
        let at = bytes.len() - c.left();
        let size = usize::try_from(c.varint()?).ok()?;
        Envelope::decode(c.take(size)?)?;
        found.push(&bytes[at..bytes.len() - c.left()]);
    }
    Some(found)
}

/// Run an observation without changing the observed program. A failed writer is dropped without certification;
/// callers retain only Some, so later observations cannot reuse a partial or privacy-refused recording.
pub fn record<T>(operation: impl FnOnce() -> io::Result<T>) -> Option<T> {
    match operation() {
        Ok(value) => Some(value),
        Err(error) => { let _=writeln!(io::stderr().lock(),"capture invalid: {error}"); None }
    }
}

pub struct Writer<W: Write> {
    trace: trace::Writer<W>,
    next: u64,
    mask: mask::Recorder,
}

impl<W: Write> Writer<W> {
    pub fn new(output: W) -> io::Result<Self> {
        Ok(Self { trace: trace::Writer::new(output, &Header { layer: Layer::Native, wire: 0 })?, next: 0, mask: mask::Recorder::default() })
    }

    pub fn push(&mut self, entry: &Entry) -> io::Result<()> {
        self.mask.check()?;
        let (mut args, mut output) = (Vec::new(), Vec::new());
        let op = match &entry.event {
            Event::Open(open) => {
                self.mask.open(&entry.stream,open.kind);
                args.push(open.kind.0);
                wire::bytes(&mut args, &open.name);
                wire::Put::put(&open.pid, &mut args);
                "open"
            }
            Event::Read(bytes, peer) | Event::Write(bytes, peer) => {
                if let Some(peer) = peer {
                    wire::text(&mut args, &peer.address);
                    args.push(peer.tos);
                }
                if self.mask.frames(&entry.stream) {
                    (args,output) = self.mask.frame(&entry.stream,matches!(entry.event,Event::Read(..)),bytes)?;
                } else { output.clone_from(bytes); }
                match (matches!(entry.event,Event::Read(..)),self.mask.frames(&entry.stream) && !args.is_empty()) {
                    (true,false)=>"read",(false,false)=>"write",(true,true)=>"read.masked",(false,true)=>"write.masked",
                }
            }
            Event::Record(op, record, answer) => {
                // What a replay or a privacy review could not read back is refused now, where it is written.
                records::validate(&entry.stream, op, record, answer, entry.error.is_some())?;
                wire::text(&mut args, op);
                wire::bytes(&mut args, record);
                output.clone_from(answer);
                "record"
            }
            Event::Close => { self.mask.close(&entry.stream); "close" },
        };
        let error = entry.error.map(|code| i32::from(code.0));
        self.trace.push(&trace::Record { section: entry.stream.clone(), clock: entry.clock, op: op.into(), args, sequence: self.next, output, error })?;
        self.next += 1;
        Ok(())
    }

    /// A run of whole frames read (`read`) or written on `stream`: one record each.
    pub fn frames(&mut self, stream: &str, clock: u64, read: bool, bytes: &[u8]) -> io::Result<()> {
        for frame in frames(bytes).ok_or_else(|| invalid("not whole frames"))? {
            let event = if read { Event::Read(frame.to_vec(), None) } else { Event::Write(frame.to_vec(), None) };
            self.push(&Entry { stream: stream.into(), clock, event, error: None })?;
        }
        Ok(())
    }

    /// Mark a failed observation explicitly; a prior checkpoint cannot certify it.
    pub fn invalid(self, reason: &str) -> io::Result<W> { self.trace.invalid(reason) }

    pub fn finish(self) -> io::Result<W> {
        self.mask.check()?;
        self.trace.finish()
    }
}

/// Reads a capture, checking each record against its stream: opened once before use, closed at most once; a
/// frames stream's reads and writes one whole frame each, a datagrams stream's each with its peer.
pub struct Reader<R: Read> {
    trace: trace::Reader<R>,
    next: u64,
    clock: u64,
    open: BTreeMap<String, Kind>,
    mask: Option<mask::Plan>,
    extra: Vec<u8>,
    /// Each frames stream's calls by direction (read: the recorder was called), route and number: their command.
    calls: BTreeMap<(String, bool, u64, u64), (u16, u16)>,
}

impl<R: Read> Reader<R> {
    /// `limit` bounds the expanded capture. An old capture (a helper wire version in its header) is refused: the old
    /// corpus reads with its own parser (helper/bin `replays`).
    pub fn new(input: R, limit: usize) -> io::Result<Self> {
        let (trace, header) = trace::Reader::new(input, limit)?;
        if header.wire != 0 {
            return Err(invalid("an old capture"));
        }
        Ok(Self { trace, next: 0, clock: 0, open: BTreeMap::new(), mask: None, extra: Vec::new(), calls: BTreeMap::new() })
    }

    /// Number of values replaced by secret markers in the last record. No original lengths are recorded.
    pub fn masked(&self) -> usize { self.mask.as_ref().map_or(0,mask::Plan::count) }

    pub fn expected(&mut self) -> io::Result<Option<Expected>> {
        let record = self.next;
        let Some(entry) = self.next()? else { return Ok(None) };
        let frame = (self.open.get(&entry.stream) == Some(&Kind::FRAMES)).then(|| self.command(&entry));
        Ok(Some(Expected { record, entry, mask: self.mask.clone(), frame }))
    }

    /// A frame's call is remembered; a result gets its call's command (the other direction, same route and number).
    fn command(&mut self, entry: &Entry) -> Option<(u16, u16)> {
        let (Event::Read(bytes, _) | Event::Write(bytes, _)) = &entry.event else { return None };
        let read = matches!(entry.event, Event::Read(..));
        let mut c = Cursor::new(bytes);
        let size = usize::try_from(c.varint()?).ok()?;
        match Envelope::decode(c.take(size)?)? {
            Envelope::Call(call) => { self.calls.insert((entry.stream.clone(), read, call.route, call.call), (call.part, call.command)); None }
            Envelope::Result(reply) => self.calls.get(&(entry.stream.clone(), !read, reply.route, reply.call)).copied(),
            _ => None,
        }
    }

    /// Newer operation arguments not represented by Entry, from the last record. Empty after end of capture.
    pub fn extra(&self) -> &[u8] { &self.extra }

    pub fn next(&mut self) -> io::Result<Option<Entry>> {
        self.read(None)
    }

    /// The old app link reader interprets only its selected stream, retaining global order and record numbers.
    pub(crate) fn read(&mut self, stream: Option<&str>) -> io::Result<Option<Entry>> {
        self.mask = None;
        self.extra.clear();
        for _ in 0.. {
            let Some(r) = self.trace.next()? else { return Ok(None) };
            if r.sequence != self.next || r.clock < self.clock {
                return Err(invalid("records out of order"));
            }
            if stream.is_some_and(|name| r.section != name) {
                (self.next, self.clock) = (self.next + 1, r.clock);
                continue;
            }
            let kind = self.open.get(&r.section).copied();
            // A body's newer fields remain available to readers even though Entry cannot represent them.
            let mut c = Cursor::new(&r.args);
            let event = match (r.op.as_str(), kind) {
                ("open", None) if r.output.is_empty() => {
                    let kind = Kind(c.byte().ok_or_else(|| invalid("open"))?);
                    let name = c.bytes().ok_or_else(|| invalid("open"))?.to_vec();
                    let pid = if c.more() { <Option<u32> as wire::Element>::element(&mut c).ok_or_else(|| invalid("open pid"))? } else { None };
                    self.open.insert(r.section.clone(), kind);
                    Event::Open(Open { kind, name, pid })
                }
                ("record", Some(Kind::RECORDS)) => {
                    let op = c.text().ok_or_else(|| invalid("record"))?.to_string();
                    Event::Record(op, c.bytes().ok_or_else(|| invalid("record"))?.to_vec(), r.output)
                }
                (op @ ("read" | "write" | "read.masked" | "write.masked"), Some(kind)) if kind != Kind::RECORDS => {
                    let peer = match kind {
                        Kind::DATAGRAMS => Some(Peer { address: c.text().ok_or_else(|| invalid("peer"))?.into(), tos: c.byte().ok_or_else(|| invalid("peer"))? }),
                        _ => None,
                    };
                    if kind == Kind::FRAMES && frames(&r.output).is_none_or(|f| f.len() != 1) {
                        return Err(invalid("a frames record that is not one whole frame"));
                    }
                    if kind == Kind::ENGINE {
                        return Err(invalid("legacy engine values are not current protocol records"));
                    }
                    let masked = op.ends_with(".masked");
                    if masked && kind != Kind::FRAMES { return Err(invalid("secret markers on a non-frame stream")); }
                    if kind == Kind::FRAMES && masked {
                        let plan = mask::Plan::decode(c.rest()).ok_or_else(||invalid("secret markers"))?;
                        if plan.count() == 0 || plan.apply(&r.output).as_deref() != Some(r.output.as_slice()) {
                            return Err(invalid("secret markers are not canonical"));
                        }
                        self.mask = Some(plan);
                    } else if kind == Kind::FRAMES && c.more() {
                        return Err(invalid("secret markers need a masked operation"));
                    }
                    if op.starts_with("read") { Event::Read(r.output, peer) } else { Event::Write(r.output, peer) }
                }
                ("close", Some(_)) if r.output.is_empty() => {
                    self.open.remove(&r.section);
                    Event::Close
                }
                _ => return Err(invalid(&format!("{} on {} {}", r.op, if kind.is_some() { "open" } else { "unopened" }, r.section))),
            };
            self.extra.extend_from_slice(c.rest());
            let error = r.error.map(|code| u16::try_from(code).map(ErrorCode).map_err(|_| invalid("error code"))).transpose()?;
            (self.next, self.clock) = (self.next + 1, r.clock);
            return Ok(Some(Entry { stream: r.section, clock: r.clock, event, error }));
        }
        unreachable!()
    }
}

/// What a replay drives in the recorder's place (a helper's surface, a client): each recorded event that came to it
/// (an open, a read, a close), or None when only time passed (to a recorded write's clock); what it writes goes to
/// `out` (its writes' clocks are not compared).
pub trait Side {
    fn step(&mut self, clock: u64, event: Option<&Entry>, out: &mut Vec<Entry>) -> io::Result<()>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub records: u64,
    pub writes: u64,
}

/// Replays a capture on `side`: every recorded event but the writes goes to it in recorded order, and each recorded
/// write must be the next one it wrote on that stream (event and error); streams are ordered among themselves only
/// by when the side was stepped. Ends with an error naming the first record that differs, or the writes left over.
pub fn replay<R: Read>(input: R, limit: usize, side: &mut impl Side) -> io::Result<Report> {
    let mut reader = Reader::new(input, limit)?;
    let (mut report, mut out, mut written) = (Report::default(), Vec::new(), BTreeMap::<String, VecDeque<Entry>>::new());
    for _ in 0.. {
        let Some(expected) = reader.expected()? else { break };
        let entry = &expected.entry;
        let write = matches!(entry.event, Event::Write(..));
        side.step(entry.clock, (!write).then_some(entry), &mut out)?;
        out.drain(..).for_each(|e| written.entry(e.stream.clone()).or_default().push_back(e));
        if write {
            let got = written.get_mut(&entry.stream).and_then(VecDeque::pop_front);
            if !got.as_ref().is_some_and(|got| expected.matches(got)) {
                let detail = if reader.open.get(&entry.stream) == Some(&Kind::FRAMES) { "envelope".into() } else { format!("{got:?}") };
                return Err(invalid(&format!("replay differs at record {} on {}: wrote {detail}", report.records, entry.stream)));
            }
            report.writes += 1;
        }
        report.records += 1;
    }
    match written.into_iter().find(|(_, left)| !left.is_empty()) {
        Some((stream, left)) => Err(invalid(&format!("replay wrote {} more on {stream}", left.len()))),
        None => Ok(report),
    }
}

#[cfg(all(test, feature = "reader"))]
#[path = "lib.test.rs"]
mod tests;

#[cfg(test)]
#[path = "privacy.test.rs"]
mod privacy_tests;

#[cfg(all(test, feature = "reader"))]
#[path = "reader.test.rs"]
mod reader_tests;

#[cfg(all(test, feature = "mosh"))]
#[path = "mosh.test.rs"]
mod mosh_tests;


#[cfg(test)]
mod test_capture {
    use crate as captures;
    include!("../tests/support.rs");
}
