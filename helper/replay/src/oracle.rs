//! Recorded inputs and whole outputs stay independent of the actual helper/driver. The exact run also checks each
//! UDP datagram at its original record and actor tick; profile runs keep the same call and immutable-state oracle.
use crate::net::End;
use captures::{Entry, Event, Expected, Reader};
use messages::{api::{self, Call, Envelope, EnvelopeCall, commands}, wire};
use std::{collections::{BTreeMap, BTreeSet}, fs::File, io, path::Path};

pub struct Tick { pub now: u64, pub input: Vec<Envelope>, pub packets: Vec<Expected>, pub output: Vec<Expected>, pub hosts: Vec<Expected> }
pub struct Measure {
    pub record: u64, pub name: String, pub start: u64, pub received: Option<u64>, pub reply: Option<u64>, pub end: Option<u64>,
    input: EnvelopeCall,
}

#[cfg(test)]
#[path = "oracle.test.rs"]
mod tests;
pub struct Oracle {
    pub ticks: Vec<Tick>, pub end: u64, pub last: u64,
    inputs: BTreeMap<(u64,u64),Expected>, answers: BTreeMap<(u64,u64),Expected>,
    states: BTreeMap<(u64,u16,u32),Expected>, seen: BTreeSet<(u64,u16,u32)>,
    pub measures: BTreeMap<u64,Measure>, hosts: BTreeMap<u64,u64>,
}
fn invalid(record: u64, why: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData,format!("capture record {record}: {why}")) }
pub fn frame(stream: &str, now: u64, input: bool, item: &Envelope) -> Entry {
    let mut bytes = Vec::new(); wire::sized(&mut bytes,|out|item.write(out));
    Entry { stream:stream.into(),clock:now*1_000_000,event:if input { Event::Read(bytes,None) } else { Event::Write(bytes,None) },error:None }
}
impl Oracle {
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut reader = Reader::new(File::open(path)?,captures::LIMIT)?;
        let mut oracle = Self { ticks:Vec::new(),end:0,last:0,inputs:BTreeMap::new(),answers:BTreeMap::new(),states:BTreeMap::new(),seen:BTreeSet::new(),measures:BTreeMap::new(),hosts:BTreeMap::new() };
        let mut pages = BTreeSet::new();
        for _ in 0.. {
            let Some(expected) = reader.expected()? else { break };
            let entry = &expected.entry;
            let now = entry.clock/1_000_000;
            oracle.end = now;
            if entry.stream == "driver" && matches!(entry.event,Event::Read(..)) {
                oracle.ticks.push(Tick { now,input:Vec::new(),packets:Vec::new(),output:Vec::new(),hosts:Vec::new() });
            }
            if matches!(entry.event,Event::Write(..)) && matches!(entry.stream.as_str(),"app"|"child") {
                let tick = oracle.ticks.last_mut().ok_or_else(||invalid(expected.record,"output has no actor tick"))?;
                if entry.stream == "app" { tick.output.push(expected.clone()) } else { tick.hosts.push(expected.clone()) }
            }
            if entry.stream == "app" && let Event::Read(bytes,_)|Event::Write(bytes,_) = &entry.event {
                let mut bytes = bytes.clone();
                let items = helper::surface::envelopes(&mut bytes)?;
                let [item] = &items[..] else { return Err(invalid(expected.record,"expected one whole app envelope")) };
                match (&entry.event,item) {
                    (Event::Read(..),Envelope::Call(call)) => {
                        let tick = oracle.ticks.last_mut().ok_or_else(||invalid(expected.record,"no actor ticks; record a fresh session"))?;
                        tick.input.push(item.clone()); oracle.last = now;
                        if call.part == commands::PtyHistory::PART && call.command == commands::PtyHistory::ID {
                            let params = api::PtyHistoryParams::decode(&call.params).ok_or_else(||invalid(expected.record,"history params do not read"))?;
                            pages.insert((call.route,params.object));
                        }
                        if oracle.inputs.insert((call.route,call.call),expected.clone()).is_some() { return Err(invalid(expected.record,"reused scenario call id")) }
                    }
                    (Event::Write(..),Envelope::Result(result)) => {
                        if oracle.answers.insert((result.route,result.call),expected.clone()).is_some() { return Err(invalid(expected.record,"duplicate scenario answer")) }
                    }
                    (Event::Write(..),Envelope::Notify(note)) => match api::Notify::read(note.part,note.notify,&note.data) {
                        Some(api::Notify::Pty(api::notify::Pty::History(value))) if pages.contains(&(note.route,value.object)) => {
                            oracle.states.entry((note.route,note.part,value.object)).or_insert(expected.clone());
                        }
                        Some(api::Notify::Git(api::notify::Git::State(value))) if value.state.is_some() => {
                            oracle.states.entry((note.route,note.part,value.object)).or_insert(expected.clone());
                        }
                        _ => {}
                    }
                    _ => {}
                }
            }
            if matches!(entry.stream.as_str(),"udp-parent"|"udp-child") && matches!(entry.event,Event::Write(..)) {
                oracle.ticks.last_mut().ok_or_else(||invalid(expected.record,"UDP has no actor tick"))?.packets.push(expected);
            }
        }
        if oracle.inputs.is_empty() || oracle.inputs.len() != oracle.answers.len() { return Err(invalid(0,"scenario calls and answers are incomplete")) }
        Ok(oracle)
    }
    pub fn input(&mut self, now: u64, input: &[Envelope]) -> io::Result<()> {
        for item in input {
            let Envelope::Call(call) = item else { return Err(invalid(0,"scenario sent a non-call")) };
            let expected = self.inputs.remove(&(call.route,call.call)).ok_or_else(||invalid(0,"scenario issued an unrecorded call"))?;
            if !expected.matches(&frame("app",now,true,item)) { return Err(invalid(expected.record,"whole app input differs")) }
            self.measures.insert(call.call,Measure { record:expected.record,name:captures::name((call.part,call.command)),start:now,received:None,reply:None,end:None,input:call.clone() });
        }
        Ok(())
    }
    pub fn observe(&mut self, now: u64, output: &[Envelope], received: &[Envelope], sent: &[Envelope]) -> io::Result<()> {
        for item in received {
            if let Envelope::Call(call) = item {
                if let Some((&id,measure)) = self.measures.iter_mut().filter(|(_,m)|m.received.is_none())
                    .find(|(_,m)| (m.input.part,m.input.command,&m.input.params) == (call.part,call.command,&call.params)) {
                    measure.received = Some(now); self.hosts.insert(call.call,id);
                }
            }
        }
        for item in sent {
            if let Envelope::Result(result) = item && let Some(id) = self.hosts.remove(&result.call) { self.measures.get_mut(&id).unwrap().reply = Some(now); }
        }
        for item in output {
            match item {
                Envelope::Result(result) => {
                    let expected = self.answers.remove(&(result.route,result.call)).ok_or_else(||invalid(0,"helper returned an unrecorded result"))?;
                    if !expected.matches(&frame("app",now,false,item)) { return Err(invalid(expected.record,&format!("whole result differs for call {}",result.call))) }
                    self.measures.get_mut(&result.call).ok_or_else(||invalid(expected.record,"result precedes its input"))?.end = Some(now);
                }
                Envelope::Notify(note) => {
                    let object = match api::Notify::read(note.part,note.notify,&note.data) {
                        Some(api::Notify::Pty(api::notify::Pty::History(value))) => Some(value.object),
                        Some(api::Notify::Git(api::notify::Git::State(value))) if value.state.is_some() => Some(value.object),
                        _ => None,
                    };
                    if let Some(object) = object && let Some(expected) = self.states.get(&(note.route,note.part,object)) {
                        if !expected.matches(&frame("app",now,false,item)) { return Err(invalid(expected.record,"whole immutable history/git state differs")) }
                        self.seen.insert((note.route,note.part,object));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    pub fn frames(expected: &[Expected], actual: &[Envelope], stream: &str, now: u64) -> io::Result<()> {
        for (index,wanted) in expected.iter().enumerate() {
            if !actual.get(index).is_some_and(|item| wanted.matches(&frame(stream,now,false,item))) {
                let (Event::Read(bytes,_)|Event::Write(bytes,_)) = &wanted.entry.event else { return Err(invalid(wanted.record,"recorded output is not a frame")) };
                let recorded = helper::surface::envelopes(&mut bytes.clone()).ok().and_then(|items|items.first().map(captures::label));
                let live = actual.get(index).map_or_else(||"none".into(),captures::label);
                return Err(invalid(wanted.record,&format!("whole {stream} envelope differs (recorded {}, live {live})",recorded.as_deref().unwrap_or("?"))))
            }
        }
        if actual.len() != expected.len() {
            return Err(invalid(expected.last().map_or(0,|e|e.record),&format!("extra {stream} envelope")))
        }
        Ok(())
    }
    pub fn packets(expected: &[Expected], actual: &[(End,Vec<u8>)], now: u64) -> io::Result<()> {
        for (index,wanted) in expected.iter().enumerate() {
            let got = actual.get(index).map(|(end,bytes)|Entry { stream:if *end == End::Parent { "udp-parent" } else { "udp-child" }.into(),
                clock:now*1_000_000,event:Event::Write(bytes.clone(),Some(captures::Peer { address:"127.0.0.1:1".into(),tos:0 })),error:None });
            if !got.as_ref().is_some_and(|got|wanted.matches(got)) { return Err(invalid(wanted.record,"raw UDP datagram differs")) }
        }
        if actual.len() != expected.len() { return Err(invalid(expected.last().map_or(0,|e|e.record),"extra raw UDP datagram")) }
        Ok(())
    }
    pub fn finish(&self) -> io::Result<()> {
        if let Some(expected) = self.inputs.values().next().or(self.answers.values().next()) { return Err(invalid(expected.record,"unconsumed app call/result")) }
        if let Some((_,expected)) = self.states.iter().find(|(key,_)|!self.seen.contains(key)) { return Err(invalid(expected.record,"immutable history/git state was never received")) }
        Ok(())
    }
    pub fn report(&self) -> io::Result<()> {
        for (&call,m) in &self.measures {
            let duration = |a:Option<u64>,b:Option<u64>|a.zip(b).map_or_else(||"null".to_owned(),|(a,b)|b.checked_sub(a).expect("call events are ordered").to_string());
            println!("{{\"call\":{},\"record\":{},\"command\":{},\"total_ms\":{},\"to_host_ms\":{},\"host_ms\":{},\"return_sync_cache_ms\":{}}}",call,m.record,
                codegen::json::Json::Text(m.name.clone()).write(),duration(Some(m.start),m.end),duration(Some(m.start),m.received),duration(m.received,m.reply),duration(m.reply,m.end));
        }
        Ok(())
    }
}

/// A peer link's recorded output as independent streams (captures::Stream; spec mosh.md:24-25: order only within a
/// stream), whichever pass sent it: a call's result, each object's notifications in their order, the helper's calls of
/// one command in theirs, each exactly. An object's whole state converges (spec mosh.md:128-130, :200: only the newest
/// matters, an update may be skipped): states between are what the streams' interleaving made, and only the last one
/// sent is compared, with the recording's last.
pub struct Streams {
    stream: String,
    expected: BTreeMap<captures::Stream,Vec<Expected>>,
    /// Per exact stream, its next recorded frame.
    at: BTreeMap<captures::Stream,usize>,
    /// Per whole state, the last one sent.
    last: BTreeMap<captures::Stream,(Entry,Envelope)>,
}

fn label(expected: &Expected) -> String {
    match &expected.entry.event {
        Event::Read(bytes,_)|Event::Write(bytes,_) => helper::surface::envelopes(&mut bytes.clone()).ok().and_then(|items|items.first().map(captures::label)),
        _ => None,
    }.unwrap_or_else(||"?".into())
}

impl Streams {
    pub fn new<'a>(stream: &str, outputs: impl IntoIterator<Item = &'a Expected>) -> io::Result<Self> {
        let mut expected = BTreeMap::<_,Vec<Expected>>::new();
        for output in outputs {
            let (Event::Write(bytes,_)|Event::Read(bytes,_)) = &output.entry.event else { return Err(invalid(output.record,"recorded output is not a frame")) };
            let key = captures::Stream::of(bytes).ok_or_else(||invalid(output.record,"recorded output is not one whole envelope"))?;
            expected.entry(key).or_default().push(output.clone());
        }
        Ok(Self { stream:stream.into(),expected,at:BTreeMap::new(),last:BTreeMap::new() })
    }

    /// What the replay sent in one pass, each on its stream.
    pub fn observe(&mut self, now: u64, actual: &[Envelope]) -> io::Result<()> {
        for item in actual {
            let live = frame(&self.stream,now,false,item);
            let key = captures::Stream::from(item);
            let recorded = self.expected.get(&key).map_or(&[][..],Vec::as_slice);
            if key.state() {
                if recorded.is_empty() { return Err(invalid(0,&format!("unrecorded {} state (live {})",self.stream,captures::label(item)))) }
                self.last.insert(key,(live,item.clone()));
                continue
            }
            let index = self.at.get(&key).copied().unwrap_or(0);
            let Some(expected) = recorded.get(index) else {
                return Err(invalid(recorded.last().map_or(0,|e|e.record),&format!("extra {} envelope (live {})",self.stream,captures::label(item))))
            };
            if !expected.matches(&live) {
                return Err(invalid(expected.record,&format!("whole {} envelope differs (recorded {}, live {})",self.stream,label(expected),captures::label(item))))
            }
            self.at.insert(key,index+1);
        }
        Ok(())
    }

    /// Every stream sent what it recorded: each exact stream all of it, each whole state ended as recorded.
    pub fn finish(&self) -> io::Result<()> {
        for (key,recorded) in &self.expected {
            if key.state() {
                let expected = recorded.last().expect("a recorded stream has a frame");
                match self.last.get(key) {
                    Some((live,_)) if expected.identical(live) || expected.converges(live) => {},
                    Some((_,item)) => return Err(invalid(expected.record,&format!("whole {} state ends otherwise (recorded {}, live {})",self.stream,label(expected),captures::label(item)))),
                    None => return Err(invalid(expected.record,&format!("{} stream ended before its recorded last state ({key:?})",self.stream))),
                }
            } else if let Some(missing) = recorded.get(self.at.get(key).copied().unwrap_or(0)) {
                return Err(invalid(missing.record,&format!("{} stream ended before its recorded envelope ({key:?})",self.stream)))
            }
        }
        Ok(())
    }
}
