//! Retained bounded Herdr startup lock, on the shared blocking executor rather than the reactor.
use crate::{parts::{work::Executor,chat::write::native},tape::Tape,value};
use std::{fs::File,io,os::{fd::AsRawFd,unix::fs::MetadataExt},path::{Path,PathBuf},sync::atomic::Ordering,time::{Duration,Instant}};


pub(super) struct Lock {
    tape:Tape,section:String,worker:Option<Executor<io::Result<File>>>,descriptor:Option<crate::io::Descriptor>,held:Option<File>,pending:bool,
    acquired:bool,closing:bool,joined:bool,
}
impl Lock {
    pub fn start(path:PathBuf,tape:Tape,section:String,wait:Duration)->io::Result<Self>{
        let mut owner=Self{tape:tape.clone(),section:section.clone(),worker:None,descriptor:None,held:None,pending:true,acquired:false,closing:false,joined:false};
        let args=value::map(vec![("path",value::bytes(path.as_os_str().as_encoded_bytes())),("wait",value::unsigned(wait.as_millis().try_into().map_err(|_|io::ErrorKind::InvalidInput)?))]).encoded();
        tape.call(&section,"lock",args,||{
            let mut worker=Executor::new(1,1)?;
            worker.submit_cancellable(1,move|cancelled|{
                let parent=native::private(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                if parent.metadata()?.mode()&0o077!=0{return Err(io::ErrorKind::PermissionDenied.into())}
                let name=path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                let file=match native::open(&parent,name,Some(0o600)){Ok(file)=>file,Err(error)if error.kind()==io::ErrorKind::AlreadyExists=>native::open(&parent,name,None)?,Err(error)=>return Err(error)};
                let metadata=file.metadata()?;
                if !metadata.is_file()||metadata.uid()!=crate::process::uid()||metadata.mode()&0o077!=0||metadata.nlink()!=1||metadata.len()!=0{return Err(io::ErrorKind::PermissionDenied.into())}
                let deadline=Instant::now()+wait;
                loop{
                    if cancelled.load(Ordering::Acquire){return Err(io::ErrorKind::Interrupted.into())}
                    if Instant::now()>=deadline{return Err(io::ErrorKind::TimedOut.into())}
                    unsafe extern "C"{fn flock(fd:i32,operation:i32)->i32;}
                    // Retained advisory-lock policy: LOCK_EX|LOCK_NB, twenty-millisecond worker retry.
                    if unsafe{flock(file.as_raw_fd(),2|4)}==0{return Ok(file)}
                    let error=io::Error::last_os_error();
                    if !matches!(error.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted){return Err(error)}
                    std::thread::sleep(Duration::from_millis(20));
                }
            }).map_err(|error|io::Error::other(format!("Herdr startup worker: {error:?}")))?;
            owner.worker=Some(worker);Ok(Vec::new())
        })?;
        owner.descriptor=Some(tape.descriptor(&format!("{section}/resource"),"open",Vec::new(),||Ok(owner.worker.as_ref().ok_or(io::ErrorKind::InvalidData)?.as_raw_fd()))?);
        Ok(owner)
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.descriptor.iter().cloned().map(|fd|(fd,false)).collect()}
    pub fn step(&mut self)->io::Result<bool>{
        if self.pending{
            let held=&mut self.held;
            if let Some((args,result))=self.tape.ready(&self.section,"locked",||{
                let worker=self.worker.as_mut()?;let mut completed=None;
                if let Err(error)=worker.drain_with(|row,_|{
                    completed=Some(match row.value{Some(Ok(file))=>{*held=Some(file);Ok(Vec::new())},Some(Err(error))=>Err(error),None=>Err(io::ErrorKind::Interrupted.into())});
                }){return Some((Vec::new(),Err(error)))}
                completed.map(|result|(Vec::new(),result))
            })?{
                if !args.is_empty(){return Err(io::ErrorKind::InvalidData.into())}
                self.pending=false;result?;self.acquired=true;
            }
        }
        Ok(self.acquired)
    }
    pub fn close(&mut self)->io::Result<()> {
        if !self.closing{
            self.tape.call(&self.section,"unlock",Vec::new(),||{self.held=None;if let Some(worker)=&mut self.worker{worker.close()}Ok(Vec::new())})?;
            self.closing=true;self.acquired=false;
        }Ok(())
    }
    pub fn finished(&mut self)->io::Result<bool>{
        if !self.closing{return Ok(false)}
        // A lock acquired concurrently with cancellation still has its real completion recorded, then is released.
        if self.pending{let result=self.step();self.held=None;if let Err(error)=result{if self.pending{return Err(error)}}self.acquired=false;}
        let mut failure=None;
        if !self.joined&&let Some((_,result))=self.tape.ready(&self.section,"joined",||{
            match self.worker.as_mut()?.finish(){Ok(false)=>None,Ok(true)=>Some((Vec::new(),Ok(Vec::new()))),Err(error)=>Some((Vec::new(),Err(error)))}
        })?{self.joined=true;failure=result.err();}
        if self.joined&&let Some(descriptor)=&self.descriptor{self.tape.call(&format!("{}/resource",self.section),"close",value::signed(descriptor.id().into()).encoded(),||{self.worker.take();Ok(Vec::new())})?;self.descriptor=None;}
        if let Some(error)=failure{return Err(error)}
        Ok(self.joined)
    }
}

/// One bounded physical registration operation, with the same completion/join boundary as the startup lock.
struct Work {
    tape:Tape,section:String,worker:Option<Executor<io::Result<Vec<u8>>>>,descriptor:Option<crate::io::Descriptor>,
    pending:bool,result:Option<io::Result<Vec<u8>>>,closing:bool,joined:bool,
}
impl Work {
    fn new(tape:Tape,section:String,args:Vec<u8>,run:impl FnOnce()->io::Result<Vec<u8>>+Send+'static)->io::Result<Self>{
        let mut worker=None;
        tape.call(&section,"request",args,||{
            let mut jobs=Executor::new(1,1)?;
            jobs.submit(1,run).map_err(|error|io::Error::other(format!("Herdr registration worker: {error:?}")))?;
            worker=Some(jobs);Ok(Vec::new())
        })?;
        let descriptor=Some(tape.descriptor(&format!("{section}/resource"),"open",Vec::new(),||Ok(worker.as_ref().ok_or(io::ErrorKind::InvalidData)?.as_raw_fd()))?);
        Ok(Self{tape,section,worker,descriptor,pending:true,result:None,closing:false,joined:false})
    }
    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.descriptor.iter().cloned().map(|fd|(fd,false)).collect()}
    fn close(&mut self){if !self.closing{self.closing=true;if let Some(worker)=&mut self.worker{worker.close();}}}
    fn step(&mut self)->io::Result<Option<io::Result<Vec<u8>>>>{
        if self.pending&&let Some((args,result))=self.tape.ready(&self.section,"complete",||{
            let worker=self.worker.as_mut()?;let mut result=None;
            if let Err(error)=worker.drain_with(|row,_|result=Some(row.value.unwrap_or_else(||Err(io::ErrorKind::Interrupted.into())))){return Some((Vec::new(),Err(error)))}
            if result.is_none()&&worker.failed(){result=Some(Err(io::Error::other("Herdr registration worker ended before its completion")));}
            result.map(|result|(Vec::new(),result))
        })?{
            if !args.is_empty(){return Err(io::ErrorKind::InvalidData.into())}
            self.pending=false;self.result=Some(result);self.close();
        }
        if self.closing&&!self.joined&&let Some((args,result))=self.tape.ready(&self.section,"joined",||{
            match self.worker.as_mut()?.finish(){Ok(false)=>None,Ok(true)=>Some((Vec::new(),Ok(Vec::new()))),Err(error)=>Some((Vec::new(),Err(error)))}
        })?{
            if !args.is_empty(){return Err(io::ErrorKind::InvalidData.into())}
            self.joined=true;if let Err(error)=result{self.result=Some(Err(error));}
        }
        if self.joined&&let Some(descriptor)=&self.descriptor{self.tape.call(&format!("{}/resource",self.section),"close",value::signed(descriptor.id().into()).encoded(),||{self.worker.take();Ok(Vec::new())})?;self.descriptor=None;}
        Ok(if self.joined{self.result.take()}else{None})
    }
}

use super::{config::Config,endpoint::Endpoint};
use std::io::Read;
enum Operation{Nonce,Publish(String),Read(String)}
pub(super) struct Registration{
    storage:PathBuf,config:Config,endpoint:Option<Endpoint>,uid:u32,tape:Tape,section:String,
    operation:Operation,work:Work,closing:bool,
}
impl Registration{
    pub fn save(storage:PathBuf,config:Config,endpoint:Endpoint,uid:u32,tape:Tape,section:String)->io::Result<Self>{
        let work=Work::new(tape.clone(),format!("{section}/nonce"),value::unsigned(32).encoded(),||{
            let mut bytes=[0;32];File::open("/dev/urandom")?.read_exact(&mut bytes)?;Ok(value::bytes(&bytes).encoded())
        })?;
        Ok(Self{storage,config,endpoint:Some(endpoint),uid,tape,section,operation:Operation::Nonce,work,closing:false})
    }
    pub fn read(storage:PathBuf,key:String,config:Config,uid:u32,tape:Tape,section:String)->io::Result<Self>{
        let token=key.strip_prefix("herdr/").filter(|token|token.len()==64&&token.bytes().all(|byte|byte.is_ascii_digit()||(b'a'..=b'f').contains(&byte))).ok_or(io::ErrorKind::NotFound)?;
        let path=storage.join(format!("herdr-{token}"));let args=value::bytes(path.as_os_str().as_encoded_bytes()).encoded();
        let work=Work::new(tape.clone(),format!("{section}/read"),args,move||{
            let parent=native::pinned(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            let mut file=native::open(&parent,path.file_name().ok_or(io::ErrorKind::InvalidInput)?,None)?;
            let before=stamp(&file.metadata()?);let mut bytes=Vec::new();file.by_ref().take(16385).read_to_end(&mut bytes)?;
            Ok(value::map(vec![("before",before),("after",stamp(&file.metadata()?)),("bytes",value::bytes(&bytes))]).encoded())
        })?;
        Ok(Self{storage,config,endpoint:None,uid,tape,section,operation:Operation::Read(key),work,closing:false})
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.work.descriptors()}
    pub fn close(&mut self){self.closing=true;self.work.close();}
    pub fn finished(&self)->bool{self.work.joined&&self.work.descriptor.is_none()}
    pub fn step(&mut self)->io::Result<Option<io::Result<(String,Config,Endpoint)>>>{
        let Some(result)=self.work.step()?else{return Ok(None)};
        if self.closing{return Ok(Some(Err(io::ErrorKind::Interrupted.into())))}
        let bytes=match result{Ok(bytes)=>bytes,Err(error)=>return Ok(Some(Err(error)))};
        match &self.operation{
            Operation::Nonce=>{
                let row=value::read(&bytes)?;let nonce=value::view(&row).bytes().filter(|bytes|bytes.len()==32).ok_or(io::ErrorKind::InvalidData)?;
                let token=nonce.iter().map(|byte|format!("{byte:02x}")).collect::<String>();let key=format!("herdr/{token}");
                let path=self.storage.join(format!("herdr-{token}"));let endpoint=self.endpoint.as_ref().expect("registration has its verified endpoint");
                let record=value::map(vec![("socket",value::bytes(endpoint.path.as_os_str().as_encoded_bytes())),("session",value::text(&self.config.session)),("directory",value::bytes(self.config.directory.as_os_str().as_encoded_bytes())),("uid",value::unsigned(self.uid.into())),("device",value::unsigned(endpoint.device)),("inode",value::unsigned(endpoint.inode)),("server",value::bytes(&endpoint.server.encoded()))]).encoded();
                if record.len()>16384{return Ok(Some(Err(io::ErrorKind::InvalidData.into())))}
                let args=value::map(vec![("path",value::bytes(path.as_os_str().as_encoded_bytes())),("bytes",value::bytes(&record))]).encoded();
                self.work=Work::new(self.tape.clone(),format!("{}/publish",self.section),args,move||{
                    let parent=native::private(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;let m=parent.metadata()?;
                    if m.mode()&0o077!=0{return Err(io::ErrorKind::PermissionDenied.into())}
                    crate::parts::chat::write::write(&path,&record,0o600,crate::parts::chat::write::Expected::Absent,Some(crate::parts::chat::write::FileIdentity{device:m.dev(),inode:m.ino()}),None)?;
                    Ok(Vec::new())
                })?;self.operation=Operation::Publish(key);Ok(None)
            },
            Operation::Publish(key)=>Ok(Some(Ok((key.clone(),self.config.clone(),self.endpoint.clone().expect("published endpoint"))))),
            Operation::Read(key)=>{
                let loaded=(||->io::Result<(String,Config,Endpoint)>{
                    let row=value::read(&bytes)?;let row=value::view(&row);
                    let before=row.get("before").ok_or(io::ErrorKind::InvalidData)?;let after=row.get("after").ok_or(io::ErrorKind::InvalidData)?;
                    let data=row.get("bytes").and_then(value::View::bytes).ok_or(io::ErrorKind::InvalidData)?;
                    let fields=["device","inode","mode","uid","links","size"];
                    for field in fields{let first=before.get(field).and_then(value::View::unsigned).ok_or(io::ErrorKind::InvalidData)?;let last=after.get(field).and_then(value::View::unsigned).ok_or(io::ErrorKind::InvalidData)?;if first!=last{return Err(io::ErrorKind::PermissionDenied.into())}}
                    for field in ["modified","nanos","changed","cnanos"]{let first=before.get(field).and_then(value::View::signed).ok_or(io::ErrorKind::InvalidData)?;let last=after.get(field).and_then(value::View::signed).ok_or(io::ErrorKind::InvalidData)?;if first!=last{return Err(io::ErrorKind::PermissionDenied.into())}}
                    let mode=before.get("mode").and_then(value::View::unsigned).ok_or(io::ErrorKind::InvalidData)?;
                    if mode&0o170000!=0o100000||mode&0o077!=0||before.get("uid").and_then(value::View::unsigned)!=Some(self.uid.into())||before.get("links").and_then(value::View::unsigned)!=Some(1)||before.get("size").and_then(value::View::unsigned)!=Some(data.len() as u64)||data.len()>16384{return Err(io::ErrorKind::PermissionDenied.into())}
                    let record=value::read(data)?;let record=value::view(&record);
                    if record.get("uid").and_then(value::View::unsigned)!=Some(self.uid.into()){return Err(io::ErrorKind::PermissionDenied.into())}
                    let path=|name|->io::Result<PathBuf>{use std::os::unix::ffi::OsStringExt;let bytes=record.get(name).and_then(value::View::bytes).ok_or(io::ErrorKind::InvalidData)?;let path=PathBuf::from(std::ffi::OsString::from_vec(bytes.into()));if path.is_absolute(){Ok(path)}else{Err(io::ErrorKind::InvalidData.into())}};
                    let server=messages::api::SshProcess::decode(record.get("server").and_then(value::View::bytes).ok_or(io::ErrorKind::InvalidData)?).ok_or(io::ErrorKind::InvalidData)?;
                    let mut config=self.config.clone();config.socket=path("socket")?;config.directory=path("directory")?;config.session=record.get("session").and_then(value::View::string).ok_or(io::ErrorKind::InvalidData)?.into();config.program=PathBuf::from(&server.executable);
                    let endpoint=Endpoint{path:config.socket.clone(),device:record.get("device").and_then(value::View::unsigned).ok_or(io::ErrorKind::InvalidData)?,inode:record.get("inode").and_then(value::View::unsigned).ok_or(io::ErrorKind::InvalidData)?,server,parent:None};
                    Ok((key.clone(),config,endpoint))
                })();Ok(Some(loaded))
            },
        }
    }
}
fn stamp(metadata:&std::fs::Metadata)->messages::api::SystemValue{
    value::map(vec![("device",value::unsigned(metadata.dev())),("inode",value::unsigned(metadata.ino())),("mode",value::unsigned(metadata.mode().into())),("uid",value::unsigned(metadata.uid().into())),("links",value::unsigned(metadata.nlink())),("size",value::unsigned(metadata.len())),("modified",value::signed(metadata.mtime())),("nanos",value::signed(metadata.mtime_nsec())),("changed",value::signed(metadata.ctime())),("cnanos",value::signed(metadata.ctime_nsec()))])
}
