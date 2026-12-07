//! Upstream foreground launcher release, after the frontend confirms topology import.
use crate::{process::{self,discovery::worker::Worker},tape::Tape,value::{self,View}};
use messages::api;
use std::{io,path::Path,sync::atomic::{AtomicBool,Ordering},time::{Duration,Instant}};

struct Identity {owner:api::SshProcess,client:api::SshProcess,server:api::SshProcess}
pub(super) struct Release {worker:Worker,input:Vec<u8>,identity:Identity,result:Option<Result<(),String>>,done:bool}
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}
fn field<'a>(row:View<'a>,key:&str)->io::Result<View<'a>>{row.get(key).ok_or_else(invalid)}
fn observed(result:io::Result<Vec<u8>>)->api::SystemValue{match result{Ok(bytes)=>value::map(vec![("value",value::bytes(&bytes))]),Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))])}}
fn read(row:View<'_>)->io::Result<Vec<u8>>{
    if let Some(error)=row.get("error"){return Err(value::failure(error.bytes().ok_or_else(invalid)?)?)}
    Ok(field(row,"value")?.bytes().ok_or_else(invalid)?.to_vec())
}
fn permitted(identity:&Identity,row:View<'_>)->io::Result<()> {
    let uid:u32=field(row,"uid")?.unsigned().ok_or_else(invalid)?.try_into().map_err(|_|invalid())?;
    let before=process::decode(&read(field(row,"before")?)?)?;
    let confirmed=process::decode(&read(field(row,"confirmed")?)?)?;
    let owner=process::decode(&read(field(row,"owner")?)?)?;
    let owner_after=process::decode(&read(field(row,"owner_after")?)?)?;
    let named=Path::new(&before.process.executable).file_name().and_then(|name|name.to_str()).is_some_and(|name|name=="herdr"||name.starts_with("herdr-"));
    if before.process!=identity.client||owner.process!=identity.owner||before!=confirmed||owner!=owner_after
        ||before.uid!=uid||owner.uid!=uid||before.tty==0||before.tty!=owner.tty||before.group<=1||before.group!=before.foreground
        ||before.process.pid==identity.server.pid||before.process.pid==owner.process.pid||!named {
        return Err(io::Error::new(io::ErrorKind::NotFound,"The Herdr launcher changed."))
    }
    Ok(())
}
fn run(identity:&Identity,stop:&AtomicBool)->io::Result<Vec<u8>> {
    let mut fields=vec![("uid",value::unsigned(process::uid().into())),
        ("before",observed(process::raw(identity.client.pid).map(|row|process::encode(&row)))),
        ("owner",observed(process::raw(identity.owner.pid).map(|row|process::encode(&row)))),
        ("confirmed",observed(process::raw(identity.client.pid).map(|row|process::encode(&row)))),
        ("owner_after",observed(process::raw(identity.owner.pid).map(|row|process::encode(&row))))];
    let header=value::map(fields.clone());
    // Run the same identity/foreground check again when consuming the recorded raw observations.
    if permitted(identity,value::view(&header)).is_ok()&&!stop.load(Ordering::Acquire) {
        unsafe extern "C"{fn kill(pid:i32,signal:i32)->i32;}
        // Match upstream: signal only this exact launcher, never its shell, persistent server, or process group.
        let signal=if unsafe{kill(identity.client.pid as i32,15)}<0{Err(io::Error::last_os_error())}else{Ok(Vec::new())};
        let sent=signal.is_ok();fields.push(("signal",observed(signal)));
        if sent {
            let deadline=Instant::now()+Duration::from_secs(3);
            let last=loop {
                let sample=process::raw(identity.client.pid);
                let remains=sample.as_ref().is_ok_and(|row|(row.process.seconds,row.process.microseconds)==(identity.client.seconds,identity.client.microseconds));
                if !remains||Instant::now()>=deadline{break sample}
                std::thread::sleep(Duration::from_millis(10));
            };
            fields.push(("after",observed(last.map(|row|process::encode(&row)))));
        }
    }
    Ok(value::map(fields).encoded())
}
fn outcome(identity:&Identity,bytes:&[u8])->io::Result<()> {
    let owned=value::read(bytes)?;let row=value::view(&owned);permitted(identity,row)?;
    read(field(row,"signal")?)?;
    match read(field(row,"after")?).and_then(|bytes|process::decode(&bytes)){
        Ok(current)if (current.process.seconds,current.process.microseconds)!=(identity.client.seconds,identity.client.microseconds)=>Ok(()),
        Err(error)if error.kind()==io::ErrorKind::NotFound=>Ok(()),
        Err(error)=>Err(error),
        Ok(_)=>Err(io::Error::new(io::ErrorKind::TimedOut,"Herdr launcher release was not confirmed.")),
    }
}
impl Release {
    pub fn new(tape:Tape,section:String,owner:api::SshProcess,client:api::SshProcess,server:api::SshProcess)->Self {
        let input=value::map(vec![("owner",value::bytes(&owner.encoded())),("client",value::bytes(&client.encoded())),("server",value::bytes(&server.encoded()))]).encoded();
        Self{worker:Worker::new(tape,section,Vec::new()),input,identity:Identity{owner,client,server},result:None,done:false}
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.worker.descriptors()}
    pub fn step(&mut self)->io::Result<Option<Result<(),String>>> {
        if self.done{return Ok(None)}
        let identity=Identity{owner:self.identity.owner.clone(),client:self.identity.client.clone(),server:self.identity.server.clone()};
        match self.worker.step_with(||self.input.clone(),move|_,stop|run(&identity,stop)){
            Ok(Some((_,bytes)))=>{self.result=Some(outcome(&self.identity,&bytes).map_err(|error|error.to_string()));self.worker.close()},
            Ok(None)=>{},
            Err(error)=>{self.result=Some(Err(error.to_string()));self.worker.close()},
        }
        if self.result.is_some(){
            match self.worker.finished(){
                Ok(false)=>return Ok(None),Ok(true)=>{},
                Err(error)=>{self.result=Some(Err(error.to_string()));if !self.worker.joined(){return Err(error)}}
            }
            self.done=true;return Ok(self.result.take())
        }
        Ok(None)
    }
}
