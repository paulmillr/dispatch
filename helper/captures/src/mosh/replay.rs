use super::{Body, Reader, record::invalid, snapshot, types::*};
use ssp::{mosh::{Input, Screen, Terminal}, sync::{Engine, Message, State}};
use std::io::{self, Read, Write};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub polls: u64,
    pub receives: u64,
    pub screens: u64,
    pub bad: u64,
    pub packets: u64,
}

/// The replay check's comparison (`messages::schema::Schema::same`): what the engine did now holds what the recording
/// holds, on the fields it has.
fn same(name: &str, recorded: &[u8], actual: &[u8], canonical: fn(&[u8]) -> Option<Vec<u8>>) -> bool {
    messages::SCHEMA.form(name).is_some_and(|form| messages::SCHEMA.same(form, recorded, actual, canonical))
}

pub fn replay<R: Read, S: Screen>(input: R, limit: usize, create: impl Fn(u16, u16) -> S) -> io::Result<Report> {
    let mut input = Reader::new(input, limit)?;
    let mut engine = None::<Engine<Input, Terminal<S>>>;
    let mut report = Report::default();
    let mut actual = Vec::new();
    for _ in 0.. {
        let Some(entry) = input.next()? else { break };
        actual.clear();
        let now = entry.clock / 1_000_000;
        if let Body::Event(CaptureMoshEvent::Open(open)) = entry.body {
            let mut screen = create(open.screen.cols, open.screen.rows);
            screen.feed(&open.screen.host);
            let mut remote = Terminal::new(screen);
            remote.echo = open.screen.echo;
            let c = open.config;
            let config = ssp::sync::Config { interval: (c.interval_min, c.interval_max), collect: c.collect, ack: c.ack,
                heartbeat: c.heartbeat, active: c.active, slack: c.slack,
                near: (usize::try_from(c.near).map_err(io::Error::other)?, usize::try_from(c.near_slack).map_err(io::Error::other)?),
                sent: (usize::try_from(c.sent).map_err(io::Error::other)?, usize::try_from(c.sent_drop).map_err(io::Error::other)?),
                held: (usize::try_from(c.held).map_err(io::Error::other)?, c.held_time), shutdown: (c.shutdown, c.shutdown_time) };
            engine = Some(Engine::new(config, Input::default(), remote, now));
            continue;
        }
        let engine = engine.as_mut().expect("validated mosh capture has no engine");
        let matches = match entry.body {
            Body::Event(CaptureMoshEvent::Local(local)) => {
                let mut state = engine.local_mut(now);
                if !local.diff.is_empty() { state.apply(&local.diff).map_err(|_| invalid())?; }
                true
            }
            Body::Event(CaptureMoshEvent::Receive(receive)) => {
                report.receives += 1;
                let message = Message { base: receive.message.base, target: receive.message.target,
                    ack: receive.message.ack, floor: receive.message.floor, diff: receive.message.diff };
                let result = engine.receive(now, &message);
                CaptureMoshEvent::Receive(CaptureMoshEventReceive { message: super::message(&message),
                    changed: result.ok().flatten(), invalid: result.is_err() }).write(&mut actual);
                same("capture_mosh_event", &input.args, &actual, |b| CaptureMoshEvent::decode(b).map(|v| v.encoded()))
            }
            Body::Event(CaptureMoshEvent::Poll(poll)) => {
                report.polls += 1;
                CaptureMoshEvent::Poll(CaptureMoshEventPoll { srtt: poll.srtt, rto: poll.rto,
                    message: engine.poll(now, poll.srtt, poll.rto).as_ref().map(super::message) }).write(&mut actual);
                same("capture_mosh_event", &input.args, &actual, |b| CaptureMoshEvent::decode(b).map(|v| v.encoded()))
            }
            Body::Event(CaptureMoshEvent::Wake) => { engine.wake(now); true }
            Body::Event(CaptureMoshEvent::Shutdown) => { engine.shutdown(now); true }
            Body::Event(_) => false,
            Body::Screen(_) => {
                report.screens += 1;
                let remote = engine.remote().1;
                snapshot(&remote.screen, remote.echo).write(&mut actual);
                same("capture_mosh_screen", &input.args, &actual, |b| CaptureMoshScreen::decode(b).map(|v| v.encoded()))
            }
            Body::Packet(..) => { report.packets += 1; true }
            Body::Bad(_) => { report.bad += 1; true }
            Body::Input(_) | Body::Instruction(_) | Body::Receive(_) | Body::Close => true,
        };
        if !matches { return Err(io::Error::new(io::ErrorKind::InvalidData, format!("mosh replay differs at record {}", entry.sequence))); }
    }
    Ok(report)
}

pub fn inspect<R: Read, W: Write>(input: R, limit: usize, mut output: W) -> io::Result<()> {
    let mut input = Reader::new(input, limit)?;
    for _ in 0.. {
        let Some(entry) = input.next()? else { break };
        writeln!(output, "{entry:?}")?;
    }
    Ok(())
}
