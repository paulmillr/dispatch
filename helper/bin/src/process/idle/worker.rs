//! One physical idle inspector; clients retain their own completion ids through cancellation and teardown.
use super::{Jobs,blocking_job,check};
use crate::{parts::work::Executor,process::{self,Snapshot},tape::Tape,value};
use messages::api::SshProcess;
use std::{collections::{BTreeMap,VecDeque},io,os::fd::{AsRawFd,RawFd},sync::atomic::{AtomicBool,Ordering}};

pub(crate) struct Observation {pub sample:Snapshot,pub idle:bool,pub job:Option<u32>}
type Answer=io::Result<Observation>;
/// `shared`: a periodic display check, which may read the process table a sample's other checks read (process::table);
/// a decision (a close, a dismissal) reads its own.
struct Request{id:u64,owner:SshProcess,shared:bool}
pub(crate) struct Worker{
    tape:Tape,section:String,worker:Option<Executor<io::Result<Vec<u8>>>>,descriptor:Option<crate::io::Descriptor>,
    queued:VecDeque<Request>,pending:Option<Request>,answers:BTreeMap<u64,Answer>,serial:u64,closing:bool,joined:bool,
}
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}
fn stopped(stop:&AtomicBool)->io::Result<()>{if stop.load(Ordering::Acquire){Err(io::ErrorKind::Interrupted.into())}else{Ok(())}}
fn inspect(owner:&SshProcess,shared:bool,stop:&AtomicBool)->io::Result<Vec<u8>>{
    stopped(stop)?;let uid=process::uid();let before=process::raw(owner.pid)?;
    if before.uid!=uid{
        let after=process::raw(owner.pid)?;
        return Ok(value::map(vec![("uid",value::unsigned(uid.into())),("before",value::bytes(&process::encode(&before))),
            ("after",value::bytes(&process::encode(&after)))]).encoded())
    }
    stopped(stop)?;let arguments=process::arguments(&before.process)?;
    stopped(stop)?;let jobs=super::jobs(&before,shared)?;
    stopped(stop)?;let after=process::raw(owner.pid)?;
    Ok(value::map(vec![("uid",value::unsigned(uid.into())),("before",value::bytes(&process::encode(&before))),
        ("arguments",value::list(arguments.iter().map(|arg|value::text(arg)).collect())),
        ("jobs",value::bytes(&jobs.encode())),("after",value::bytes(&process::encode(&after)))]).encoded())
}
fn answer(owner:&SshProcess,bytes:&[u8])->Answer{
    let bytes=value::read(bytes)?;let row=value::view(&bytes);
    let field=|key|row.get(key).ok_or_else(invalid);
    let uid=field("uid")?.unsigned().ok_or_else(invalid)?;
    let before=process::decode(field("before")?.bytes().ok_or_else(invalid)?)?;
    let after=process::decode(field("after")?.bytes().ok_or_else(invalid)?)?;
    if before.process!=*owner||before!=after{return Err(io::ErrorKind::NotFound.into())}
    if u64::from(before.uid)!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
    let arguments=field("arguments")?.array().ok_or_else(invalid)?.map(|v|v.string().map(str::to_owned).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?;
    let jobs=Jobs::decode(field("jobs")?.bytes().ok_or_else(invalid)?)?;
    let idle=check(&before,&arguments,&jobs);
    let job=(!idle).then(||blocking_job(&before,&arguments,&jobs)).flatten();
    Ok(Observation{sample:before,idle,job})
}
impl Worker{
    pub fn new(tape:Tape,section:String)->Self{Self{tape,section,worker:None,descriptor:None,queued:VecDeque::new(),pending:None,answers:BTreeMap::new(),serial:0,closing:false,joined:false}}
    pub fn id(&mut self)->u64{self.serial=self.serial.checked_add(1).expect("idle observation id exhausted");self.serial}
    /// How many inspections were asked so far (a test's count).
    #[cfg(test)]
    pub fn asked(&self)->u64{self.serial}
    pub fn submit(&mut self,id:u64,owner:SshProcess)->io::Result<()>{self.queue(id,owner,false)}
    /// A periodic display check (Native::inspect): it shares the sample's process table.
    pub fn sample(&mut self,id:u64,owner:SshProcess)->io::Result<()>{self.queue(id,owner,true)}
    fn queue(&mut self,id:u64,owner:SshProcess,shared:bool)->io::Result<()>{
        if self.closing{return Err(io::ErrorKind::BrokenPipe.into())}
        if self.pending.as_ref().is_some_and(|p|p.id==id)||self.queued.iter().any(|p|p.id==id)||self.answers.contains_key(&id){return Err(io::ErrorKind::AlreadyExists.into())}
        self.queued.push_back(Request{id,owner,shared});Ok(())
    }
    pub fn take(&mut self,id:u64)->Option<io::Result<(Snapshot,bool)>>{
        self.take_display(id).map(|result|result.map(|reply|(reply.sample,reply.idle)))
    }
    pub(crate) fn take_display(&mut self,id:u64)->Option<Answer>{self.answers.remove(&id)}
    pub(crate) fn replaying(&self)->bool{self.tape.replaying()}
    #[cfg(test)]
    pub(crate) fn fixture_reply(&mut self,id:u64,result:io::Result<(Snapshot,bool)>){
        self.fixture_complete(id,result.map(|(sample,idle)|Observation{sample,idle,job:None}));
    }
    #[cfg(test)]
    fn fixture_complete(&mut self,id:u64,result:Answer){
        let at=self.queued.iter().position(|request|request.id==id&&request.shared).expect("queued periodic observation");
        self.queued.remove(at);
        assert!(self.answers.insert(id,result).is_none());
    }
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn fixture_observation(&mut self,id:u64,owner:SshProcess,bytes:Vec<u8>){
        self.fixture_complete(id,answer(&owner,&bytes));
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{if !self.joined&&(self.pending.is_some()||self.closing){self.descriptor.clone().map(|fd|vec![(fd,false)]).unwrap_or_default()}else{Vec::new()}}
    pub fn step(&mut self)->io::Result<()>{
        let ready=if self.pending.is_some(){self.tape.ready(&self.section,"complete",||{
            let worker=self.worker.as_mut()?;let mut output=None;
            let drained=worker.drain_with(|completion,_|output=Some(completion.value.unwrap_or_else(||Err(io::ErrorKind::Interrupted.into()))));
            match drained{Err(error)=>Some((self.pending.as_ref()?.owner.encoded(),Err(error))),Ok(())=>output.map(|result|(self.pending.as_ref().expect("owned idle request").owner.encoded(),result))}
        })}else{Ok(None)};
        let ready=match ready{Ok(ready)=>ready,Err(error)=>{
            // Replay has no physical worker. Settle every admitted caller before its close barrier.
            if self.tape.replaying(){self.closing=true;for request in self.pending.take().into_iter().chain(self.queued.drain(..)){
                self.answers.insert(request.id,Err(io::Error::new(error.kind(),error.to_string())));
            }}
            return Err(error)
        }};
        if let Some((args,result))=ready{
            let request=self.pending.take().ok_or_else(invalid)?;
            if args!=request.owner.encoded(){self.answers.insert(request.id,Err(invalid()));return Err(invalid())}
            self.answers.insert(request.id,result.and_then(|bytes|answer(&request.owner,&bytes)));
        }
        if !self.closing&&self.pending.is_none()&&let Some(request)=self.queued.pop_front(){
            // Starting a physical observation is explicit, so an older capture without these facts fails here
            // instead of leaving a replay-only worker waiting forever for a completion it never recorded.
            let start=(||->io::Result<()>{
            let reply=self.tape.call(&self.section,"request",request.owner.encoded(),||Ok(Vec::new()))?;
            if !reply.is_empty(){return Err(invalid())}
            if self.descriptor.is_none(){
                self.descriptor=Some(self.tape.descriptor(&format!("{}/resource",self.section),"open",Vec::new(),||{let worker=Executor::new(1,1)?;let fd=worker.as_raw_fd();self.worker=Some(worker);Ok(fd)})?);
            }
            if !self.tape.replaying(){
                let (owner,shared)=(request.owner.clone(),request.shared);
                self.worker.as_mut().unwrap().submit_cancellable(request.id,move|stop|inspect(&owner,shared,&stop)).map_err(|_|io::ErrorKind::WouldBlock)?;
            }
            Ok(())})();
            if let Err(error)=start{self.answers.insert(request.id,Err(io::Error::new(error.kind(),error.to_string())));return Err(error)}
            self.pending=Some(request);
        }
        Ok(())
    }
    pub fn close(&mut self){
        self.closing=true;
        for request in self.queued.drain(..){self.answers.insert(request.id,Err(io::ErrorKind::Interrupted.into()));}
        if let Some(worker)=&mut self.worker{worker.close()}
    }
    pub fn finished(&mut self)->io::Result<bool>{
        self.step()?;
        if self.pending.is_some(){return Ok(false)}
        if self.descriptor.is_none(){return Ok(true)}
        if !self.joined&&let Some((_,result))=self.tape.ready(&self.section,"joined",||{
            match self.worker.as_mut()?.finish(){Ok(false)=>None,Ok(true)=>Some((Vec::new(),Ok(Vec::new()))),Err(error)=>Some((Vec::new(),Err(error)))}
        })?{self.joined=true;result?;}
        if self.joined&&let Some(descriptor)=self.descriptor.take(){self.tape.call(&format!("{}/resource",self.section),"close",value::signed(descriptor.id().into()).encoded(),||{self.worker.take();Ok(Vec::new())})?;}
        Ok(self.joined)
    }
}
