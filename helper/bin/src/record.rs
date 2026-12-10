//! A reactor's observed passes, including empty ones. Controls are bytes; envelopes use captures' secret markers; what
//! its parts kept on its tape (tape.rs) follows the pass that drained it, one records stream per section.
use crate::{surface::{Class, Peer}, tape::Tape};
use captures::{Entry, Event, Kind, Open, Writer};
use crate::value;
use messages::api::SystemValue;
use messages::{ErrorCode, api::{Envelope, LocalLink}};
use std::{collections::BTreeSet, fs::File, io::{self, Write}, os::unix::{ffi::OsStrExt, fs::OpenOptionsExt}, path::Path};

#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    pub now: u64,
    pub stop: bool,
    pub restart: bool,
    pub closing: Option<crate::parts::Close>,
    /// What the live wait gave, in the listing's order: kept as recorded; a replay takes each descriptor's readiness
    /// from its own stream (replay/src/case.rs `readiness`).
    pub ready: Vec<(bool, bool)>,
    pub room: [usize; Class::ALL.len()],
    /// The streams whose next state would wait on the link (`Link::busy`; appended: older captures have none).
    pub busy: Vec<crate::surface::Stream>,
    pub rto: Option<u64>,
    pub link: Option<LocalLink>,
    /// The link's own descriptors' readiness (appended: older captures have none).
    pub linked: Vec<(bool, bool)>,
    /// The step's error that ended serving: this pass's input came and nothing went out (appended: older captures
    /// dropped such a pass, its tape rows going to the cleanup after it).
    pub failed: Option<String>,
    /// The link's restart was a takeover SSH discovery authorized (`Link::authorized_restart`): the reactor's parts
    /// started again (`Reactor::restarted`). Appended, and written only when set: a pass without one keeps its layout,
    /// and older captures have none (a replay takes the replayed link's own answer, checked against this when present).
    pub authorized_restart: bool,
    /// The UDP server port and epoch that restart took the link over onto (`Link::epoch`), which decides whether the
    /// connection keeps its grant (`Reactor::restarted`). Appended, written only when set: a pass without one, and an
    /// older capture's authorized restart, reset the grant as before.
    pub authorized_at: Option<(u16, u64)>,
}

fn pairs(ready: &[(bool, bool)]) -> SystemValue {
    value::list(ready.iter().map(|&(read,write)| value::list(vec![value::boolean(read),value::boolean(write)])).collect())
}

fn read_pairs(value: value::View<'_>) -> Option<Vec<(bool, bool)>> {
    value.array()?.map(|row| {
        let mut row = row.array()?;
        let pair = (row.next()?.boolean()?,row.next()?.boolean()?);
        row.next().is_none().then_some(pair)
    }).collect()
}

impl Pass {
    fn encoded(&self, progress: Option<SystemValue>) -> io::Result<Vec<u8>> {
        let link = self.link.as_ref().map(LocalLink::encoded);
        let mut fields=vec![
            ("now",value::unsigned(self.now)),("stop",value::boolean(self.stop)),("restart",value::boolean(self.restart)),
            ("closing",self.closing.map_or_else(value::null,|reason|value::text(match reason { crate::parts::Close::Reset=>"reset",crate::parts::Close::End=>"end" }))),
            ("ready",pairs(&self.ready)),("room",value::list(self.room.iter().map(|&n|value::unsigned(n as u64)).collect())),
            ("busy",value::list(self.busy.iter().map(|(route,part,notify,object)|value::list(vec![value::unsigned(*route),value::unsigned((*part).into()),value::unsigned((*notify).into()),value::bytes(object)])).collect())),
            ("rto",self.rto.map_or_else(value::null,value::unsigned)),
            ("link",link.as_deref().map_or_else(value::null,value::bytes)),("linked",pairs(&self.linked)),
            ("failed",self.failed.as_deref().map_or_else(value::null,value::text)),
        ];
        if self.authorized_restart{fields.push(("authorized_restart",value::boolean(true)));}
        if let Some((port,epoch))=self.authorized_at{fields.push(("authorized_at",value::list(vec![value::unsigned(port.into()),value::unsigned(epoch)])));}
        if let Some(progress)=progress{fields.push(("close_progress",progress));}
        Ok(value::map(fields).encoded())
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let owned = value::read(bytes)?;
        let value = value::view(&owned);
        let parsed = (|| -> Option<Self> {
            let ready = read_pairs(value.get("ready")?)?;
            let room = value.get("room")?.array()?.map(|n|usize::try_from(n.unsigned()?).ok()).collect::<Option<Vec<_>>>()?.try_into().ok()?;
            let busy = match value.get("busy") { None => Vec::new(), Some(v) => v.array()?.map(|row| {
                let mut row = row.array()?;
                let stream = (row.next()?.unsigned()?, u16::try_from(row.next()?.unsigned()?).ok()?, u16::try_from(row.next()?.unsigned()?).ok()?, row.next()?.bytes()?.to_vec());
                row.next().is_none().then_some(stream)
            }).collect::<Option<Vec<_>>>()? };
            let rto = value.get("rto")?;
            let rto = if rto.is_null() {None} else {Some(rto.unsigned()?)};
            let link = value.get("link")?;
            let link = if link.is_null() {None} else {Some(LocalLink::decode(link.bytes()?)?)};
            Some(Self { now:value.get("now")?.unsigned()?,stop:value.get("stop")?.boolean()?,restart:value.get("restart")?.boolean()?,closing:match value.get("closing") { None=>None,Some(v) if v.is_null()=>None,Some(v)=>Some(match v.string()? { "reset"=>crate::parts::Close::Reset,"end"=>crate::parts::Close::End,_=>return None }) },ready,room,busy,rto,link,linked:read_pairs(value.get("linked")?)?,failed:match value.get("failed") { None=>None,Some(v) if v.is_null()=>None,Some(v)=>Some(v.string()?.into()) },
                authorized_restart:match value.get("authorized_restart") { None=>false,Some(v)=>v.boolean()? },
                authorized_at:match value.get("authorized_at") { None=>None,Some(v)=>{
                    let mut at=v.array()?;
                    let pair=(u16::try_from(at.next()?.unsigned()?).ok()?,at.next()?.unsigned()?);
                    at.next().is_none().then_some(pair)?.into()
                } } })
        })();
        parsed.ok_or_else(||io::Error::other("current reactor control fields do not read"))
    }
}

/// The tape's own records stream, opened with the capture: a capture without it was recorded before the tape (its
/// host I/O is not in it, so a replay refuses it).
pub const TAPE: &str = "tape";

pub struct Recorder<W: Write> {
    writer: Writer<W>,
    failed: bool,
    stream: &'static str,
    now: u64,
    pattern: Vec<u8>,
    /// The reactor's tape (its parts' own records) and the records streams it opened.
    pub tape: Tape,
    sections: BTreeSet<String>,
    /// Temporary close diagnostics, emitted only when the phase or waiting owners change.
    pub(crate) progress: Option<SystemValue>,
}

impl<W: Write> Recorder<W> {
    pub fn new(output: W, peer: Peer, pattern: &[u8]) -> io::Result<Self> {
        let pattern=Path::new(std::ffi::OsStr::from_bytes(pattern)).file_name().ok_or_else(||io::Error::other("capture pattern has no sibling name"))?.as_bytes();
        let mut writer = Writer::new(output)?;
        let stream = match peer { Peer::App=>"app",Peer::Journal=>"journal",Peer::Ssh=>"ssh",Peer::Udp=>"udp" };
        for (name,kind) in [("reactor",Kind::BYTES),(stream,Kind::FRAMES),(TAPE,Kind::RECORDS)] {
            writer.push(&Entry { stream:name.into(),clock:0,event:Event::Open(Open { kind,name:pattern.into(),pid:Some(std::process::id()) }),error:None })?;
        }
        Ok(Self { writer,failed:false,stream,now:0,pattern:pattern.into(),tape:Tape::record(),sections:BTreeSet::from([TAPE.into()]),progress:None })
    }

    /// What the tape kept since the last drain, at `clock`.
    fn drain(&mut self, clock: u64) -> io::Result<()> {
        for row in self.tape.take() {
            if self.sections.insert(row.section.clone()) {
                let open = Open { kind:Kind::RECORDS,name:self.pattern.clone(),pid:Some(std::process::id()) };
                self.writer.push(&Entry { stream:row.section.clone(),clock,event:Event::Open(open),error:None })?;
            }
            let error = row.error.map(|_| ErrorCode::IO_FAILURE);
            self.writer.push(&Entry { stream:row.section,clock,event:Event::Record(row.op,row.args,row.output),error })?;
        }
        Ok(())
    }

    pub fn push(&mut self, pass: &Pass, input: &[Envelope], output: &[Envelope]) -> io::Result<()> {
        if !self.failed {
            if let Err(error) = self.observe(pass,input,output) {
                self.failed = true;
                let _ = captures::record(|| Err::<(),_>(error));
            }
        }
        Ok(())
    }

    /// Synchronous link effects after the observation still belong to that pass.
    pub fn flush(&mut self) {
        if !self.failed {
            if let Err(error) = self.drain(self.now) {
                self.failed = true;
                let _ = captures::record(|| Err::<(),_>(error));
            }
        }
    }

    fn observe(&mut self, pass: &Pass, input: &[Envelope], output: &[Envelope]) -> io::Result<()> {
        let clock = pass.now.checked_mul(1_000_000).ok_or_else(||io::Error::other("capture clock exceeds nanoseconds"))?;
        self.writer.push(&Entry { stream:"reactor".into(),clock,event:Event::Read(pass.encoded(self.progress.take())?,None),error:None })?;
        for (read,items) in [(true,input),(false,output)] {
            for item in items {
                let mut bytes = Vec::new();
                messages::wire::sized(&mut bytes,|out|item.write(out));
                self.writer.frames(self.stream,clock,read,&bytes)?;
            }
        }
        self.now = clock;
        self.drain(clock)
    }

    pub fn finish(mut self) -> io::Result<W> {
        // No footer certifies an incomplete observation; readers and the collector reject it.
        if self.failed {
            let _ = self.writer.invalid("reactor observation failed");
            return Err(io::Error::other("capture writer failed; capture is incomplete"))
        }
        self.drain(self.now)?;
        for stream in std::mem::take(&mut self.sections).into_iter().chain(["reactor".into(),self.stream.into()]) {
            self.writer.push(&Entry { stream:stream.into(),clock:self.now,event:Event::Close,error:None })?;
        }
        self.writer.finish()
    }
}

pub fn configured(peer: Peer) -> io::Result<Option<Recorder<File>>> {
    let Some(pattern) = crate::surface::pattern() else { return Ok(None) };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let next = NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
    let path = Path::new(&pattern).with_file_name(format!("reactor-{}-{next}.rpl.zst",std::process::id()));
    let result = (|| Recorder::new(captures::fresh(&path)?,peer,pattern.as_bytes()))();
    if result.is_err() {
        // If opening the recording failed, there may be no container whose missing footer can flag it.
        let _ = File::options().write(true).create_new(true).mode(0o600).open(path.with_extension("broken"));
    }
    result.map(Some)
}

#[cfg(test)]
#[path = "record.test.rs"]
mod tests;
