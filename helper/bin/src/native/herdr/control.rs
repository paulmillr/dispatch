//! Retained Herdr controller: owned CLI sidecar, verified binary relay, and terminal JSON lines.
use super::{config::Config,endpoint::{self,Endpoint}};
use crate::{channel::{Channel,Event as Io,relay::{Relay,Event as Relayed},socket::Address},process::{self,observed::Observed},tape::Tape};
use std::{collections::BTreeMap,io::{self,Read},os::fd::RawFd,path::{Path,PathBuf},process::Command};

const WAIT:u64=3000;
/// How much of a controller's stderr is kept for its failure (upstream's herdr controller keeps as much).
const STDERR:usize=16*1024;

pub(super) enum Event {
    Frame(Vec<u8>),
    Written{tag:u64,count:usize,complete:bool},
    Closed{error:Option<String>,revoked:bool},
}
pub(super) struct Control {
    child:Channel,relay:Relay,owner:messages::api::SshProcess,endpoint:Endpoint,binary:PathBuf,
    observed:Observed,tape:Tape,section:String,sockets:BTreeMap<u64,(u64,u64,u32)>,
    lines:mux::Lines,
    /// What the controller wrote on its stderr (its first `STDERR` bytes): herdr's own reason, said with its failure.
    stderr:Vec<u8>,complete:bool,connected:bool,connection:Option<u64>,rejected:u8,deadline:u64,pub(super) ending:bool,closing:bool,ended:bool,error:Option<String>,revoked:bool,
}
impl Control {
    pub fn start(config:&Config,owner:Endpoint,terminal:&str,cols:u16,rows:u16,root:&Path,tape:Tape,section:String,now:u64)->io::Result<Self>{
        if !(1..=4096).contains(&cols)||!(1..=4096).contains(&rows){return Err(io::ErrorKind::InvalidInput.into())}
        // The retained relay uses eight random bytes under the private helper run directory.
        let nonce=tape.call(&section,"nonce",Vec::new(),||{let mut bytes=vec![0;8];std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;Ok(bytes)})?;
        if nonce.len()!=8{return Err(io::ErrorKind::InvalidData.into())}
        let path=root.join(nonce.iter().map(|byte|format!("{byte:02x}")).collect::<String>());
        let relay=Relay::bind(path,tape.clone(),format!("{section}/relay"))?;
        let binary=config.binary()?;
        let mut command=Command::new(&owner.server.executable);
        command.args(["terminal","session","control",terminal,"--cols",&cols.to_string(),"--rows",&rows.to_string()]);
        command.env_clear().envs(config.environment(false)).env("HERDR_CLIENT_SOCKET_PATH",relay.address()).current_dir(&config.directory);
        let child=Channel::start(command,tape.clone(),format!("{section}/child"))?;
        let observed=Observed::new(tape.clone(),format!("{section}/identity"));
        let process=observed.sample(child.pid.ok_or(io::ErrorKind::InvalidData)?)?;
        if process.uid!=observed.uid()?||process.process.executable!=owner.server.executable{return Err(io::ErrorKind::PermissionDenied.into())}
        Ok(Self{child,relay,owner:process.process,endpoint:owner,binary,observed,tape,section,sockets:BTreeMap::new(),
            lines:mux::Lines::new(32*1024*1024),stderr:Vec::new(),complete:true,connected:false,connection:None,rejected:0,deadline:now.saturating_add(WAIT),ending:false,closing:false,ended:false,error:None,revoked:false})
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{if self.ended{Vec::new()}else{self.child.descriptors().into_iter().chain(self.relay.descriptors()).collect()}}
    pub fn deadline(&self)->Option<u64>{((!self.connected||self.ending)&&!self.closing).then_some(self.deadline)}
    pub fn send(&mut self,tag:u64,bytes:Vec<u8>)->io::Result<()>{if self.ending||self.closing{return Err(io::ErrorKind::BrokenPipe.into())}self.child.send(tag,bytes)}
    pub fn close(&mut self,now:u64)->io::Result<()> {
        if !self.ending&&!self.closing{self.ending=true;self.deadline=now.saturating_add(WAIT);}
        Ok(())
    }
    pub fn finished(&self)->bool{self.ended}
    pub fn fail(&mut self,error:io::Error){self.error=Some(error.to_string());self.closing=true;}
    fn authenticate(&mut self,event:Relayed)->io::Result<()> {
        match event {
            Relayed::Incoming{connection,peer}=>{
                let permitted=self.connection.is_none()&&process::descendant_with(&peer,&self.owner,self.observed.uid()?,|pid|self.observed.sample(pid)).unwrap_or(false);
                if !permitted{
                    self.relay.reject(connection,"Herdr controller peer was rejected".into());
                    self.rejected+=1;
                    if self.rejected>=16{return Err(io::ErrorKind::PermissionDenied.into())}
                    return Ok(())
                }
                self.connection=Some(connection);self.relay.seal()?;
                let section=format!("{}/peer/{connection}",self.section);
                let socket=endpoint::socket(&self.tape,&section,&self.binary)?;
                self.sockets.insert(connection,socket);
                self.relay.connect(connection,Address::Unix(self.binary.clone()))?;
            },
            Relayed::Connected{connection,peer}=>{
                let section=format!("{}/peer/{connection}",self.section);
                let expected=self.sockets.remove(&connection).ok_or(io::ErrorKind::InvalidData)?;
                let binary=Endpoint::verify(&self.tape,&section,&self.binary,Path::new(&self.endpoint.server.executable),&peer,expected,None)?;
                if binary.server!=self.endpoint.server{self.revoked=true;return Err(io::ErrorKind::PermissionDenied.into())}
                // Revalidate the JSON endpoint too: a matching binary socket is insufficient after replacement.
                Endpoint::verify(&self.tape,&section,&self.endpoint.path,Path::new(&self.endpoint.server.executable),&peer,
                    (self.endpoint.device,self.endpoint.inode,self.observed.uid()?),Some(&self.endpoint))?;
                self.relay.approve(connection)?;self.connected=true;
            },
            Relayed::Closed{connection,error}=>if self.connection==Some(connection){
                if let Some(error)=error{return Err(io::Error::other(error))}
                self.connection=None;
            },
        }
        Ok(())
    }
    pub fn step(&mut self,now:u64)->io::Result<Vec<Event>> {
        let mut events=Vec::new();
        if !self.closing {
            if self.ending {
                if let Err(error)=self.child.eof(){if error.kind()!=io::ErrorKind::WouldBlock{self.error=Some(error.to_string());self.closing=true;}}
                if now>=self.deadline{self.error=Some("Herdr controller did not finish after stdin EOF".into());self.closing=true;}
            }else if !self.connected&&now>=self.deadline{self.error=Some("Herdr controller relay timed out".into());self.closing=true;}
            match self.relay.step(){
                Ok(rows)=>for event in rows{if let Err(error)=self.authenticate(event){self.revoked|=endpoint::revoked(&error);self.error=Some(error.to_string());self.closing=true;break}},
                Err(error)=>{self.error=Some(error.to_string());self.closing=true;},
            }
            if !self.closing{loop{
                let event=match self.child.step(){Ok(Some(event))=>event,Ok(None)=>break,Err(error)=>{self.error=Some(error.to_string());self.closing=true;break}};
                match event {
                    Io::Stdout(bytes)=>{
                        self.complete=bytes.last()==Some(&b'\n');
                        self.lines.feed(&bytes,|line|match line{Ok(line)=>events.push(Event::Frame(line.to_vec())),Err(error)=>{self.error=Some(format!("Herdr terminal frame: {error:?}"));self.closing=true;}});
                    },
                    Io::Written{tag,count,complete}=>events.push(Event::Written{tag,count,complete}),
                    Io::Stderr(bytes)=>{let room=STDERR.saturating_sub(self.stderr.len());self.stderr.extend_from_slice(&bytes[..bytes.len().min(room)]);},
                    Io::Eof{stderr:true}=>{},
                    Io::Eof{stderr:false}=>if !self.complete{self.error=Some("Herdr closed inside a terminal frame".into());self.closing=true;},
                    Io::Exit{code,signal}=>{if code!=Some(0){
                        let said=String::from_utf8_lossy(&self.stderr);let said=said.trim();
                        self.error=Some(if said.is_empty(){format!("Herdr controller exited: code={code:?}, signal={signal:?}")}else{format!("Herdr controller exited: code={code:?}, signal={signal:?}: {said}")});self.closing=true;}else if !self.ending||self.connection.is_none(){self.closing=true;}},
                    Io::Connected=>return Err(io::ErrorKind::InvalidData.into()),
                }
                if self.closing{break}
            }}
        }
        // herdr ends an attach by closing its connection and exiting, in either order: either one ends it, without an
        // error (its output read first). An end asked for here waits for herdr's exit.
        if self.connection.is_none()&&(if self.ending{self.child.joined()}else{self.connected}){self.closing=true;}
        if self.closing&&!self.ended {
            // Errors are remembered; none certifies cleanup before both physical owners finish.
            if let Err(error)=self.relay.close().and(self.child.begin_close()){self.error.get_or_insert(error.to_string());}
            if let Err(error)=self.relay.step(){self.error.get_or_insert(error.to_string());}
            match self.child.finished(){
                Ok(true)if self.relay.finished()=>{self.child.end()?;self.ended=true;events.push(Event::Closed{error:self.error.take(),revoked:self.revoked});},
                Ok(_)=>{},Err(error)=>{self.error.get_or_insert(error.to_string());},
            }
        }
        Ok(events)
    }
}
