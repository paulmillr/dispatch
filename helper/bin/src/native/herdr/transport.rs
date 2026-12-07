//! Herdr's external native streams. A request's lifetime ends after its physical channel is released.
use crate::{channel::{Channel,Event as Io,socket::Address},tape::Tape};
use std::{collections::BTreeMap,io,os::fd::RawFd,path::Path,process::Command};

pub(super) enum Event {
    Connected { token:u64, peer:messages::api::SshProcess },
    Bytes { token:u64, bytes:Vec<u8> },
    Written { token:u64, tag:u64, count:usize, complete:bool },
    Finished { token:u64, error:Option<String> },
}

struct Stream {
    channel:Channel,
    lines:Option<mux::Lines>,
    complete:bool,
    connected:bool,
    trusted:bool,
    closing:bool,
    error:Option<String>,
}

pub(super) struct Transport {
    streams:BTreeMap<u64,Stream>,
    tape:Tape,
    section:String,
    ending:bool,
}

impl Transport {
    pub fn new(tape:Tape,section:String)->Self {
        Self{streams:BTreeMap::new(),tape,section,ending:false}
    }
    fn insert(&mut self,token:u64,mut channel:Channel,limit:Option<usize>,trusted:bool)->io::Result<()> {
        if self.ending||self.streams.contains_key(&token){return Err(io::ErrorKind::InvalidInput.into())}
        // `step` looks at its streams in turn.
        channel.reader(self.section.clone());
        self.streams.insert(token,Stream{channel,lines:limit.map(mux::Lines::new),complete:true,connected:trusted,trusted,closing:false,error:None});
        Ok(())
    }
    /// No payload is sent before the owner validates the connected peer against its captured endpoint facts.
    /// `name`: its stream's, under this transport's section.
    pub fn connect(&mut self,token:u64,name:&str,path:&Path,limit:Option<usize>)->io::Result<()> {
        if self.ending||self.streams.contains_key(&token){return Err(io::ErrorKind::InvalidInput.into())}
        let channel=Channel::connect(Address::Unix(path.into()),self.tape.clone(),format!("{}/{name}",self.section))?;
        self.insert(token,channel,limit,false)
    }
    /// Only this spawned controller is owned; an existing Herdr server is never killed on release.
    pub fn start(&mut self,token:u64,command:Command,limit:usize)->io::Result<()> {
        if self.ending||self.streams.contains_key(&token){return Err(io::ErrorKind::InvalidInput.into())}
        let channel=Channel::start(command,self.tape.clone(),format!("{}/{token}",self.section))?;
        self.insert(token,channel,Some(limit),true)
    }
    /// The caller has checked the full peer identity and endpoint authority, using its captured raw facts.
    pub fn accept(&mut self,token:u64)->io::Result<()> {
        let stream=self.streams.get_mut(&token).ok_or(io::ErrorKind::NotFound)?;
        if !stream.connected||stream.closing{return Err(io::ErrorKind::InvalidInput.into())}
        stream.trusted=true;Ok(())
    }
    pub fn send(&mut self,token:u64,tag:u64,bytes:Vec<u8>)->io::Result<()> {
        let stream=self.streams.get_mut(&token).ok_or(io::ErrorKind::NotFound)?;
        if stream.closing{return Err(io::ErrorKind::BrokenPipe.into())}
        if !stream.trusted{return Err(io::ErrorKind::PermissionDenied.into())}
        stream.channel.send(tag,bytes)
    }
    pub fn close(&mut self,token:u64)->io::Result<()> {
        let Some(stream)=self.streams.get_mut(&token)else{return Ok(())};
        stream.closing=true;stream.channel.begin_close()
    }
    pub fn end(&mut self)->io::Result<()> {
        self.ending=true;
        let mut failure=None;
        for stream in self.streams.values_mut(){
            stream.closing=true;
            if let Err(error)=stream.channel.begin_close(){failure.get_or_insert(error);}
        }
        failure.map_or(Ok(()),Err)
    }
    pub fn finished(&self)->bool{self.ending&&self.streams.is_empty()}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.streams.values().flat_map(|s|s.channel.descriptors()).collect()}

    pub fn step(&mut self)->io::Result<Vec<Event>> {
        let mut events=Vec::new();
        let mut retired=Vec::new();
        for (&token,stream) in &mut self.streams {
            if !stream.closing&&(!stream.connected||stream.trusted) {
                loop {
                    let event=match stream.channel.step(){
                        Ok(Some(event))=>event,
                        Ok(None)=>break,
                        Err(error)=>{stream.error=Some(error.to_string());stream.closing=true;break},
                    };
                    match event {
                        Io::Connected=>match stream.channel.peer(){
                            Ok(peer)=>{stream.connected=true;events.push(Event::Connected{token,peer});break},
                            Err(error)=>{stream.error=Some(error.to_string());stream.closing=true;break},
                        },
                        Io::Stdout(bytes)=>{
                            if bytes.is_empty(){continue}
                            if let Some(lines)=&mut stream.lines {
                                stream.complete=bytes.last()==Some(&b'\n');
                                lines.feed(&bytes,|line|match line {
                                    Ok(bytes)=>events.push(Event::Bytes{token,bytes:bytes.to_vec()}),
                                    Err(error)=>{stream.error=Some(format!("Herdr frame: {error:?}"));stream.closing=true;},
                                });
                            }else{events.push(Event::Bytes{token,bytes});}
                        },
                        // Diagnostics are not protocol replies and must never enter the JSON decoder.
                        Io::Stderr(_)=>{},
                        Io::Written{tag,count,complete}=>events.push(Event::Written{token,tag,count,complete}),
                        Io::Eof{stderr:true}=>{},
                        Io::Eof{stderr:false}=>{
                            if stream.lines.is_some()&&!stream.complete{stream.error=Some("Herdr closed inside a native JSON line".into());}
                            if stream.channel.pid.is_none(){stream.closing=true;}
                        },
                        Io::Exit{code,signal}=>{
                            if stream.channel.pid.is_some()&&code!=Some(0){stream.error=Some(format!("Herdr controller exited: code={code:?}, signal={signal:?}"));}
                            // Channel emits an owned child's exit only after both
                            // output pipes reach EOF and the child is reaped.
                            stream.closing=true;
                        },
                    }
                    if stream.closing{break}
                }
            }
            if stream.closing {
                stream.channel.begin_close()?;
                if stream.channel.finished()? {
                    stream.channel.end()?;
                    retired.push(token);
                }
            }
        }
        for token in retired {
            let stream=self.streams.remove(&token).expect("a physically released Herdr stream");
            events.push(Event::Finished{token,error:stream.error});
        }
        Ok(events)
    }
}
