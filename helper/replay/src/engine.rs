//! Both real helper reactors and both actual UDP lanes, driven by one explicit millisecond clock.
use crate::{ipc::Message, net::{End, Flow, Net}};
use captures::{Entry, Event, Kind, Open, Writer};
use helper::{surface::{Class, Link, Peer, Reactor}, udp::{Lanes, key::Key, conn, way::Way}};
use messages::{api::Envelope, wire};
use std::{cell::RefCell, fs::File, io::{self,Read,Seek,SeekFrom}, path::{Path,PathBuf}, process::{Child, ChildStdin, ChildStdout, Command, Stdio}, rc::Rc};
use ssp::transport::Role;

#[cfg(test)]
#[path = "engine.test.rs"]
mod tests;

pub struct Worker {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    receipt: Option<std::path::PathBuf>,
    errors: PathBuf,
    pub next: Option<u64>,
    pub low: bool,
}

impl Worker {
    pub fn start(executable: &Path, root: &Path, replay: Option<&Path>, label: &str, stable: bool) -> io::Result<Self> {
        let mut command = Command::new(executable);
        let errors=root.join(format!("{label}.stderr"));
        command.arg("--worker").current_dir(root.join("project")).env_clear()
            .env("HOME", root.join("child-home")).env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/sh").env("TERM", "xterm-256color").env("TZ", "UTC").env("LC_ALL", "C")
            .env("TMPDIR",root.join("scratch"))
            .stdin(Stdio::piped()).stdout(Stdio::piped())
            .stderr(File::options().write(true).create_new(true).open(&errors)?);
        let receipt = replay.map(|_| root.join(format!("{label}.complete")));
        if let Some(path) = replay {
            let complete = receipt.as_ref().unwrap();
            if complete.exists() { return Err(io::Error::other("completion receipt already exists")) }
            command.env("DISPATCH_REPLAY", path).env("DISPATCH_REPLAY_COMPLETE", complete)
                .env("DISPATCH_REPLAY_EXACT", if stable { "0" } else { "1" })
                .env("DISPATCH_REPLAY_DIAGNOSTICS", root.join(format!("{label}.diagnostics")))
                .env("DISPATCH_REPLAY_FILES", root.join("child-files.rpl.zst"))
                .env("DISPATCH_REPLAY_FILES_SCRATCH", root.join(format!("{label}.child-files")))
                .env("DISPATCH_REPLAY_FILES_MODEL", if stable { "1" } else { "0" });
        } else { command.env("DISPATCH_CAPTURE", root.join("system-%p.rpl.zst")).env("DISPATCH_CAPTURE_FILES", root.join("child-files.rpl.zst")); }
        let mut child = command.spawn()?;
        eprintln!("owned worker pid={}",child.id());
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        Ok(Self { child, input, output, receipt, errors, next: None, low: false })
    }

    pub fn step(&mut self, now: u64, items: Vec<Envelope>, room: [usize; 5], rto: Option<u64>, stop: bool) -> io::Result<Vec<Envelope>> {
        let message=(|| {
            Message { time: now, stop, room, rto, low: false, items }.write(&mut self.input)?;
            Message::read(&mut self.output)
        })();
        let status=if stop || message.is_err() { Some(self.child.wait()?) } else { None };
        if let Some(status)=status && !status.success() {
            let mut file=File::open(&self.errors)?;
            file.seek(SeekFrom::Start(file.metadata()?.len().saturating_sub(64 << 10)))?;
            let mut bytes=Vec::new();file.read_to_end(&mut bytes)?;
            let text=String::from_utf8_lossy(&bytes);
            let detail=text.lines().rev().find(|line|!line.is_empty()).unwrap_or("");
            return Err(io::Error::other(format!("child helper exited {status}{}{detail}",if detail.is_empty() {""} else {": "})))
        }
        let message=message?;
        self.next = (message.time != u64::MAX).then_some(message.time);
        self.low = message.low;
        if stop {
            if self.receipt.as_ref().is_some_and(|path| !path.is_file()) {
                return Err(io::Error::other("child replay is incomplete: no completion receipt; inspect its stderr"))
            }
        }
        Ok(message.items)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.child.try_wait().is_ok_and(|status| status.is_none()) { let _ = self.child.kill(); }
        let _ = self.child.wait();
    }
}

struct Wire { lanes: Lanes, arrived: Vec<Envelope> }
struct Virtual(Rc<RefCell<Wire>>);

impl Link for Virtual {
    fn rto(&self) -> Option<u64> { self.0.borrow().lanes.rto() }
    fn timing(&mut self, timing: &helper::timing::Timing) { self.0.borrow_mut().lanes.timing(timing) }
    fn budget(&self, now: u64, class: Class) -> usize { self.0.borrow().lanes.budget(now, class) }
    fn descriptors(&self) -> Vec<(helper::io::Descriptor, bool, bool)> { Vec::new() }
    fn deadline(&self, now: u64) -> Option<u64> { self.0.borrow().lanes.deadline(now) }
    fn receive(&mut self, _now: u64, _: &[(bool, bool)]) -> io::Result<Option<Vec<Envelope>>> {
        Ok(Some(std::mem::take(&mut self.0.borrow_mut().arrived)))
    }
    fn send(&mut self, _now: u64, items: Vec<Envelope>) -> io::Result<()> {
        let mut wire = self.0.borrow_mut();
        for item in items { wire.lanes.push(item); }
        Ok(())
    }
}

pub struct Engine {
    parent: Reactor,
    wire: Rc<RefCell<Wire>>,
    child: Lanes,
    worker: Worker,
    pub net: Net,
    capture: Option<Writer<File>>,
    pub now: u64,
    io: crate::source::Files,
    timing: helper::timing::Timing,
    pub packets: Vec<(End,Vec<u8>)>,
    pub received: Vec<Envelope>,
    pub sent: Vec<Envelope>,
}

impl Engine {
    pub fn new(worker: Worker, flow: [Flow; 2], seed: u64, capture: Option<&Path>, io: crate::source::Files) -> io::Result<Self> {
        // Public, isolated replay key/epoch; never a key from a production connection.
        let key = Key([0x51; 16]);
        let client = Way::udp(key, Role::Client, conn::VIEWER, Some(1)).map_err(|_| io::Error::other("UDP crypto unavailable"))?;
        let server = Way::udp(key, Role::Server, conn::CONFIG, None).map_err(|_| io::Error::other("UDP crypto unavailable"))?;
        let wire = Rc::new(RefCell::new(Wire { lanes: Lanes::new(client, true), arrived: Vec::new() }));
        let parent = Reactor::new(helper::parts::replay_with(helper::ssh::Provider::default(), 1, Box::new(Virtual(wire.clone())), std::sync::Arc::new(io.clone()))?, Peer::App);
        let capture = capture.map(|path| -> io::Result<_> {
            let mut writer = Writer::new(File::options().write(true).create_new(true).open(path)?)?;
            for (stream, kind) in [("driver",Kind::BYTES), ("app", Kind::FRAMES), ("child", Kind::FRAMES), ("udp-parent", Kind::DATAGRAMS), ("udp-child", Kind::DATAGRAMS)] {
                writer.push(&Entry { stream: stream.into(), clock: 0, event: Event::Open(Open { kind, name: Vec::new(), pid: None }), error: None })?;
            }
            Ok(writer)
        }).transpose()?;
        Ok(Self { parent, wire, child: Lanes::new(server, false), worker, net: Net::new(flow, seed), capture, now: 0, io, timing: Default::default(), packets: Vec::new(), received: Vec::new(), sent: Vec::new() })
    }

    fn frames(&mut self, stream: &str, read: bool, items: &[Envelope]) -> io::Result<()> {
        if let Some(writer) = &mut self.capture {
            let mut bytes = Vec::new();
            for item in items { wire::sized(&mut bytes, |out| item.write(out)); }
            writer.frames(stream, self.now * 1_000_000, read, &bytes)?;
        }
        Ok(())
    }

    pub fn step(&mut self, now: u64, input: Vec<Envelope>) -> io::Result<Vec<Envelope>> {
        assert!(now >= self.now, "the replay clock is monotonic");
        self.now = now;
        self.child.timing(&self.timing);
        self.packets.clear();
        if let Some(writer) = &mut self.capture {
            writer.push(&Entry { stream:"driver".into(),clock:now*1_000_000,event:Event::Read(Vec::new(),None),error:None })?;
        }
        self.parent.clock(now);
        self.frames("app", true, &input)?;
        let mut incoming = Vec::new();
        for packet in self.net.take(now * 1_000_000) {
            let stream = match packet.from { End::Parent => "udp-child", End::Child => "udp-parent" };
            if let Some(writer) = &mut self.capture {
                writer.push(&Entry { stream: stream.into(), clock: now * 1_000_000,
                    event: Event::Read(packet.bytes.clone(), Some(captures::Peer { address: "127.0.0.1:1".into(), tos: 0 })), error: None })?;
            }
            let (items, _) = match packet.from {
                End::Parent => self.child.open(now, &packet.bytes)?,
                End::Child => self.wire.borrow_mut().lanes.open(now, &packet.bytes)?,
            };
            match packet.from { End::Parent => incoming.extend(items), End::Child => self.wire.borrow_mut().arrived.extend(items) }
        }
        self.frames("child", true, &incoming)?;
        self.received = incoming.clone();
        let room = Class::ALL.map(|class| self.child.budget(now, class));
        let outgoing = self.worker.step(now, incoming, room, self.child.rto(), false)?;
        self.timing.set(self.worker.low);
        self.frames("child", false, &outgoing)?;
        self.sent = outgoing.clone();
        for item in outgoing { self.child.push(item); }
        let fds = self.parent.descriptors().into_iter().map(|(fd,read,write)|Ok((fd.host()?,read,write))).collect::<io::Result<Vec<_>>>()?;
        let ready = helper::io::wait_on(&fds, Some(0));
        let output = self.parent.step(now, input, &ready, |_| usize::MAX)?;
        self.frames("app", false, &output)?;
        for end in [End::Parent, End::Child] {
            let packets = match end { End::Parent => self.wire.borrow_mut().lanes.datagrams(now)?, End::Child => self.child.datagrams(now)? };
            for bytes in packets {
                self.packets.push((end,bytes.clone()));
                if let Some(writer) = &mut self.capture {
                    writer.push(&Entry { stream: if end == End::Parent { "udp-parent" } else { "udp-child" }.into(), clock: now * 1_000_000,
                        event: Event::Write(bytes.clone(), Some(captures::Peer { address: "127.0.0.1:1".into(), tos: 0 })), error: None })?;
                }
                self.net.push(now * 1_000_000, end, bytes);
            }
        }
        Ok(output)
    }

    pub fn deadline(&mut self) -> Option<u64> {
        [self.wire.borrow().lanes.deadline(self.now), self.child.deadline(self.now), self.worker.next, self.parent.deadline(self.now), self.net.deadline().map(|ns| ns.div_ceil(1_000_000))]
            .into_iter().flatten().min()
    }

    pub fn end(mut self) -> io::Result<()> {
        self.parent.end(self.now);
        self.parent.finish()?;
        self.worker.step(self.now, Vec::new(), [usize::MAX; 5], self.child.rto(), true)?;
        self.io.finish()?;
        self.finish()
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(mut writer) = self.capture.take() {
            for stream in ["driver", "app", "child", "udp-parent", "udp-child"] {
                writer.push(&Entry { stream: stream.into(), clock: self.now * 1_000_000, event: Event::Close, error: None })?;
            }
            writer.finish()?;
        }
        Ok(())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Err(error) = self.finish() { eprintln!("replay evidence could not be finalized: {error}"); }
    }
}
