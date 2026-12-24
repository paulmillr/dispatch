use super::types::*;
use trace::{Header, Layer};
use std::io::{self, Read, Write};

pub(super) fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid mosh capture") }
pub(super) fn need<T>(value: Option<T>) -> io::Result<T> { value.ok_or_else(invalid) }

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Event(CaptureMoshEvent),
    Input(CaptureMoshInput),
    Packet(bool, CaptureMoshPacket),
    Instruction(CaptureMoshInstruction),
    Bad(CaptureMoshBad),
    Receive(CaptureMoshReceive),
    Screen(CaptureMoshScreen),
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub clock: u64,
    pub sequence: u64,
    pub body: Body,
}

pub struct Writer<W: Write>(trace::Writer<W>);
impl<W: Write> Writer<W> {
    pub fn new(output: W) -> io::Result<Self> {
        Ok(Self(trace::Writer::new(output, &Header { layer: Layer::Native, wire: 0 })?))
    }
    pub fn push(&mut self, entry: &Entry) -> io::Result<()> {
        let mut args = Vec::new();
        let op = match &entry.body {
            Body::Event(event) => { event.write(&mut args); if matches!(event, CaptureMoshEvent::Open(_)) { "link.open" } else { "engine.step" } }
            Body::Input(input) => { input.write(&mut args); "engine.input" }
            Body::Packet(incoming, packet) => { packet.write(&mut args); if *incoming { "link.in" } else { "link.out" } }
            Body::Instruction(instruction) => { instruction.write(&mut args); "mosh.instruction" }
            Body::Bad(bad) => { bad.write(&mut args); "link.bad" }
            Body::Receive(result) => { result.write(&mut args); "link.receive" }
            Body::Screen(screen) => { screen.write(&mut args); "engine.screen" }
            Body::Close => "link.close",
        };
        self.0.push(&trace::Record { section: "link/1".into(), clock: entry.clock, sequence: entry.sequence,
            op: op.into(), args, output: Vec::new(), error: None })
    }
    pub fn finish(self) -> io::Result<W> { self.0.finish() }
    pub fn invalid(self) -> io::Result<W> { self.0.invalid("mosh recorder ended before link.close") }
}

pub struct Reader<R: Read> {
    input: trace::Reader<R>,
    pub(super) args: Vec<u8>,
    next: u64,
    clock: u64,
    closed: bool,
}
impl<R: Read> Reader<R> {
    pub fn new(input: R, limit: usize) -> io::Result<Self> {
        let (input, header) = trace::Reader::new(input, limit)?;
        if header.wire != 0 { return Err(invalid()); }
        Ok(Self { input, args: Vec::new(), next: 0, clock: 0, closed: false })
    }
    pub fn next(&mut self) -> io::Result<Option<Entry>> {
        let Some(row) = self.input.next()? else {
            return if self.closed { Ok(None) } else { Err(invalid()) };
        };
        if self.closed || row.sequence != self.next || row.clock < self.clock || row.clock % 1_000_000 != 0
            || row.section != "link/1" || !row.output.is_empty() || row.error.is_some() { return Err(invalid()); }
        let body = match row.op.as_str() {
            "link.open" | "engine.step" => {
                let event = need(CaptureMoshEvent::decode(&row.args))?;
                if matches!(event, CaptureMoshEvent::Open(_)) != (row.op == "link.open") { return Err(invalid()); }
                Body::Event(event)
            }
            "engine.input" => Body::Input(need(CaptureMoshInput::decode(&row.args))?),
            "link.in" | "link.out" => Body::Packet(row.op == "link.in", need(CaptureMoshPacket::decode(&row.args))?),
            "mosh.instruction" => Body::Instruction(need(CaptureMoshInstruction::decode(&row.args))?),
            "link.bad" => Body::Bad(need(CaptureMoshBad::decode(&row.args))?),
            "link.receive" => Body::Receive(need(CaptureMoshReceive::decode(&row.args))?),
            "engine.screen" => Body::Screen(need(CaptureMoshScreen::decode(&row.args))?),
            "link.close" if row.args.is_empty() => Body::Close,
            _ => return Err(invalid()),
        };
        if (self.next == 0) != matches!(&body, Body::Event(CaptureMoshEvent::Open(_))) { return Err(invalid()); }
        self.closed = matches!(body, Body::Close);
        self.next += 1;
        self.clock = row.clock;
        self.args = row.args;
        Ok(Some(Entry { clock: row.clock, sequence: row.sequence, body }))
    }
}
