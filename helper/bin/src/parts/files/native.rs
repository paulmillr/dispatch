//! Filesystem work and generated protocol values. One disk worker serves ordinary requests; an archive's extraction
//! (a committing unpack.close) runs on a second, opened with the first extraction (`unpack`), so a listing or read never
//! waits for one and a session that extracts nothing opens only the first, as before.
use files_native::{Stop, Transfers, absolute};
pub(super) use files_native::{kind, revision};
use messages::api::{self, Call};
use std::{collections::{BTreeMap,VecDeque},fs,io,os::unix::{ffi::{OsStrExt,OsStringExt},fs::MetadataExt},path::{Path,PathBuf},sync::{Arc,Mutex}};

pub(super) enum Request { List(PathBuf), Read { path:PathBuf,offset:u64,length:u64,revision:Option<api::FilesRevision> }, Operation(api::command::Files,u64) }
pub(super) enum Answer { List(api::FilesListing), Read(api::FilesRevision,Vec<u8>), Operation(Vec<u8>) }
pub(super) struct Event { pub call:u64,pub result:Result<Answer,String> }
pub(super) struct Native { private:PathBuf,closed:bool,cleanup:Option<u64>,close_error:Option<io::Error>,work:super::work::Worker<Event>,unpack:Option<super::work::Worker<Event>>,queue:VecDeque<(u64,Request)>,busy:bool,unpacking:Option<u64>,serial:u64,calls:BTreeMap<u64,Stop>,stops:BTreeMap<String,Stop>,transfers:Arc<Mutex<Transfers>>,tape:crate::tape::Tape,section:String,access:Arc<std::sync::RwLock<()>> }
impl Native {
    pub fn new(tape:crate::tape::Tape,section:String,access:Arc<std::sync::RwLock<()>>,private:PathBuf)->io::Result<Self> { Ok(Self { private,closed:false,cleanup:None,close_error:None,work:super::work::Worker::new(1,1,tape.clone(),format!("{section}/worker"))?,unpack:None,queue:VecDeque::new(),busy:false,unpacking:None,serial:0,calls:BTreeMap::new(),stops:BTreeMap::new(),transfers:Default::default(),tape,section,access }) }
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
    pub fn descriptor(&self)->Vec<(crate::io::Descriptor,bool)> {self.work.descriptor().into_iter().chain(self.unpack.as_ref().and_then(|unpack|unpack.descriptor())).collect()}
    fn next(&self) -> Option<usize> {
        use api::command::Files as F;
        if self.busy { return None }
        // Preserve transfer command order, even when a new open is queued behind a commit.
        self.queue.iter().position(|(_, request)| self.unpacking.is_none() ||
            !matches!(request, Request::Operation(F::UnpackOpen(_) | F::UnpackWrite(_) | F::UnpackClose(_), _)))
    }
    pub fn pending(&self)->bool { self.next().is_some() }
    pub fn drain(&mut self)->io::Result<Vec<Event>> {
        let mut events=Vec::new();
        self.work.drain(|done| { self.busy = false; self.calls.remove(&done.id); if let Some(value)=done.value { events.push(value); } })?;
        if let Some(unpack)=&mut self.unpack {
            unpack.drain(|done| { self.unpacking = None; self.calls.remove(&done.id); if let Some(value)=done.value { events.push(value); } })?;
        }
        if let Some(index) = self.next() {
            let (call, request) = self.queue.remove(index).unwrap();
            let commit = matches!(&request, Request::Operation(api::command::Files::UnpackClose(p), _) if p.commit);
            let transfers=self.transfers.clone();let tape=self.tape.clone();let stop=self.calls[&call].clone();let section=self.section.clone();let access=self.access.clone();let private=self.private.clone();
            let job=move || Event { call,result:if stop.is_set(){Err(io::ErrorKind::Interrupted.into())}else{run(request,&transfers,&tape,&section,&stop,&access,&private)}.map_err(|e|format!("{}: {e}",code(&e))) };
            if commit {
                if self.unpack.is_none() { self.unpack=Some(super::work::Worker::new(1,1,self.tape.clone(),format!("{}/unpack",self.section))?); }
                self.unpack.as_mut().ok_or(io::ErrorKind::NotConnected)?.submit(call,job).map_err(|_|io::Error::other("file worker admission failed"))?;
                self.unpacking = Some(call);
            } else {
                self.work.submit(call,job).map_err(|_|io::Error::other("file worker admission failed"))?;
                self.busy = true;
            }
        }
        Ok(events)
    }
    pub fn cancel(&mut self,id:u64)->bool{if let Some(stop)=self.calls.remove(&id){stop.set();}let queued=self.queue.iter().any(|(call,_)|*call==id);self.queue.retain(|(call,_)|*call!=id);queued}
    pub fn close(&mut self)->io::Result<bool> {
        self.clear();
        // Client results can be revoked; physical transfer cleanup still belongs to this worker.
        if let Err(error)=self.work.drain_with(|done,_|{
            self.busy = false;
            if Some(done.id)==self.cleanup && let Some(Event{result:Err(error),..})=done.value {self.close_error.get_or_insert_with(||io::Error::other(error));}
        }) {self.close_error.get_or_insert(error);}
        if let Some(unpack)=&mut self.unpack && let Err(error)=unpack.drain_with(|_,_|{ self.unpacking = None; }) {self.close_error.get_or_insert(error);}
        if self.work.failed()? || self.unpack.as_ref().map_or(Ok(false),|unpack|unpack.failed())? {self.close_error.get_or_insert_with(||io::Error::other("file worker ended before cleanup"));}
        if self.close_error.is_none() && self.cleanup.is_none() {
            if self.busy || self.unpacking.is_some(){return Ok(false)}
            self.serial=self.serial.checked_add(1).ok_or_else(||io::Error::other("file job number exhausted"))?;
            let call=self.serial;let transfers=self.transfers.clone();let tape=self.tape.clone();let section=self.section.clone();
            self.work.submit(call,move||Event{call,result:tape.call(&section,"cleanup",crate::value::null().encoded(),||{
                transfers.lock().unwrap().cleanup()?;Ok(Vec::new())
            }).map(Answer::Operation).map_err(|e|format!("{}: {e}",code(&e)))}).map_err(|_|io::Error::other("file cleanup admission failed"))?;
            self.cleanup=Some(call);self.busy=true;return Ok(false)
        }
        if self.close_error.is_none() && self.busy{return Ok(false)}
        if self.close_error.is_none() && self.unpacking.is_some(){return Ok(false)}
        if let Some(unpack)=&mut self.unpack {
            unpack.close()?;
            match unpack.finish() { Ok(false)=>return Ok(false), Ok(true)=>{}, Err(error)=>{self.close_error.get_or_insert(error);} }
        }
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
fn run(request:Request,transfers:&Mutex<Transfers>,tape:&crate::tape::Tape,section:&str,stop:&Stop,access:&std::sync::RwLock<()>,private:&Path)->io::Result<Answer> {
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
        Request::Operation(command,budget)=> {let request=api::Command::Files(command.clone());let bytes=tape.command(section,&request,||{
            use api::command::Files as F;
            if let F::UnpackClose(p) = &command && p.commit {
                return Transfers::commit(transfers, &p.transfer, access);
            }
            let publication=matches!(&command,F::Write(_)|F::Save(_));
            let _guard=if matches!(&command,F::Move(_)) {Some(access.write().map_err(|_|io::Error::other("publication lock poisoned"))?)} else if publication {
                Some(access.try_write().map_err(|e|match e {std::sync::TryLockError::WouldBlock=>io::ErrorKind::WouldBlock.into(),std::sync::TryLockError::Poisoned(_)=>io::Error::other("publication lock poisoned")})?)
            }else{None};
            transfers.lock().unwrap().call(command,stop,budget)
        })?;Ok(Answer::Operation(bytes))}
    }
}

#[test]
fn listing_can_finish_while_an_unpack_is_blocked() {
    use api::command::Files as F;
    let mut native = Native::new(Default::default(), "listing".into(), Default::default(), PathBuf::new()).unwrap();
    let transfers = native.transfers.clone();
    let blocked = transfers.lock().unwrap();
    let unpack = native.run(Request::Operation(F::UnpackClose(api::FilesUnpackCloseParams {
        transfer: "held".into(), commit: true,
    }), 0));
    // Another transfer must stay queued behind the blocked one.
    let queued = native.run(Request::Operation(F::UnpackOpen(Default::default()), 0));
    let listing = native.run(Request::List(std::env::current_dir().unwrap()));
    native.drain().unwrap();
    assert_eq!(native.unpacking, Some(unpack));
    native.drain().unwrap();
    let (fd, write) = native.descriptor().into_iter().next().unwrap();
    crate::io::wait(&[(fd.host().unwrap(), write)], Some(5000));
    let done = native.drain().unwrap();
    drop(blocked);
    assert_eq!(done.len(), 1);
    assert!(done[0].call == listing && matches!(done[0].result, Ok(Answer::List(_))));
    assert!(native.cancel(queued));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !native.close().unwrap() {
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
    }
}
