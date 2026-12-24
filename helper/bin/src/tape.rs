//! The helper's own records (spec "Parts", captures: "we capture raw system io ..."): what a reactor's parts and links
//! did outside System and the link frames (a host's link, a UDP socket, a source file, a disk job), each an operation on
//! a section with its arguments and what came back, the generated SystemValue layout (a failure: core's error object). A recording
//! reactor writes them into its own capture (record.rs: one records stream per section, after the pass that drained
//! them); a replay hands them back (case.rs) and the same code runs on them, never touching the system.
#[cfg(feature = "capture")]
use captures::trace::{self, Header, Layer, Record};
#[cfg(feature = "capture")]
mod sections;
#[cfg(feature = "capture")]
mod legacy;
#[cfg(feature = "capture")]
use sections::Sections;
#[cfg(feature = "capture")]
use std::{io, path::Path, sync::{Arc, Mutex}};

/// One reactor's records, shared by its parts and links (a clone is the same tape). Without a capture it keeps nothing
/// and everything runs live.
#[derive(Clone, Default)]
pub struct Tape(#[cfg(feature = "capture")] Option<Arc<Mutex<Mode>>>);

#[cfg(feature = "capture")]
enum Mode {
    /// The rows kept since the last drain, and the reactor's thread with the sections it looked for an asynchronous result
    /// of in this pass that had not come (`ready_among`).
    Record(Vec<Record>, Polled),
    /// The recording's rows, the pass each was drained after, and the pass the replay is in.
    /// `elidable`: rows a replay may leave (legacy.rs: a repeated read the helper now keeps); `unasked`: facts
    /// (section, op) its helper asked only at some of the places the helper asks them now: where its next row is
    /// another, a replay answers them as not known (legacy.rs `unasked`); `resampled`: sections whose helper asked an
    /// inspection the helper now leaves (legacy.rs `resampled`); `unstreamed`: section prefixes its helper never opened, which a replay answers
    /// as not known (legacy.rs `unstreamed`). `answered`: each idle owner's last served completion; `again`: the
    /// completion a re-ask its capture's helper never made repeats (`reask`).
    Replay { records: Vec<Record>, passes: Vec<usize>, sections: Sections, pass: usize, streams: std::collections::BTreeMap<(String,i32,String),std::collections::VecDeque<u8>>, fault:Option<ReplayFault>, elidable: std::collections::BTreeSet<usize>, unasked: std::collections::BTreeSet<(String,String)>, resampled: std::collections::BTreeSet<String>, unstreamed: std::collections::BTreeSet<String>, answered: std::collections::BTreeMap<Vec<u8>,usize>, again: Option<usize> },
}


/// The reactor's looks in a recording's pass (`Mode::Record`): the thread whose pass ended last (`Tape::passed`; none before
/// the first: no pass is known yet), and the results (a section's operation) it looked for since and found nothing.
#[cfg(feature="capture")]
struct Polled { reactor: Option<std::thread::ThreadId>, sections: std::collections::BTreeSet<(String, String)> }

#[cfg(feature="capture")]
struct ReplayFault { kind:io::ErrorKind, message:String }
#[cfg(feature="capture")]
impl ReplayFault {
    fn error(&self)->io::Error {io::Error::new(self.kind,self.message.clone())}
    fn keep(slot:&mut Option<Self>,error:io::Error)->io::Error {
        slot.get_or_insert_with(||Self{kind:error.kind(),message:error.to_string()}).error()
    }
}

#[cfg(feature="capture")]
impl Mode {
    fn pop(&mut self,section:&str){
        let Self::Replay{sections,..}=self else{unreachable!()};
        sections.pop(section);
    }
    /// On a `resampled` section, the recorded inspections (`request`, its `complete`) due by now that the helper did not
    /// ask are ones it leaves. A request uses its own recorded identity, not another inspection due in this pass;
    /// only completions wait for their recorded pass. A `joined` comes after all due samples.
    fn resample(&mut self,section:&str,op:&str,args:Option<&[u8]>){
        let Self::Replay{records,passes,sections,pass,resampled,..}=self else{return};
        // Legacy helpers looked for launchers at every mux walk; this helper samples only after a change. Serve its
        // newest already-recorded observation, not an obsolete queue that asks permission after the app answered it.
        if section=="ssh/find" && op=="sockets" && !resampled.is_empty() {
            let due=sections.rows(section).take_while(|&i|records[i].op==op && passes[i]<=*pass).count();
            for _ in 1..due {sections.pop(section);}
            return;
        }
        if !resampled.contains(section){return}
        let samples=sections.rows(section).take_while(|&index|matches!(records[index].op.as_str(),"request"|"complete")).collect::<Vec<_>>();
        let due=samples.iter().take_while(|&&index|passes[index]<=*pass).count();
        // An ask is ordered on its own stream, not timed by another inspection. A completion still waits for its pass.
        let matching=|&index:&usize|records[index].op=="request"&&args.is_some_and(|args|records[index].args==args);
        let left=match op{"request"=>samples[..due].iter().rposition(matching).or_else(||samples.iter().position(matching)).unwrap_or(0),"joined"=>due,_=>0};
        for _ in 0..left{sections.pop(section);}
    }
    /// On a section of an old mux sample (`unasked` process: legacy.rs), a `process` the front row of a full check's
    /// pass does not answer is the helper's sample of a shell it verified before: it is served as that pid's last
    /// sample in the pass, and the check's rows before it are left (the helper reads the shell alone).
    fn verified(&mut self,section:&str,op:&str,args:&[u8]){
        let Self::Replay{records,passes,sections,unasked,..}=self else{return};
        if op!="process"||!unasked.contains(&(section.to_owned(),op.to_owned())){return}
        let Some(front)=sections.front(section).filter(|&index|records[index].op==op&&records[index].args!=args) else{return};
        let check=sections.rows(section).take_while(|&index|passes[index]==passes[front]).collect::<Vec<_>>();
        let Some(at)=check.iter().rposition(|&index|records[index].op==op&&records[index].args==args) else{return};
        for _ in 0..at{sections.pop(section);}
    }
    /// A fact or call the capture's helper never asked there (legacy.rs `unasked`) where its row is not next: not known,
    /// nothing consumed.
    fn never_asked(&self,section:&str,op:&str)->Option<io::Error>{
        let Self::Replay{unasked,sections,records,..}=self else{return None};
        (unasked.contains(&(section.to_owned(),op.to_owned())) && sections.front(section).is_none_or(|index|records[index].op!=op)).then(||io::Error::new(io::ErrorKind::Unsupported,format!("capture's helper never asked {section}:{op}")))
    }
    /// Helpers before a busy answer was asked again (native.rs BUSY_AGAIN) kept it until the terminal changed.
    /// An idle `request` about an owner already answered, where no ask of it is next, is such a re-ask: it is answered as
    /// that owner's last recorded completion (`again`), consuming nothing, so the pane stays as it was.
    fn reask(&mut self,section:&str,op:&str,args:&[u8])->bool{
        let Self::Replay{records,sections,answered,again,fault,..}=self else{return false};
        if section!="native/idle"||op!="request"||fault.is_some()||again.is_some(){return false}
        if sections.front(section).is_some_and(|index|records[index].op==op&&records[index].args==args){return false}
        let Some(&index)=answered.get(args) else{return false};
        *again=Some(index);true
    }
    /// Those helpers did not read the busy pane's child again either (native.rs `current`): a `process` on
    /// `native/pty/<n>/process` that is not its next recorded row due by now is not known (the pane keeps its identity),
    /// nothing consumed.
    fn unreread(&self,section:&str,op:&str,args:&[u8])->Option<io::Error>{
        let Self::Replay{records,passes,sections,pass,..}=self else{return None};
        let pty=section.strip_prefix("native/pty/").and_then(|rest|rest.strip_suffix("/process")).is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()));
        if op!="process"||!pty{return None}
        sections.front(section).filter(|&index|records[index].op==op&&records[index].args==args&&passes[index]<=*pass).is_none()
            .then(||io::Error::new(io::ErrorKind::Unsupported,format!("capture's helper never asked {section}:{op}")))
    }
    /// A section under a prefix the capture's helper never opened (legacy.rs `unstreamed`): not known, nothing consumed.
    fn unstreamed(&self,section:&str)->Option<io::Error>{
        let Self::Replay{unstreamed,..}=self else{return None};
        unstreamed.iter().any(|prefix|section.starts_with(prefix.as_str())).then(||io::Error::new(io::ErrorKind::Unsupported,format!("capture's helper never opened {section}")))
    }
    fn reject(&mut self,error:io::Error)->io::Error{match self{Self::Replay{fault,..}=>ReplayFault::keep(fault,error),_=>error}}
    fn front(&mut self,section:&str,op:&str,missing:io::ErrorKind,check:&dyn Fn(usize,&Record)->io::Result<()>)->io::Result<usize>{
        let Self::Replay{records,sections,fault,elidable,..}=self else{unreachable!("only replay asks for a recorded effect")};
        if let Some(error)=fault{return Err(error.error())}
        // What the helper asks is served as its section's next row whichever pass asks it (a section is one stream:
        // its order, not another stream's timing, decides); what comes to it (`ready`) waits for its pass there.
        let result=(||{
            let index=loop{
                let index=sections.front(section).ok_or_else(||if missing==io::ErrorKind::Unsupported{io::Error::new(missing,format!("capture has no resource fact {section}:{op}"))}else{exhausted(section,op)})?;
                // A row the replay may leave is left when the helper asks another thing there (another op, other arguments).
                if elidable.contains(&index)&&(records[index].op!=op||check(index,&records[index]).is_err()){sections.pop(section);continue}
                break index
            };
            let record=&records[index];
            if record.op!=op{return Err(io::Error::new(missing,format!("invalid file capture: record {index} on {section}: expected {}, got {op}",record.op)))}
            check(index,record)?;
            if record.error.is_some(){crate::value::failure(&record.output).map_err(|_|unread(section,op))?;}
            Ok(index)
        })();
        // Each error above is worded once, as the replay tools classify it (replay/regress.py).
        result.map_err(|error|ReplayFault::keep(fault,error))
    }
}

impl Tape {
    #[cfg(feature="capture")]
    fn checked(&self)->io::Result<()> {
        if let Some(mode)=&self.0 && let Mode::Replay { fault:Some(error), .. }=&*mode.lock().unwrap() {return Err(error.error())}
        Ok(())
    }
    /// Required resource facts retain structural faults; decoded recorded OS errors remain ordinary results.
    #[inline]
    pub fn fact<T>(&self, section:&str, op:&str, args:Vec<u8>, live:impl FnOnce()->std::io::Result<Vec<u8>>, decode:impl FnOnce(&[u8])->std::io::Result<T>)->std::io::Result<T> {
        #[cfg(feature="capture")]
        let bytes = {
            let mut live = Some(live);
            self.fact_bytes(section, op, args, &mut || live.take().unwrap()())?
        };
        #[cfg(not(feature="capture"))]
        let bytes = { let _ = (section, op, args); live()? };
        self.decoded(section,op,&bytes,decode)
    }

    #[cfg(feature="capture")]
    fn fact_bytes(&self, section:&str, op:&str, args:Vec<u8>, live:&mut dyn FnMut()->std::io::Result<Vec<u8>>)->std::io::Result<Vec<u8>> {
        if let Some(mode)=&self.0 {let mut mode=mode.lock().unwrap();if let Some(error)=mode.unstreamed(section){return Err(error)}if let Some(error)=mode.never_asked(section,op).or_else(||mode.unreread(section,op,&args)){return Err(error)}
        if matches!(*mode,Mode::Replay{..}){mode.verified(section,op,&args);mode.front(section,op,std::io::ErrorKind::Unsupported,&|index,record|sections::check(index,record,section,op,&args))?;}}
        self.call_dyn(section,op,args,live)
    }

    #[cfg(feature="capture")]
    fn reject_decoded(&self, section:&str, op:&str, error:std::io::Error) -> std::io::Error {
        if let Some(mode)=&self.0 {return mode.lock().unwrap().reject(io::Error::new(error.kind(),format!("invalid resource fact {section}:{op}: {error}")))}
        error
    }

    /// Decode a successful raw fact; a malformed recording remains fatal when its caller handles the error.
    #[inline]
    pub fn decoded<T>(&self,section:&str,op:&str,bytes:&[u8],decode:impl FnOnce(&[u8])->std::io::Result<T>)->std::io::Result<T>{
        match decode(bytes) {
            Ok(value)=>Ok(value),Err(error)=>{
                #[cfg(feature="capture")]
                return Err(self.reject_decoded(section, op, error));
                #[cfg(not(feature="capture"))]
                { let _ = (section, op); Err(error) }
            }
        }
    }

    /// Capture resource creation before its first consumer; replay owns only its recorded identity.
    #[inline]
    pub fn descriptor(&self, section:&str, op:&str, args:Vec<u8>, live:impl FnOnce()->std::io::Result<i32>) -> std::io::Result<crate::io::Descriptor> {
        #[cfg(feature="capture")]
        {
            let mut live = Some(live);
            return self.descriptor_dyn(section, op, args, &mut || live.take().unwrap()());
        }
        #[cfg(not(feature="capture"))]
        {
            let _ = (section, op, args);
            let fd = live()?;
            if fd < 0 { return Err(std::io::ErrorKind::InvalidData.into()); }
            Ok(crate::io::Descriptor::Live(fd))
        }
    }

    #[cfg(feature="capture")]
    fn descriptor_dyn(&self, section:&str, op:&str, args:Vec<u8>, live:&mut dyn FnMut()->std::io::Result<i32>) -> std::io::Result<crate::io::Descriptor> {
        let fd=self.fact_bytes(section,op,args,&mut ||{
            let fd=live()?;
            if fd<0{return Err(std::io::ErrorKind::InvalidData.into())}
            Ok(crate::value::signed(i64::from(fd)).encoded())
        })?;
        let fd = self.decoded(section,op,&fd,|bytes|{
            let value=crate::value::read(bytes)?;
            crate::value::view(&value).signed().and_then(|fd|i32::try_from(fd).ok()).filter(|fd|*fd>=0).ok_or_else(||std::io::ErrorKind::InvalidData.into())
        })?;
        Ok(if self.replaying(){crate::io::Descriptor::Recorded{section:section.into(),id:fd}}else{crate::io::Descriptor::Live(fd)})
    }

    /// Whether what happens is kept (a recording reactor's tape).
    pub fn recording(&self) -> bool {
        #[cfg(feature = "capture")]
        return self.0.as_ref().is_some_and(|mode| matches!(*mode.lock().unwrap(), Mode::Record(..)));
        #[cfg(not(feature = "capture"))]
        false
    }

    /// Whether what happens comes from a recording.
    /// Replaying: whether the recording has anything on `section` still to serve. Live: never.
    pub fn holds(&self, section: &str) -> bool {
        #[cfg(feature = "capture")]
        if let Some(mode) = &self.0 && let Mode::Replay { sections, .. } = &*mode.lock().unwrap() { return sections.front(section).is_some() }
        let _ = section;
        false
    }

    pub fn replaying(&self) -> bool {
        #[cfg(feature = "capture")]
        return self.0.as_ref().is_some_and(|mode| matches!(*mode.lock().unwrap(), Mode::Replay { .. }));
        #[cfg(not(feature = "capture"))]
        false
    }
}

impl Tape {
    /// Actual read bytes and errors, shared with upstream System::read. Replay never invokes `live`.
    #[inline]
    pub fn read(&self,section:&str,fd:i32,bytes:&mut [u8],live:impl FnOnce(&mut [u8])->std::io::Result<usize>)->std::io::Result<usize> {
        #[cfg(feature="capture")]
        {
            let mut live = Some(live);
            return self.read_dyn(section, fd, bytes, &mut |b| live.take().unwrap()(b));
        }
        #[cfg(not(feature="capture"))]
        { let _=(section,fd); live(bytes) }
    }

    /// The accepted prefix, not an intended write or reconstructed notification, is the recorded effect.
    #[inline]
    pub fn write(&self,section:&str,fd:i32,bytes:&[u8],live:impl FnOnce(&[u8])->std::io::Result<usize>)->std::io::Result<usize> {
        #[cfg(feature="capture")]
        {
            let mut live = Some(live);
            return self.write_dyn(section, fd, bytes, &mut |b| live.take().unwrap()(b));
        }
        #[cfg(not(feature="capture"))]
        { let _=(section,fd); live(bytes) }
    }
}

#[cfg(feature="capture")]
impl Tape {
    fn read_dyn(&self,section:&str,fd:i32,bytes:&mut [u8],live:&mut dyn FnMut(&mut [u8])->std::io::Result<usize>)->std::io::Result<usize> {
        if self.replaying(){return self.stream(section,"read",fd,bytes)}
        let result=live(bytes);
        self.record_stream(section,"read",fd,bytes,&result);
        result
    }

    fn write_dyn(&self,section:&str,fd:i32,bytes:&[u8],live:&mut dyn FnMut(&[u8])->std::io::Result<usize>)->std::io::Result<usize> {
        if self.replaying(){return self.stream(section,"write",fd,&mut bytes.to_vec())}
        let result=live(bytes);
        self.record_stream(section,"write",fd,bytes,&result);
        result
    }
    fn record_stream(&self,section:&str,op:&str,fd:i32,bytes:&[u8],result:&io::Result<usize>){
        if !self.recording(){return}
        let args=crate::value::map(vec![("fd",crate::value::signed(fd.into())),("length",crate::value::unsigned(bytes.len() as u64))]).encoded();
        let (output,error)=match result {Ok(count)=>(crate::value::bytes(&bytes[..*count]).encoded(),None),Err(error)=>(crate::value::error(error),Some(i32::from(messages::ErrorCode::IO_FAILURE.0)))};
        self.keep(Record{section:section.into(),clock:0,op:op.into(),args,sequence:0,output,error});
    }

    /// Port of upstream system/effects.rs Replay::stream: recorded byte queues tolerate a different buffer size,
    /// check every outgoing byte, and preserve EOF/errors. Recorded descriptors are identities, never OS handles.
    fn stream(&self,section:&str,op:&str,fd:i32,bytes:&mut [u8])->io::Result<usize>{
        self.checked()?;
        let Some(mode)=&self.0 else {unreachable!("replay mode checked")};let mut mode=mode.lock().unwrap();
        let key=(section.into(),fd,op.into());
        let pending=match &*mode{Mode::Replay{streams,..}=>streams.get(&key).is_some_and(|p|!p.is_empty()),_=>unreachable!("replay mode checked")};
        if !pending {
            let index=mode.front(section,op,io::ErrorKind::InvalidData,&|index,record|{
                let args=crate::value::read(&record.args).map_err(|_|unread(section,op))?;let args=crate::value::view(&args);
                if args.get("fd").and_then(crate::value::View::signed)!=Some(fd.into()){return Err(io::Error::new(io::ErrorKind::InvalidData,format!("invalid file capture: record {index} on {section}: descriptor differs")))}
                let length=args.get("length").and_then(crate::value::View::unsigned).ok_or_else(||unread(section,op))?;
                if record.error.is_none(){let output=crate::value::read(&record.output).map_err(|_|unread(section,op))?;let data=crate::value::view(&output).bytes().ok_or_else(||unread(section,op))?;if data.len() as u64>length{return Err(unread(section,op))}}
                Ok(())
            })?;
            mode.pop(section);let Mode::Replay{records,streams,..}=&mut *mode else{unreachable!()};
            let output=crate::value::read(&answer(&records[index])?)?;
            streams.entry(key.clone()).or_default().extend(crate::value::view(&output).bytes().expect("stream bytes checked before consuming"));
        }
        let Mode::Replay{streams,fault,..}=&mut *mode else{unreachable!()};let pending=streams.entry(key).or_default();let count=bytes.len().min(pending.len());
        if op=="write"&&bytes.iter().zip(pending.iter()).take(count).any(|(actual,expected)|actual!=expected){return Err(ReplayFault::keep(fault,io::Error::new(io::ErrorKind::InvalidData,format!("invalid file capture: recorded outside write differs on {section} fd={fd}"))))}
        for (actual,expected) in bytes.iter_mut().zip(pending.iter()).take(count){*actual=*expected}pending.drain(..count);Ok(count)
    }

}

/// The rows of the reactor's own link (its socket, a UDP server's discovery and signals: `link`, `link.<what>`): a
/// replay that does not run the link (its frames are the capture) leaves them.
pub fn linked(section: &str) -> bool {
    section.split(['.','/']).next() == Some("link")
}

/// A row's value as the tape keeps it (the generated SystemValue layout): what `Tape::value` and `Tape::came` record and replay.
#[cfg(feature = "capture")]
pub trait Row: Sized {
    fn row(&self) -> Vec<u8>;
    fn read(bytes: &[u8]) -> Option<Self>;
}

#[cfg(feature = "capture")]
impl Row for () {
    fn row(&self) -> Vec<u8> { Vec::new() }
    fn read(bytes: &[u8]) -> Option<Self> { bytes.is_empty().then_some(()) }
}

#[cfg(feature = "capture")]
impl Row for String {
    fn row(&self) -> Vec<u8> { self.clone().into_bytes() }
    fn read(bytes: &[u8]) -> Option<Self> { String::from_utf8(bytes.to_vec()).ok() }
}

/// Without the capture feature everything is live.
#[cfg(not(feature = "capture"))]
impl Tape {
    pub fn call(&self, _section: &str, _op: &str, _args: Vec<u8>, live: impl FnOnce() -> std::io::Result<Vec<u8>>) -> std::io::Result<Vec<u8>> { live() }
    pub fn command(&self, _section: &str, _command: &messages::api::Command, live: impl FnOnce() -> std::io::Result<Vec<u8>>) -> std::io::Result<Vec<u8>> { live() }
    pub fn value<T>(&self, _section: &str, _op: &str, _args: Vec<u8>, live: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> { live() }
    pub fn came<T>(&self, _section: &str, _op: &str, live: impl FnOnce() -> Option<std::io::Result<T>>) -> std::io::Result<Option<std::io::Result<T>>> { Ok(live()) }
    #[allow(clippy::type_complexity)]
    pub fn ready(&self, _section: &str, _op: &str, live: impl FnOnce() -> Option<(Vec<u8>, std::io::Result<Vec<u8>>)>) -> std::io::Result<Option<(Vec<u8>, std::io::Result<Vec<u8>>)>> { Ok(live()) }
    #[allow(clippy::type_complexity)]
    pub fn ready_among(&self, _reader: Option<&str>, _section: &str, _op: &str, live: impl FnOnce() -> Option<(Vec<u8>, std::io::Result<Vec<u8>>)>) -> std::io::Result<Option<(Vec<u8>, std::io::Result<Vec<u8>>)>> { Ok(live()) }
}

#[cfg(feature = "capture")]
impl Tape {
    /// A tape that keeps everything until it is taken.
    pub fn record() -> Tape {
        Tape(Some(Arc::new(Mutex::new(Mode::Record(Vec::new(), Polled { reactor: None, sections: Default::default() })))))
    }

    /// A recording's rows, each with the pass it was drained after, in their recorded order.
    pub fn replay(rows: Vec<(usize, Record)>) -> Tape {
        let (mut passes, mut records): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        // Producer OS is immutable metadata, not a future I/O result. Older startup contexts omitted it; only
        // direct native failures written by this recorder's error codec can supply it. Physical rows stay intact.
        let platform = (|| -> io::Result<()> {
            let mut producer:Option<String>=None;
            for record in records.iter().filter(|row|row.section.starts_with("native/")&&row.error==Some(i32::from(messages::ErrorCode::IO_FAILURE.0))){
                crate::value::failure(&record.output)?;
                let owned=crate::value::read(&record.output)?;let value=crate::value::view(&owned);
                if value.get("code").and_then(crate::value::View::string).is_none()||value.get("message").and_then(crate::value::View::string).is_none()
                    ||!value.get("errno").is_some_and(|errno|errno.is_null()||errno.signed().is_some()){return Err(io::ErrorKind::InvalidData.into())}
                let os=value.get("os").and_then(crate::value::View::string).filter(|os|matches!(*os,"macos"|"linux")).ok_or(io::ErrorKind::InvalidData)?;
                if producer.as_deref().is_some_and(|previous|previous!=os){return Err(io::Error::new(io::ErrorKind::InvalidData,"conflicting native producer OS metadata"))}
                producer=Some(os.to_owned());
            }
            for record in records.iter_mut().filter(|row|row.section=="native/startup"&&row.op=="context"&&row.error.is_none()){
                let mut owned=crate::value::read(&record.output)?;
                let context=crate::value::view(&owned);
                if let Some(os)=context.get("os"){
                    let os=os.string().filter(|os|matches!(*os,"macos"|"linux")).ok_or(io::ErrorKind::InvalidData)?;
                    if producer.as_deref().is_some_and(|previous|previous!=os){return Err(io::Error::new(io::ErrorKind::InvalidData,"startup context and native producer OS metadata differ"))}
                    producer=Some(os.to_owned());
                }else if let Some(os)=&producer{
                    // Append one typed map field; preserve every existing field and its bytes, including unknowns.
                    if context.fields().is_none(){return Err(io::ErrorKind::InvalidData.into())}
                    let count=owned.nodes[0].number.ok_or(io::ErrorKind::InvalidData)?.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
                    owned.nodes[0].number=Some(count);
                    owned.nodes.extend(crate::value::text("os").nodes);owned.nodes.extend(crate::value::text(os).nodes);
                    record.output=owned.encoded();
                }
            }
            Ok(())
        })();
        let fault=platform.err().map(|error|ReplayFault{kind:error.kind(),message:format!("invalid native producer metadata: {error}")});
        let mut elidable = legacy::split(&mut records, &mut passes);
        elidable.extend(legacy::authenticated(&records));
        let unasked = legacy::unasked(&records, &passes);
        let resampled = legacy::resampled(&unasked);
        let unstreamed = legacy::unstreamed(&records);
        let sections = Sections::new(&records);
        Tape(Some(Arc::new(Mutex::new(Mode::Replay { records, passes, sections, pass: 0, streams: Default::default(), fault, elidable, unasked, resampled, unstreamed, answered: Default::default(), again: None }))))
    }

    /// The pass a replay is in: an asynchronous row (`ready`) is there from the pass it was recorded in.
    pub fn pass(&self, pass: usize) {
        if let Some(mode) = &self.0 && let Mode::Replay { pass: at, .. } = &mut *mode.lock().unwrap() { *at = pass }
    }

    /// Keeps `row` (its clock: nanoseconds on the recording's clock, when it happened; its sequence is the container's).
    pub fn keep(&self, row: Record) {
        if let Some(mode) = &self.0 && let Mode::Record(rows, _) = &mut *mode.lock().unwrap() { rows.push(row) }
    }

    /// A recording reactor's pass ended (the serve loop's, every pass, whether or not its capture still writes): what it
    /// looked for in it and found nothing may come at its next pass's first look (`ready_among`).
    pub fn passed(&self) {
        if let Some(mode) = &self.0 && let Mode::Record(_, polled) = &mut *mode.lock().unwrap() {
            *polled = Polled { reactor: Some(std::thread::current().id()), sections: Default::default() };
        }
    }

    /// What was kept since the last take, in the order it was kept.
    pub fn take(&self) -> Vec<Record> {
        match self.0.as_ref().map(|mode| mode.lock().unwrap()) {
            Some(mut mode) => match &mut *mode { Mode::Record(rows, _) => std::mem::take(rows), Mode::Replay { .. } => Vec::new() },
            None => Vec::new(),
        }
    }

    /// `op` on `section` with `args`: live, what `live` answers (a recording keeps it); a replay's, the recorded answer,
    /// which must be for the same operation with the same arguments (`live` never runs).
    #[inline]
    pub fn call(&self, section: &str, op: &str, args: Vec<u8>, live: impl FnOnce() -> io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
        let mut live = Some(live);
        self.call_dyn(section, op, args, &mut || live.take().unwrap()())
    }

    /// `call` for a command of the API, `op` its number and `args` its params. A replay compares them as it does a link's
    /// (`Schema::same`): on the fields the recording has, so a field appended since then leaves the recording valid.
    pub fn command(&self, section: &str, command: &messages::api::Command, live: impl FnOnce() -> io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
        use messages::api;
        let ((part, id), mut args) = (command.id(), command.encoded());
        let op = id.to_string();
        if let Some(mode) = &self.0 && let Mode::Replay { records, sections, .. } = &*mode.lock().unwrap()
            && let Some(row) = sections.front(section).map(|index| &records[index]).filter(|row| row.op == op)
            && let Some(form) = api::SCHEMA.command((part, id)).map(|command| command.2)
            && api::SCHEMA.same(form, &row.args, &args, |params| api::Command::read(part, id, params).map(|command| command.encoded())) {
            args.clone_from(&row.args);
        }
        self.call(section, &op, args, live)
    }

    fn call_dyn(&self, section: &str, op: &str, args: Vec<u8>, live: &mut dyn FnMut() -> io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
        self.checked()?;
        let Some(mode) = &self.0 else { return live() };
        {let mut mode=mode.lock().unwrap();if matches!(*mode,Mode::Replay{..}){
            if let Some(error)=mode.unstreamed(section).or_else(||mode.never_asked(section,op)){return Err(error)}
            mode.resample(section,op,Some(&args));
            if mode.reask(section,op,&args){return Ok(Vec::new())}
            let index=mode.front(section,op,io::ErrorKind::InvalidData,&|index,record|sections::check(index,record,section,op,&args))?;
            mode.pop(section);let Mode::Replay{records,..}=&mut *mode else{unreachable!()};return answer(&records[index]);
        }}
        let answer = live();
        self.keep(row(section, op, args, &answer));
        answer
    }

    /// `section`'s next asynchronous result (`op`: a job's completion, a thread's answer): recording, `live`'s, kept
    /// when it came; replaying, the recorded one once the replay reached the pass it came in (its arguments with it).
    /// A section is one stream: its rows come in their recorded order, whatever another section has served.
    #[inline]
    pub fn ready(&self, section: &str, op: &str, live: impl FnOnce() -> Option<(Vec<u8>, io::Result<Vec<u8>>)>) -> io::Result<Option<(Vec<u8>, io::Result<Vec<u8>>)>> {
        let mut live = Some(live);
        self.ready_among_dyn(None, section, op, &mut || live.take().unwrap()())
    }

    /// `ready` of a stream that one reader looks at in turn with others (`reader`: the section they are all under):
    /// within its pass a result comes once that reader's results of its kind recorded before it there were taken. The
    /// live reader had not found them all at once: one that arrived while it was busy with another stream it found only
    /// when it looked again later in the pass.
    #[inline]
    pub fn ready_among(&self, reader: Option<&str>, section: &str, op: &str, live: impl FnOnce() -> Option<(Vec<u8>, io::Result<Vec<u8>>)>) -> io::Result<Option<(Vec<u8>, io::Result<Vec<u8>>)>> {
        let mut live = Some(live);
        self.ready_among_dyn(reader, section, op, &mut || live.take().unwrap()())
    }

    fn ready_among_dyn(&self, reader: Option<&str>, section: &str, op: &str, live: &mut dyn FnMut() -> Option<(Vec<u8>, io::Result<Vec<u8>>)>) -> io::Result<Option<(Vec<u8>, io::Result<Vec<u8>>)>> {
        self.checked()?;
        let Some(mode) = &self.0 else { return Ok(live()) };
        {let mut mode=mode.lock().unwrap();mode.resample(section,op,None);
        if let Mode::Replay{records,again,..}=&mut *mode&&section=="native/idle"&&op=="complete"&&let Some(index)=again.take(){let record=&records[index];return Ok(Some((record.args.clone(),answer(record))))}
        if let Mode::Replay { records,passes,sections,pass,.. }=&*mode{
            if sections.front(section).is_none_or(|index|passes[index]>*pass||records[index].op!=op){return Ok(None)}
            if let Some(reader)=reader {
                let index=sections.front(section).expect("checked above");
                let theirs=|row:usize|records[row].section.strip_prefix(reader).is_some_and(|rest|rest.starts_with('/'));
                let earlier=(0..index).rev().take_while(|&row|passes[row]==passes[index])
                    .any(|row|records[row].op==op&&records[row].section!=section&&theirs(row)&&sections.front(&records[row].section).is_some_and(|front|front<=row));
                if earlier{return Ok(None)}
            }
            let index=mode.front(section,op,io::ErrorKind::InvalidData,&|_,_|Ok(()))?;
            mode.pop(section);let Mode::Replay{records,answered,..}=&mut *mode else{unreachable!()};let record=&records[index];
            if section=="native/idle"&&op=="complete"{answered.insert(record.args.clone(),index);}
            return Ok(Some((record.args.clone(),answer(record))));
        }}
        // Recording, a result (a section's operation) looked for in a pass with nothing there is not looked for again until
        // the next one, its section's others still are (a worker's completion, then its join): a result
        // that came meanwhile is taken then, at the pass's first look, where its replay gives it. A pass may look more than
        // once (a part stepped again within it), and the replay cannot tell at which of those looks it came.
        // Only the reactor's own looks (the thread whose passes end, `passed`): its passes are the replay's; a worker thread
        // waiting on a stream of its own has none.
        let reactor=||Some(std::thread::current().id());
        {let mode=mode.lock().unwrap();if let Mode::Record(_, polled)=&*mode&&polled.reactor==reactor()&&polled.sections.contains(&(section.to_owned(),op.to_owned())){return Ok(None)}}
        let Some((args, answer)) = live() else {
            if let Mode::Record(_, polled) = &mut *mode.lock().unwrap() && polled.reactor==reactor() { polled.sections.insert((section.to_owned(), op.to_owned())); }
            return Ok(None)
        };
        self.keep(row(section, op, args.clone(), &answer));
        Ok(Some((args, answer)))
    }

    /// `call` of a value (`Row`): live, what `live` answers; a replay's, the recorded one.
    pub fn value<T: Row>(&self, section: &str, op: &str, args: Vec<u8>, live: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        if !self.replaying() {
            let answer = live();
            self.keep(row(section, op, args, &answer.as_ref().map(Row::row).map_err(|e| io::Error::new(e.kind(),e.to_string()))));
            return answer;
        }
        let bytes = self.call(section, op, args, || unreachable!("replay never runs live I/O"))?;
        T::read(&bytes).ok_or_else(|| unread(section, op))
    }

    /// `ready` of a value (`Row`): `section`'s next asynchronous result, live `live`'s, replaying the recorded one once
    /// the replay reached its pass.
    pub fn came<T: Row>(&self, section: &str, op: &str, live: impl FnOnce() -> Option<io::Result<T>>) -> io::Result<Option<io::Result<T>>> {
        if !self.replaying() {
            let answer = live();
            if let Some(value) = &answer {
                self.keep(row(section, op, Vec::new(), &value.as_ref().map(Row::row).map_err(|e| io::Error::new(e.kind(),e.to_string()))));
            }
            return Ok(answer);
        }
        let Some((_, answer)) = self.ready(section, op, || unreachable!("replay never runs live I/O"))? else { return Ok(None) };
        Ok(Some(match answer { Ok(bytes) => T::read(&bytes).ok_or_else(|| unread(section, op)), Err(error) => Err(error) }))
    }

    /// Replaying: whether `section`'s next `op` row has come (its pass has): a recorded stream's own readiness, what
    /// a read of it would take, whatever the section's other direction (a write the same pass makes first) holds
    /// before it. Live: never.
    pub fn due(&self, section: &str, op: &str) -> bool {
        let Some(mode) = &self.0 else { return false };
        let Mode::Replay { records, passes, sections, pass, .. } = &*mode.lock().unwrap() else { return false };
        sections.rows(section).find(|&index| records[index].op == op).is_some_and(|index| passes[index] <= *pass)
    }

    /// A replay consumed every recorded row.
    pub fn finish(&self) -> io::Result<()> {
        self.checked()?;
        match self.0.as_ref().map(|mode| mode.lock().unwrap()) {
            Some(mut mode) => match &mut *mode { Mode::Replay { records, sections, streams, elidable, .. } => {
                sections.retain(|index| !elidable.contains(&index));
                sections.finish(records)?;
                if let Some(((section,fd,op),pending))=streams.iter().find(|(_,pending)|!pending.is_empty()){
                    return Err(io::Error::new(io::ErrorKind::InvalidData,format!("unconsumed stream: {section} {op} fd={fd} bytes={}",pending.len())))
                }
                Ok(())
            }, Mode::Record(..) => Ok(()) },
            None => Ok(()),
        }
    }

    /// What was kept, as a capture file of its own: for a harness that records without a reactor capture.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let file = captures::file(path)?;
        let mut writer = trace::Writer::new(file, &Header { layer: Layer::Native, wire: 0 })?;
        for (sequence, row) in self.take().into_iter().enumerate() { writer.push(&Record { sequence: sequence as u64, ..row })?; }
        writer.finish().map(drop)
    }
}

#[cfg(feature = "capture")]
fn unread(section: &str, op: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("a tape row of {op} on {section} does not read"))
}

#[cfg(feature = "capture")]
/// The replay asked `section` for more than its recording has: a divergence, worded as one (replay/regress.py).
fn exhausted(section: &str, op: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("invalid file capture: record end on {section}: expected nothing, got {op}; arguments match: false"))
}

/// A row of `op` on `section` (its clock is the pass that drains it).
#[cfg(feature = "capture")]
fn row(section: &str, op: &str, args: Vec<u8>, answer: &io::Result<Vec<u8>>) -> Record {
    let (output, error) = match answer {
        Ok(output) => (output.clone(), None),
        Err(error) => (crate::value::error(error), Some(i32::from(messages::ErrorCode::IO_FAILURE.0))),
    };
    Record { section: section.into(), clock: 0, op: op.into(), args, sequence: 0, output, error }
}

/// A recorded row's answer: its output, or the failure it records as this system's error.
#[cfg(feature = "capture")]
fn answer(record: &Record) -> io::Result<Vec<u8>> {
    match record.error {
        None => Ok(record.output.clone()),
        Some(_) => Err(crate::value::failure(&record.output)?),
    }
}

/// The rows of a tape `save` wrote, or of the files part's own capture file (helpers before the tape went into the
/// reactor's capture: the udp-13 corpus; this reader goes once the replay baseline is past it).
#[cfg(feature = "capture")]
pub fn read(path: &Path) -> io::Result<Vec<Record>> {
    let (header, rows) = trace::read(std::fs::File::open(path)?, captures::LIMIT)?;
    if header != (Header { layer: Layer::Native, wire: 0 }) { return Err(io::Error::new(io::ErrorKind::InvalidData, "not a tape")) }
    Ok(rows)
}

#[cfg(all(test, feature = "capture"))]
#[path = "tape.test.rs"]
mod tests;
