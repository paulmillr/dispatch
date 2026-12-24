//! A private native listener admits recorded connections into the ordinary channel byte engine.
use super::Channel;
use crate::{reactor::Reactor,tape::Tape,value};
use std::{fs::Metadata,io,os::{fd::{AsRawFd,RawFd},unix::{ffi::OsStringExt,fs::{FileTypeExt,MetadataExt},net::UnixListener}},path::PathBuf};

pub(crate) struct Listener {
    path:PathBuf,listener:Option<UnixListener>,reactor:Option<Reactor>,identity:Option<Metadata>,
    /// What another process connects to (surface::outside), and the directory it names while it is held.
    address:PathBuf,directory:Option<crate::surface::Held>,
    tape:Tape,section:String,serial:u64,closed:bool,descriptor:Option<crate::io::Descriptor>,
}
impl Listener {
    pub fn bind(path:PathBuf,tape:Tape,section:String)->io::Result<Self>{
        let mut owner=Self{path:path.clone(),listener:None,reactor:None,identity:None,address:path.clone(),directory:None,tape:tape.clone(),section:section.clone(),serial:0,closed:false,descriptor:None};
        // Answered with the outside address when it is not the path (none: the path, as before it was answered).
        let outside=tape.call(&section,"listen",value::bytes(path.as_os_str().as_encoded_bytes()).encoded(),||{
            let (directory,address)=crate::surface::socket(&path)?;
            let socket=UnixListener::bind(address)?;
            let stat=std::fs::symlink_metadata(&path)?;
            if !stat.file_type().is_socket(){return Err(io::ErrorKind::InvalidData.into())}
            owner.identity=Some(stat);
            socket.set_nonblocking(true)?;
            let mut ready=Reactor::new()?;ready.interest(socket.as_raw_fd(),true,false)?;
            owner.listener=Some(socket);owner.reactor=Some(ready);
            let outside=crate::surface::outside(&path,&directory);
            if outside==path{return Ok(Vec::new())}
            owner.directory=Some(directory);Ok(outside.into_os_string().into_vec())
        })?;
        if !outside.is_empty(){owner.address=PathBuf::from(std::ffi::OsString::from_vec(outside));}
        owner.descriptor=Some(tape.descriptor(&format!("{section}/resource"),"open",Vec::new(),||owner.reactor.as_ref().map(Reactor::fd).ok_or_else(||io::ErrorKind::NotConnected.into()))?);
        Ok(owner)
    }
    pub fn address(&self)->&std::path::Path{&self.address}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.descriptor.clone().map(|fd|vec![(fd,false)]).unwrap_or_default()}
    pub fn accept(&mut self)->io::Result<Option<Channel>>{
        if self.closed{return Ok(None)}
        let next=self.serial.checked_add(1).expect("native accepted connection identity exhausted");
        let mut stream=None;
        let result=self.tape.ready(&self.section,"accept",||{
            let listener=self.listener.as_ref()?;
            match listener.accept(){
                Ok((accepted,_))=>{stream=Some(accepted);Some((value::unsigned(next).encoded(),Ok(Vec::new())))},
                Err(error)if error.kind()==io::ErrorKind::WouldBlock=>None,
                Err(error)=>Some((value::unsigned(next).encoded(),Err(error))),
            }
        })?;
        let Some((args,result))=result else{return Ok(None)};result?;
        if value::view(&value::read(&args)?).unsigned()!=Some(next){return Err(io::ErrorKind::InvalidData.into())}
        self.serial=next;
        Channel::accepted(stream,self.tape.clone(),format!("{}/peer/{next}",self.section)).map(Some)
    }
    pub fn close(&mut self)->io::Result<()> {
        if self.closed{return Ok(())}
        self.tape.call(&self.section,"unlisten",Vec::new(),||{
            self.listener=None;self.reactor=None;self.directory=None;
            if let Some(identity)=&self.identity{
                match std::fs::symlink_metadata(&self.path){
                    Ok(stat)if stat.file_type().is_socket()&&stat.dev()==identity.dev()&&stat.ino()==identity.ino()=>std::fs::remove_file(&self.path)?,
                    Ok(_)=>return Err(io::Error::new(io::ErrorKind::PermissionDenied,"native listener identity changed before release")),
                    Err(error)if error.kind()==io::ErrorKind::NotFound=>{},
                    Err(error)=>return Err(error),
                }
            }
            Ok(Vec::new())
        })?;
        if let Some(descriptor)=self.descriptor.take(){self.tape.call(&format!("{}/resource",self.section),"close",value::signed(descriptor.id().into()).encoded(),||Ok(Vec::new()))?;}
        self.identity=None;self.closed=true;Ok(())
    }
}
impl Drop for Listener {
    fn drop(&mut self){
        // An abnormal owner drop still removes only its own socket inode; replay owns no native inode.
        if self.identity.as_ref().is_some_and(|id|std::fs::symlink_metadata(&self.path).is_ok_and(|s|s.file_type().is_socket()&&s.dev()==id.dev()&&s.ino()==id.ino())){
            let _=std::fs::remove_file(&self.path);
        }
    }
}
