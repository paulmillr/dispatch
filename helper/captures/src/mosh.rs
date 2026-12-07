//! Mosh client captures: generated plain structures, actual engine operations, and pure recorded-clock replay.
pub mod types {
    pub use messages::{CaptureMoshConfig, CaptureMoshMessage, CaptureMoshScreen, CaptureMoshEvent,
        CaptureMoshEventOpen, CaptureMoshEventLocal, CaptureMoshEventReceive, CaptureMoshEventPoll,
        CaptureMoshPacket, CaptureMoshInstruction, CaptureMoshInput, CaptureMoshInputKeys,
        CaptureMoshInputResize, CaptureMoshBad, CaptureMoshReceive};
}
mod record;
mod replay;
pub use record::{Body, Entry, Reader, Writer};
pub use replay::{Report, inspect, replay};

use record::invalid;
use types::*;
use ssp::{aes::Aes128, datagram, fragment::{Assembler, Fragment}, mosh::{self, Input, Key, Screen, Terminal},
    ocb::Ocb, sync::{self, State, observe::{Action, Event}}, transport::Role, zlib};
use std::{cell::RefCell, io::{self, Write}, rc::Rc};

struct Inner<W: Write> {
    writer: Option<Writer<W>>,
    next: u64,
    clock: u64,
    error: Option<io::Error>,
    local: Option<Input>,
    cipher: Ocb<Aes128>,
    chains: [[Assembler; 2]; 2],
}

impl<W: Write> Inner<W> {
    fn check(&self) -> io::Result<()> {
        match &self.error { Some(e) => Err(io::Error::new(e.kind(), e.to_string())), None => Ok(()) }
    }
    fn push(&mut self, now: u64, body: Body) -> io::Result<()> {
        let result = (|| {
            self.check()?;
            let clock = now.checked_mul(1_000_000).ok_or_else(invalid)?;
            if clock < self.clock { return Err(invalid()); }
            self.writer.as_mut().ok_or_else(invalid)?.push(&Entry { clock, sequence: self.next, body })?;
            self.next = self.next.checked_add(1).ok_or_else(invalid)?;
            self.clock = clock;
            Ok(())
        })();
        if let Err(error) = &result {
            if self.error.is_none() { self.error = Some(io::Error::new(error.kind(), error.to_string())); }
        }
        result
    }
}
impl<W: Write> Drop for Inner<W> {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.take() { let _ = writer.invalid(); }
    }
}

pub struct Recorder<W: Write>(Rc<RefCell<Inner<W>>>);
impl<W: Write> Clone for Recorder<W> {
    fn clone(&self) -> Self { Self(self.0.clone()) }
}

pub(super) fn snapshot<S: Screen>(screen: &S, echo: u64) -> CaptureMoshScreen {
    let (cols, rows) = screen.size();
    let mut host = Vec::new();
    screen.draw(None, &mut host);
    CaptureMoshScreen { cols, rows, echo, host }
}

impl<W: Write> Recorder<W> {
    pub fn new(output: W, key: &Key) -> io::Result<Self> {
        let cipher = Ocb::new(Aes128::new(&key.0).map_err(|_| io::Error::other("no AES instructions"))?, 16);
        Ok(Self(Rc::new(RefCell::new(Inner { writer: Some(Writer::new(output)?), next: 0, clock: 0,
            error: None, local: None, cipher, chains: std::array::from_fn(|_| std::array::from_fn(|_| Assembler::new(mosh::TRANSPORT.slots, mosh::TRANSPORT.message))) }))))
    }
    pub fn check(&self) -> io::Result<()> { self.0.borrow().check() }
    pub fn observe<S: Screen>(&self, event: Event<'_, Input, Terminal<S>>) {
        let mut inner = self.0.borrow_mut();
        let body = match event.action {
            Action::Open { config, local, remote } => {
                assert!(inner.local.is_none(), "mosh recorder received a second Open");
                inner.local = Some(local.clone());
                let c = config;
                let config = CaptureMoshConfig { interval_min: c.interval.0, interval_max: c.interval.1, collect: c.collect, ack: c.ack,
                    heartbeat: c.heartbeat, active: c.active, slack: c.slack, near: c.near.0 as u64, near_slack: c.near.1 as u64,
                    sent: c.sent.0 as u64, sent_drop: c.sent.1 as u64, held: c.held.0 as u64, held_time: c.held.1,
                    shutdown: c.shutdown.0, shutdown_time: c.shutdown.1 };
                CaptureMoshEvent::Open(CaptureMoshEventOpen { config, screen: snapshot(&remote.screen, remote.echo) })
            }
            Action::Local(local) => {
                let mut diff = Vec::new();
                local.diff(inner.local.as_ref().expect("mosh recorder Local before Open"), &mut diff);
                inner.local = Some(local.clone());
                CaptureMoshEvent::Local(CaptureMoshEventLocal { diff })
            }
            Action::Receive { message, result } => CaptureMoshEvent::Receive(CaptureMoshEventReceive {
                message: self::message(message), changed: result.ok().flatten(), invalid: result.is_err() }),
            Action::Poll { srtt, rto, message } => CaptureMoshEvent::Poll(CaptureMoshEventPoll {
                srtt, rto, message: message.map(self::message) }),
            Action::Wake => CaptureMoshEvent::Wake,
            Action::Shutdown => CaptureMoshEvent::Shutdown,
        };
        let _ = inner.push(event.now, Body::Event(body));
    }
    pub fn keys(&self, now: u64, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().push(now, Body::Input(CaptureMoshInput::Keys(CaptureMoshInputKeys { bytes: bytes.to_vec() })))
    }
    pub fn resize(&self, now: u64, cols: u16, rows: u16) -> io::Result<()> {
        self.0.borrow_mut().push(now, Body::Input(CaptureMoshInput::Resize(CaptureMoshInputResize { cols, rows })))
    }
    pub fn screen<S: Screen>(&self, now: u64, screen: &S, echo: u64) -> io::Result<()> {
        self.0.borrow_mut().push(now, Body::Screen(snapshot(screen, echo)))
    }
    pub fn received(&self, now: u64, result: Result<bool, mosh::Drop>) -> io::Result<()> {
        self.0.borrow_mut().push(now, Body::Receive(CaptureMoshReceive { accepted: result.is_ok(),
            changed: result == Ok(true), error: result.err().map(|e| format!("{e:?}")) }))
    }
    pub fn packet(&self, now: u64, incoming: bool, bytes: &[u8]) -> io::Result<()> {
        let mut inner = self.0.borrow_mut();
        inner.check()?;
        let mut plain = Vec::new();
        let Ok(d) = datagram::decode(&inner.cipher, mosh::TRANSPORT.stamp, bytes, &mut plain) else {
            return inner.push(now, Body::Bad(CaptureMoshBad { length: bytes.len() as u64 }));
        };
        let sender = u8::from(d.from == Role::Server);
        let mut packet = CaptureMoshPacket { sender, sequence: d.seq, timestamp: d.stamp, reply: d.reply, ..Default::default() };
        let mut instruction = None;
        match Fragment::decode(d.payload) {
            None => packet.error = Some("fragment".into()),
            Some(fragment) => {
                (packet.fragment, packet.index, packet.last, packet.length) =
                    (fragment.id, fragment.index, fragment.last, fragment.data.len() as u64);
                match inner.chains[usize::from(incoming)][usize::from(sender)].add(fragment) {
                    Err(_) => packet.error = Some("inconsistent".into()),
                    Ok(None) => {}
                    Ok(Some(data)) => {
                        let mut plain = Vec::new();
                        match zlib::inflate(&data, mosh::MESSAGE, &mut plain) {
                            Err(_) => packet.error = Some("inflate".into()),
                            Ok(()) => match mosh::message::decode(&plain) {
                                Err(_) => packet.error = Some("message".into()),
                                Ok((message, chaff)) => instruction = Some(CaptureMoshInstruction {
                                    incoming, sender, id: packet.fragment, message: self::message(&message), chaff: chaff.len() as u64 }),
                            }
                        }
                    }
                }
            }
        }
        inner.push(now, Body::Packet(incoming, packet))?;
        if let Some(instruction) = instruction { inner.push(now, Body::Instruction(instruction))?; }
        Ok(())
    }
    pub fn finish(&self, now: u64) -> io::Result<W> {
        let mut inner = self.0.borrow_mut();
        inner.push(now, Body::Close)?;
        inner.writer.take().ok_or_else(invalid)?.finish()
    }
}

impl Recorder<std::fs::File> {
    pub fn from_env(key: &Key) -> io::Result<Option<Self>> {
        let Some(directory) = std::env::var_os("DISPATCH_PROTOCOL_CAPTURE") else { return Ok(None) };
        std::fs::create_dir_all(&directory)?;
        let path = std::path::PathBuf::from(directory).join(format!("{}.rpl.zst", std::process::id()));
        Self::new(crate::file(&path)?, key).map(Some)
    }
}

fn message(m: &sync::Message) -> CaptureMoshMessage {
    CaptureMoshMessage { base: m.base, target: m.target, ack: m.ack, floor: m.floor, diff: m.diff.clone() }
}
