//! Explicit opens retain upstream's four-second lock, stale-socket checks and persistent daemon ownership.
use super::{config::Config,endpoint::{self,Endpoint},startup::Lock};
use crate::{channel::{Channel,Event,socket::Address},tape::Tape};
use std::{io,os::fd::RawFd,path::PathBuf,time::Duration};

struct Probe {channel:Channel,path:PathBuf,before:(u64,u64,u32),check:bool,sent:bool,result:Option<io::Result<Option<Endpoint>>>}
pub(super) struct Opening {
    pub config:Config,tape:Tape,section:String,lock:Lock,probe:Option<Probe>,daemon:Option<Channel>,
    checking:Option<usize>,booted:bool,deadline:u64,retry:Option<u64>,serial:u64,
    result:Option<io::Result<Endpoint>>,initial:Option<Initial>,expected:Option<Endpoint>,locked:bool,delivered:bool,closing:bool,joined:bool,start:bool,
    /// Native::herdr (a typed launch: its own shell's), for the initial workspace and the server's own shells.
    environment:Vec<(String,String)>,
}
impl Opening {
    pub fn new(mut config:Config,storage:PathBuf,tape:Tape,section:String,now:u64,expected:Option<Endpoint>,environment:Vec<(String,String)>)->io::Result<Self>{
        // The server it starts gives its own shells what its initial workspace gets.
        config.shells=environment.clone();
        let lock=Lock::start(storage.join("herdr-start.lock"),tape.clone(),format!("{section}/lock"),Duration::from_secs(4))?;
        Ok(Self{config,tape,section,lock,probe:None,daemon:None,checking:None,booted:false,deadline:now.saturating_add(4000),retry:None,serial:0,result:None,initial:None,expected,locked:false,delivered:false,closing:false,joined:false,start:true,environment})
    }
    pub fn existing(mut self)->Self{self.start=false;self}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{if self.joined{return Vec::new()}self.lock.descriptors().into_iter().chain(self.probe.iter().flat_map(|p|p.channel.descriptors())).chain(self.daemon.iter().flat_map(Channel::descriptors)).collect()}
    pub fn deadline(&self)->Option<u64>{
        if self.closing{return None}
        Some(if self.result.is_some()||self.locked&&!self.delivered&&self.probe.is_none()&&self.retry.is_none(){0}else{self.retry.unwrap_or(self.deadline).min(self.deadline)})
    }
    pub fn close(&mut self)->io::Result<()>{self.closing=true;self.lock.close()?;if let Some(p)=&mut self.probe{p.channel.begin_close()?}if let Some(daemon)=&mut self.daemon{daemon.begin_close()?}Ok(())}
    pub fn finished(&self)->bool{self.joined}
    fn connect(&mut self,path:PathBuf,check:bool)->io::Result<()> {
        self.serial=self.serial.checked_add(1).expect("Herdr startup identity exhausted");
        let section=format!("{}/probe/{}",self.section,self.serial);
        let before=endpoint::socket(&self.tape,&section,&path)?;
        let channel=Channel::connect(Address::Unix(path.clone()),self.tape.clone(),section)?;
        self.probe=Some(Probe{channel,path,before,check,sent:false,result:None});Ok(())
    }
    fn failed(&mut self,error:io::Error,now:u64){
        if self.expected.is_some()||!self.start{self.result=Some(Err(error))}
        else if !self.booted&&matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::ConnectionRefused){self.checking=Some(0)}
        else if self.booted&&matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::ConnectionRefused){self.retry=Some(now.saturating_add(50).min(self.deadline))}
        else{self.result=Some(Err(error))}
    }
    pub fn step(&mut self,now:u64)->io::Result<Option<io::Result<Endpoint>>>{
        if self.joined{return Ok(None)}
        if !self.closing&&now>=self.deadline{self.result=Some(Err(io::Error::new(io::ErrorKind::TimedOut,"Timed out waiting for the herdr server.")))}
        if self.result.as_ref().is_some_and(Result::is_err){self.close()?}
        if self.closing{
            self.lock.close()?;
            if let Some(probe)=&mut self.probe{probe.channel.begin_close()?;if probe.channel.finished()?{probe.channel.end()?;self.probe=None}}
            if let Some(daemon)=&mut self.daemon{daemon.begin_close()?;if daemon.finished()?{daemon.end()?;self.daemon=None}}
            if self.probe.is_none()&&self.daemon.is_none()&&self.lock.finished()?{self.joined=true;return Ok(self.result.take())}return Ok(None)
        }
        if self.result.as_ref().is_some_and(Result::is_ok){self.delivered=true;return Ok(self.result.take())}
        match self.lock.step(){Ok(false)=>return Ok(None),Ok(true)=>self.locked=true,Err(error)=>{self.result=Some(Err(error));return Ok(None)}}
        if let Some(daemon)=&mut self.daemon{
            loop{match daemon.step()?{Some(Event::Exit{code,signal})=>{self.result=Some(Err(io::Error::other(format!("Herdr server exited ({code:?}, {signal:?})."))));return Ok(None)},Some(_)=>{},None=>break}}
        }
        // The caller holds startup serialization through the first snapshot and any initial workspace creation.
        if self.delivered{return Ok(None)}
        if let Some(probe)=&mut self.probe{
            if probe.result.is_none(){
                let was_sent=probe.sent;
                let event=probe.channel.step();
                probe.result=if probe.sent{
                    let initial=self.initial.as_mut().expect("startup request has its initializer");
                    match event{Ok(Some(event))=>match initial.advance(event,&self.config){Ok(Some(true))=>Some(Ok(Some(initial.endpoint.clone()))),Ok(Some(false))=>Some(Ok(None)),Ok(None)=>None,Err(error)=>Some(Err(error))},Ok(None)=>None,Err(error)=>Some(Err(error))}
                }else{match event{
                    Ok(Some(Event::Connected))=>Some(if probe.check{Err(io::Error::new(io::ErrorKind::AlreadyExists,"Herdr endpoint is already in use."))}else{
                        let section=format!("{}/probe/{}",self.section,self.serial);
                        probe.channel.peer().and_then(|peer|Endpoint::verify(&self.tape,&section,&probe.path,&self.config.program,&peer,probe.before,self.expected.as_ref().or_else(||self.initial.as_ref().map(|initial|&initial.endpoint)))).map(Some)
                    }.and_then(|endpoint|{
                        if self.booted{
                            let initial=self.initial.get_or_insert_with(||Initial::new(endpoint.clone().expect("verified startup endpoint")));
                            initial.request(&mut probe.channel,&self.config,&self.environment)?;probe.sent=true;Ok(None)
                        }else{Ok(endpoint)}
                    })),
                    Err(error)if probe.check&&error.kind()==io::ErrorKind::ConnectionRefused=>{
                        let section=format!("{}/probe/{}",self.section,self.serial);
                        Some(endpoint::socket(&self.tape,&section,&probe.path).and_then(|after|if after==probe.before{Ok(None)}else{Err(io::Error::new(io::ErrorKind::PermissionDenied,"Herdr socket changed during startup."))}))
                    },
                    Err(error)=>Some(Err(error)),Ok(Some(_))=>Some(Err(io::Error::new(io::ErrorKind::InvalidData,"Herdr endpoint sent data before authentication."))),Ok(None)=>None,
                }};
                if !was_sent&&probe.sent&&probe.result.as_ref().is_some_and(|result|matches!(result,Ok(None))){probe.result=None;}
            }
            if probe.result.is_some(){probe.channel.begin_close()?;if probe.channel.finished()?{
                probe.channel.end()?;let mut probe=self.probe.take().expect("released startup probe");
                match probe.result.take().expect("completed startup probe"){
                    Ok(Some(endpoint))=>self.result=Some(Ok(endpoint)),Ok(None)=>{self.checking=self.checking.map(|index|index+1)},Err(error)=>self.failed(error,now),
                }
            }}
            return Ok(None)
        }
        if let Some(index)=self.checking{
            if index==4{
                self.serial=self.serial.checked_add(1).expect("Herdr daemon identity exhausted");
                self.daemon=Some(Channel::daemon(self.config.server(),self.tape.clone(),format!("{}/daemon/{}",self.section,self.serial))?);
                self.booted=true;self.checking=None;self.retry=Some(now.saturating_add(50).min(self.deadline));
            }else{
                let path=if index%2==0{self.config.socket.clone()}else{self.config.binary()?};
                match self.connect(path,true){Ok(())=>{},Err(error)if error.kind()==io::ErrorKind::NotFound=>self.checking=Some(index+1),Err(error)=>self.result=Some(Err(error))}
            }
        }else if self.retry.is_none_or(|at|now>=at){
            self.retry=None;
            if let Err(error)=self.connect(self.config.socket.clone(),false){self.failed(error,now)}
        }
        Ok(None)
    }
}

/// A newly owned daemon has no user workspace yet. Provision it before any frontend can choose HOME.
struct Initial { endpoint:Endpoint,stage:u8,lines:mux::Lines,created:Option<(String,String)> }
impl Initial {
    fn new(endpoint:Endpoint)->Self{Self{endpoint,stage:0,lines:mux::Lines::new(32*1024*1024),created:None}}
    fn request(&self,channel:&mut Channel,config:&Config,environment:&[(String,String)])->io::Result<()>{channel.send(self.stage.into(),request(self.stage,config,environment))}
    fn advance(&mut self,event:Event,config:&Config)->io::Result<Option<bool>>{
        match event{
            Event::Written{..}=>Ok(None),
            Event::Stdout(bytes)=>{
                let mut rows=Vec::new();self.lines.feed(&bytes,|line|rows.push(line.map(Vec::from)));
                for line in rows{
                    let line=line.map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"Invalid Herdr startup response"))?;
                    let parsed=mux::json::parse(&line).map_err(|_|io::ErrorKind::InvalidData)?;let root=parsed.root();
                    if root.get("id").and_then(mux::json::Value::str)!=Some(format!("initial:{}",self.stage).as_str()){return Err(io::ErrorKind::InvalidData.into())}
                    if let Some(error)=root.get("error"){return Err(io::Error::other(error.get("message").and_then(mux::json::Value::str).unwrap_or("Herdr initial workspace request failed")))}
                    let result=root.get("result").ok_or(io::ErrorKind::InvalidData)?;
                    if self.stage==1{
                        if result.get("type").and_then(mux::json::Value::str)!=Some("workspace_created"){return Err(io::ErrorKind::InvalidData.into())}
                        let workspace=result.get("workspace").and_then(|v|v.get("workspace_id")).and_then(mux::json::Value::str).ok_or(io::ErrorKind::InvalidData)?;
                        let pane=result.get("root_pane").ok_or(io::ErrorKind::InvalidData)?;
                        if pane.get("workspace_id").and_then(mux::json::Value::str)!=Some(workspace){return Err(io::ErrorKind::InvalidData.into())}
                        self.created=Some((workspace.into(),pane.get("terminal_id").and_then(mux::json::Value::str).ok_or(io::ErrorKind::InvalidData)?.into()));
                    }else{
                        if result.get("type").and_then(mux::json::Value::str)!=Some("session_snapshot"){return Err(io::ErrorKind::InvalidData.into())}
                        let snapshot=result.get("snapshot").ok_or(io::ErrorKind::InvalidData)?;
                        for field in ["workspaces","tabs","panes","layouts"]{if snapshot.get(field).is_none_or(|v|v.kind()!=mux::json::Kind::Array){return Err(io::ErrorKind::InvalidData.into())}}
                        if self.stage==0&&snapshot.get("workspaces").expect("checked snapshot").array().next().is_some(){return Ok(Some(true))}
                        if self.stage==2{
                            let(workspace,terminal)=self.created.as_ref().ok_or(io::ErrorKind::InvalidData)?;
                            if !snapshot.get("panes").expect("checked snapshot").array().any(|p|p.get("terminal_id").and_then(mux::json::Value::str)==Some(terminal)&&p.get("workspace_id").and_then(mux::json::Value::str)==Some(workspace)&&p.get("cwd").and_then(mux::json::Value::str)==Some(config.directory.to_string_lossy().as_ref())){return Err(io::Error::other("Herdr did not publish its initial workspace directory"))}
                            return Ok(Some(true))
                        }
                    }
                    self.stage+=1;return Ok(Some(false))
                }Ok(None)
            },
            _=>Err(io::Error::new(io::ErrorKind::UnexpectedEof,"Herdr startup connection ended before initial workspace confirmation")),
        }
    }
}

/// Startup request `stage` (1: the initial workspace, whose root pane gets `environment`, Native::environment, beneath
/// the Herdr context as every pane the helper creates in Herdr does: Config::pane).
fn request(stage:u8,config:&Config,environment:&[(String,String)])->Vec<u8>{
    let mut bytes=format!(r#"{{"id":"initial:{}","method":"{}","params":{{"#,stage,if stage==1{"workspace.create"}else{"session.snapshot"}).into_bytes();
    if stage==1{
        bytes.extend(b"\"cwd\":");mux::json::string(&mut bytes,config.directory.to_string_lossy().as_bytes());bytes.extend(b",\"focus\":true,\"env\":{");
        for(index,(name,value))in config.pane(environment).iter().enumerate(){if index!=0{bytes.push(b',')}mux::json::string(&mut bytes,name.as_bytes());bytes.push(b':');mux::json::string(&mut bytes,value.as_bytes());}bytes.push(b'}');
    }
    bytes.extend(b"}}\n");bytes
}

#[cfg(test)]
#[path="opening.test.rs"]
mod tests;
