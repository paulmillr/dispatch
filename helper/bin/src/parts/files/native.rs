//! Filesystem work and generated protocol values. Blocking work stays on one bounded disk worker.
use messages::api::{self, Call, commands};
use std::{collections::{BTreeMap,BTreeSet,VecDeque},fs,io::{self,Read,Write},os::{fd::{AsRawFd,RawFd},unix::{ffi::{OsStrExt,OsStringExt},fs::MetadataExt}},path::{Path,PathBuf},sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}}};
#[path="native/unix.rs"] mod unix;
#[path="native/archive.rs"] mod archive;
#[path="native/tar.rs"] mod tar;
#[path="native/space.rs"] mod space;
#[path="native/operations.rs"] mod operations;

#[derive(Clone,Default)]
struct Stop(Arc<AtomicBool>);
impl Stop { fn set(&self) {self.0.store(true,Ordering::Release)} fn is_set(&self)->bool { self.0.load(Ordering::Acquire) } }
struct Staging { path:PathBuf,target:PathBuf,folder:api::FilesIdentity,parent:api::FilesIdentity }
struct UnpackJob { archive:PathBuf,staging:Staging,policy:api::FilesPolicy,names:BTreeSet<Vec<u8>>,replacements:BTreeMap<Vec<u8>,api::FilesIdentity>,stop:Stop }
pub(super) enum Request { List(PathBuf), Read { path:PathBuf,offset:u64,length:u64,revision:Option<api::FilesRevision> }, Operation(api::command::Files,u64) }
pub(super) enum Answer { List(api::FilesListing), Read(api::FilesRevision,Vec<u8>), Operation(Vec<u8>) }
pub(super) struct Event { pub call:u64,pub result:Result<Answer,String> }
#[derive(Default)]
struct Transfers { swept:bool,packs:BTreeMap<String,PathBuf>,unpacks:BTreeMap<String,UnpackJob> }
pub(super) struct Native { private:PathBuf,closed:bool,cleanup:Option<u64>,close_error:Option<io::Error>,work:super::work::Worker<Event>,queue:VecDeque<(u64,Request)>,busy:bool,serial:u64,calls:BTreeMap<u64,Stop>,stops:BTreeMap<String,Stop>,transfers:Arc<Mutex<Transfers>>,tape:crate::tape::Tape,section:String,access:Arc<std::sync::RwLock<()>> }
impl Native {
    pub fn new(tape:crate::tape::Tape,section:String,access:Arc<std::sync::RwLock<()>>,private:PathBuf)->io::Result<Self> { Ok(Self { private,closed:false,cleanup:None,close_error:None,work:super::work::Worker::new(1,1,tape.clone(),format!("{section}/worker"))?,queue:VecDeque::new(),busy:false,serial:0,calls:BTreeMap::new(),stops:BTreeMap::new(),transfers:Default::default(),tape,section,access }) }
    pub fn run(&mut self,request:Request)->u64 {
        use api::command::Files as F;
        let mut stop=Stop::default();
        if let Request::Operation(command,_)=&request {match command {
            F::Pack(p)=>{self.stops.insert(p.transfer.clone(),stop.clone());}
            F::UnpackOpen(p)=>{self.stops.insert(p.transfer.clone(),stop.clone());}
            F::PackDrop(p)=>{if let Some(active)=self.stops.remove(&p.transfer){active.set();}}
            F::UnpackClose(p)=>{if let Some(active)=self.stops.remove(&p.transfer){if !p.commit {active.set();}else{stop=active;}}}
            _=>{}
        }}
        self.serial+=1;self.calls.insert(self.serial,stop);self.queue.push_back((self.serial,request));self.serial
    }
    pub fn descriptor(&self)->Option<(crate::io::Descriptor,bool)> {self.work.descriptor()}
    pub fn pending(&self)->bool { !self.busy && !self.queue.is_empty() }
    pub fn drain(&mut self)->io::Result<Vec<Event>> {
        let mut events=Vec::new();self.work.drain(|done| { self.busy=false;self.calls.remove(&done.id);if let Some(value)=done.value { events.push(value); } })?;
        if !self.busy && let Some((call,request))=self.queue.pop_front() {
            let transfers=self.transfers.clone();let tape=self.tape.clone();let stop=self.calls[&call].clone();let section=self.section.clone();let access=self.access.clone();let private=self.private.clone();
            self.work.submit(call,move || Event { call,result:if stop.is_set(){Err(io::ErrorKind::Interrupted.into())}else{run(request,&mut transfers.lock().unwrap(),&tape,&section,&stop,&access,&private)}.map_err(|e|format!("{}: {e}",code(&e))) }).map_err(|_|io::Error::other("file worker admission failed"))?;self.busy=true;
        }
        Ok(events)
    }
    pub fn cancel(&mut self,id:u64)->bool{if let Some(stop)=self.calls.remove(&id){stop.set();}let queued=self.queue.iter().any(|(call,_)|*call==id);self.queue.retain(|(call,_)|*call!=id);queued}
    pub fn close(&mut self)->io::Result<bool> {
        self.clear();
        // Client results can be revoked; physical transfer cleanup still belongs to this worker.
        if let Err(error)=self.work.drain_with(|done,_|{
            self.busy=false;
            if Some(done.id)==self.cleanup && let Some(Event{result:Err(error),..})=done.value {self.close_error.get_or_insert_with(||io::Error::other(error));}
        }) {self.close_error.get_or_insert(error);}
        if self.work.failed()?{self.close_error.get_or_insert_with(||io::Error::other("file worker ended before cleanup"));}
        if self.close_error.is_none() && self.cleanup.is_none() {
            if self.busy{return Ok(false)}
            self.serial=self.serial.checked_add(1).ok_or_else(||io::Error::other("file job number exhausted"))?;
            let call=self.serial;let transfers=self.transfers.clone();let tape=self.tape.clone();let section=self.section.clone();
            self.work.submit(call,move||Event{call,result:tape.call(&section,"cleanup",crate::value::null().encoded(),||{
                transfers.lock().unwrap().cleanup()?;Ok(Vec::new())
            }).map(Answer::Operation).map_err(|e|format!("{}: {e}",code(&e)))}).map_err(|_|io::Error::other("file cleanup admission failed"))?;
            self.cleanup=Some(call);self.busy=true;return Ok(false)
        }
        if self.close_error.is_none() && self.busy{return Ok(false)}
        self.work.close()?;
        match self.work.finish() {
            Ok(false)=>Ok(false),
            Ok(true)=>{self.closed=true;self.close_error.take().map_or(Ok(true),Err)},
            Err(error)=>{self.closed=true;Err(error)},
        }
    }
    pub fn clear(&mut self) {for stop in self.calls.values(){stop.set();}self.calls.clear();self.stops.clear();self.queue.clear(); }
}
fn code(e:&io::Error)->&'static str { match e.kind() { io::ErrorKind::NotFound=>"not_found",io::ErrorKind::PermissionDenied=>"permission_denied",io::ErrorKind::InvalidInput=>"invalid_request",io::ErrorKind::AlreadyExists=>"exists",io::ErrorKind::NotADirectory=>"not_directory",io::ErrorKind::IsADirectory=>"is_directory",io::ErrorKind::StaleNetworkFileHandle=>"changed",io::ErrorKind::QuotaExceeded=>"limit",io::ErrorKind::WouldBlock=>"busy",_=>"io" } }
pub(super) fn kind(value:&fs::Metadata)->api::FilesKind { if value.is_file() {api::FilesKind::FILE} else if value.is_dir() {api::FilesKind::DIRECTORY} else if value.file_type().is_symlink() {api::FilesKind::SYMLINK} else {api::FilesKind::OTHER} }
pub(super) fn revision(value:fs::Metadata)->io::Result<api::FilesRevision> {
    let stamp=|s:i64,n:i64| i64::try_from(i128::from(s)*1_000_000_000+i128::from(n)).map_err(|_|io::Error::other("file time is out of range"));
    Ok(api::FilesRevision {kind:kind(&value),size:value.len(),device:value.dev(),inode:value.ino(),modified_ns:stamp(value.mtime(),value.mtime_nsec())?,changed_ns:stamp(value.ctime(),value.ctime_nsec())?})
}
fn absolute(path:&Path)->io::Result<()> { if !path.is_absolute() {return Err(io::ErrorKind::InvalidInput.into())} Ok(()) }
fn list(path:&Path)->io::Result<api::FilesListing> {
    absolute(path)?;let before=fs::metadata(path)?;if !before.is_dir() {return Err(io::ErrorKind::NotADirectory.into())}
    let mut names=fs::read_dir(path)?.map(|entry|entry.map(|e|e.file_name())).collect::<io::Result<Vec<_>>>()?;names.sort();
    // One past what a listing carries (files.rs `bounded` cuts it there and says so): no stat of the rest.
    names.truncate(super::ENTRIES+1);
    let mut entries=Vec::new();
    for name in names {let path=path.join(&name);let m=match fs::symlink_metadata(&path) {Ok(m)=>m,Err(e) if e.kind()==io::ErrorKind::NotFound=>continue,Err(e)=>return Err(e)};let kind=kind(&m);
        let target=if kind==api::FilesKind::SYMLINK {fs::metadata(&path).ok().map(|m|self::kind(&m))} else {None};
        entries.push(api::FilesEntry {name:name.into_vec(),kind,size:if m.is_dir(){0}else{m.len()},modified:(i128::from(m.mtime())*1_000_000_000+i128::from(m.mtime_nsec())).clamp(i64::MIN.into(),i64::MAX.into()) as i64,target,identity:Some(api::FilesIdentity {device:m.dev(),inode:m.ino()})});
    }
    let after=fs::metadata(path)?;if before.dev()!=after.dev() || before.ino()!=after.ino() {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
    Ok(api::FilesListing {entries,identity:Some(api::FilesIdentity {device:before.dev(),inode:before.ino()})})
}
fn run(request:Request,transfers:&mut Transfers,tape:&crate::tape::Tape,section:&str,stop:&Stop,access:&std::sync::RwLock<()>,private:&Path)->io::Result<Answer> {
    match request {
        Request::List(path)=>{let args=crate::value::bytes(path.as_os_str().as_bytes()).encoded();let bytes=tape.call(section,"list",args,||Ok(list(&path)?.encoded()))?;Ok(Answer::List(api::FilesListing::decode(&bytes).ok_or(io::ErrorKind::InvalidData)?))}
        Request::Read {path,offset,length,revision:guard}=>{
            absolute(&path)?;if offset>i64::MAX as u64 {return Err(io::ErrorKind::InvalidInput.into())}
            let args=crate::value::list(vec![crate::value::bytes(path.as_os_str().as_bytes()),crate::value::unsigned(offset),crate::value::unsigned(length),crate::value::bytes(&guard.as_ref().map(|r|r.encoded()).unwrap_or_default())]).encoded();
            let bytes=tape.call(section,"read",args,||{use std::os::unix::fs::FileExt;let file=super::source::open(&path,Some(private)).map_err(|error|io::Error::new(error.kind(),format!("{}: {error}",path.display())))?;let before=revision(file.metadata()?)?;
                if before.kind!=api::FilesKind::FILE {return Err(if before.kind==api::FilesKind::DIRECTORY {io::ErrorKind::IsADirectory} else {io::ErrorKind::InvalidInput}.into())}
                if guard.as_ref().is_some_and(|g|g!=&before) {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
                let mut bytes=vec![0;length.min(before.size.saturating_sub(offset)) as usize];let mut at=0;loop {if at==bytes.len(){break}match file.read_at(&mut bytes[at..],offset+at as u64){Ok(0)=>break,Ok(n)=>at+=n,Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,Err(e)=>return Err(e)}}bytes.truncate(at);
                if before!=revision(file.metadata()?)? {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
                Ok(crate::value::list(vec![crate::value::bytes(&before.encoded()),crate::value::bytes(&bytes)]).encoded())})?;
            let value=crate::value::read(&bytes)?;let values=crate::value::view(&value).array().ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();if values.len()!=2 {return Err(io::ErrorKind::InvalidData.into())}
            Ok(Answer::Read(api::FilesRevision::decode(values[0].bytes().ok_or(io::ErrorKind::InvalidData)?).ok_or(io::ErrorKind::InvalidData)?,values[1].bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec()))
        }
        Request::Operation(command,budget)=> {let request=api::Command::Files(command.clone());let args=request.encoded();let name=request.id().1.to_string();let bytes=tape.call(section,&name,args,||{
            use api::command::Files as F;
            let publication=matches!(&command,F::Write(_))||matches!(&command,F::UnpackClose(p) if p.commit);
            let _guard=if matches!(&command,F::Move(_)) {Some(access.write().map_err(|_|io::Error::other("publication lock poisoned"))?)} else if publication {
                Some(access.try_write().map_err(|e|match e {std::sync::TryLockError::WouldBlock=>io::ErrorKind::WouldBlock.into(),std::sync::TryLockError::Poisoned(_)=>io::Error::other("publication lock poisoned")})?)
            }else{None};
            transfers.call(command,stop,budget)
        })?;Ok(Answer::Operation(bytes))}
    }
}
fn encoded<C:Call>(value:C::Result)->Vec<u8>{let mut bytes=Vec::new();C::write_result(&value,&mut bytes);bytes}
fn path(bytes:Vec<u8>)->io::Result<PathBuf>{let p=PathBuf::from(std::ffi::OsString::from_vec(bytes));absolute(&p)?;Ok(p)}
fn nonce()->io::Result<String>{let mut bytes=[0;16];fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;Ok(bytes.iter().map(|b|format!("{b:02x}")).collect())}
