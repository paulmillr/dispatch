//! A verified full-duplex relay, using the same captured channel byte and physical-write engine on both sides.
use super::{Channel,Event as Io,listener::Listener,socket::Address};
use crate::tape::Tape;
use messages::api::SshProcess;
use std::{collections::BTreeMap,io,os::fd::RawFd,path::PathBuf};

pub(crate) enum Event {
    Incoming{connection:u64,peer:SshProcess},
    Connected{connection:u64,peer:SshProcess},
    Closed{connection:u64,error:Option<String>},
}
struct Write{tag:u64,size:usize,written:usize}
struct Pair {
    down:Channel,up:Option<Channel>,trusted:bool,closing:bool,error:Option<String>,serial:u64,
    to_down:Option<Write>,to_up:Option<Write>,down_eof:bool,up_eof:bool,
}
pub(crate) struct Relay {
    listener:Listener,tape:Tape,section:String,serial:u64,pairs:BTreeMap<u64,Pair>,closing:bool,
}
impl Relay {
    pub fn bind(path:PathBuf,tape:Tape,section:String)->io::Result<Self>{
        Ok(Self{listener:Listener::bind(path,tape.clone(),format!("{section}/listen"))?,tape,section,serial:0,pairs:BTreeMap::new(),closing:false})
    }
    /// What the peer is told to connect to (Listener::address).
    pub fn address(&self)->&std::path::Path{self.listener.address()}
    /// Keep established connections, but admit no additional peers after the owner chose one.
    pub fn seal(&mut self)->io::Result<()>{self.listener.close()}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{
        self.listener.descriptors().into_iter().chain(self.pairs.values().flat_map(|p|p.down.descriptors().into_iter().chain(p.up.as_ref().into_iter().flat_map(Channel::descriptors)))).collect()
    }
    /// The owner verified the incoming peer before choosing an upstream address; nothing has been read yet.
    pub fn connect(&mut self,id:u64,address:Address)->io::Result<()> {
        let pair=self.pairs.get_mut(&id).ok_or(io::ErrorKind::NotFound)?;
        if pair.up.is_some()||pair.closing{return Err(io::ErrorKind::InvalidInput.into())}
        pair.up=Some(Channel::connect(address,self.tape.clone(),format!("{}/up/{id}",self.section))?);Ok(())
    }
    /// The owner checked the actual connected upstream peer and its socket identity. Only now can bytes flow.
    pub fn approve(&mut self,id:u64)->io::Result<()> {
        let pair=self.pairs.get_mut(&id).ok_or(io::ErrorKind::NotFound)?;
        if pair.up.is_none()||pair.closing{return Err(io::ErrorKind::InvalidInput.into())}
        pair.trusted=true;Ok(())
    }
    pub fn reject(&mut self,id:u64,error:String){if let Some(pair)=self.pairs.get_mut(&id){pair.error=Some(error);pair.closing=true;}}
    pub fn close(&mut self)->io::Result<()> {
        self.closing=true;for pair in self.pairs.values_mut(){pair.closing=true;}
        self.listener.close()
    }
    pub fn finished(&self)->bool{self.closing&&self.pairs.is_empty()}
    fn received(pair:&mut Pair,up:bool,event:Io)->io::Result<()> {
        match event {
            Io::Stdout(bytes)=>{
                pair.serial=pair.serial.checked_add(1).expect("relay write identity exhausted");
                let tag=pair.serial;let size=bytes.len();
                let (channel,pending)=if up{(&mut pair.down,&mut pair.to_down)}else{(pair.up.as_mut().ok_or(io::ErrorKind::NotConnected)?,&mut pair.to_up)};
                if pending.is_some(){return Err(io::Error::new(io::ErrorKind::InvalidData,"relay read beyond its physical write credit"))}
                channel.send(tag,bytes)?;*pending=Some(Write{tag,size,written:0});
            },
            Io::Written{tag,count,complete}=>{
                let pending=if up{&mut pair.to_up}else{&mut pair.to_down};
                let write=pending.as_mut().ok_or(io::ErrorKind::InvalidData)?;
                if tag!=write.tag||count>write.size.saturating_sub(write.written){return Err(io::ErrorKind::InvalidData.into())}
                write.written+=count;
                if complete{
                    if write.written!=write.size{return Err(io::ErrorKind::InvalidData.into())}
                    *pending=None;
                }
            },
            Io::Eof{stderr:false}=>{if up{pair.up_eof=true}else{pair.down_eof=true}},
            Io::Exit{..}=>{if up{pair.up_eof=true}else{pair.down_eof=true}},
            Io::Connected|Io::Stderr(_)|Io::Eof{stderr:true}=>return Err(io::ErrorKind::InvalidData.into()),
        }
        Ok(())
    }
    fn progress(pair:&mut Pair)->io::Result<()> {
        pair.down.reading(pair.to_up.is_none())?;
        pair.up.as_mut().ok_or(io::ErrorKind::NotConnected)?.reading(pair.to_down.is_none())?;
        for up in [false,true] {
            let event=if up{pair.up.as_mut().expect("verified upstream").step()?}else{pair.down.step()?};
            if let Some(event)=event{Self::received(pair,up,event)?;}
        }
        if pair.down_eof&&pair.to_up.is_none(){pair.up.as_mut().expect("verified upstream").eof()?;}
        if pair.up_eof&&pair.to_down.is_none(){pair.down.eof()?;}
        if pair.down_eof&&pair.up_eof&&pair.to_down.is_none()&&pair.to_up.is_none(){pair.closing=true;}
        Ok(())
    }
    pub fn step(&mut self)->io::Result<Vec<Event>> {
        let mut events=Vec::new();
        if !self.closing&&let Some(down)=self.listener.accept()? {
            self.serial=self.serial.checked_add(1).expect("relay connection identity exhausted");
            let id=self.serial;let peer=down.peer();
            let mut pair=Pair{down,up:None,trusted:false,closing:false,error:None,serial:0,to_down:None,to_up:None,down_eof:false,up_eof:false};
            match peer{Ok(peer)=>events.push(Event::Incoming{connection:id,peer}),Err(error)=>{pair.error=Some(error.to_string());pair.closing=true;}}
            self.pairs.insert(id,pair);
        }
        let mut closed=Vec::new();
        for (&id,pair) in &mut self.pairs {
            if !pair.closing {
                let result=if pair.trusted {Self::progress(pair)}else if let Some(up)=&mut pair.up {
                    match up.step(){
                        Ok(Some(Io::Connected))=>up.peer().map(|peer|events.push(Event::Connected{connection:id,peer})),
                        Ok(None)=>Ok(()),
                        Ok(Some(_))=>Err(io::Error::new(io::ErrorKind::InvalidData,"relay received bytes before upstream verification")),
                        Err(error)=>Err(error),
                    }
                }else{Ok(())};
                if let Err(error)=result{pair.error=Some(error.to_string());pair.closing=true;}
            }
            if pair.closing {
                let mut done=true;
                for channel in std::iter::once(&mut pair.down).chain(pair.up.iter_mut()){
                    match channel.begin_close().and_then(|()|channel.finished()).and_then(|ready|if ready{channel.end().map(|()|true)}else{Ok(false)}){
                        Ok(ready)=>done&=ready,
                        Err(error)=>{done=false;pair.error.get_or_insert(error.to_string());},
                    }
                }
                if done{closed.push(id);}
            }
        }
        for id in closed{let pair=self.pairs.remove(&id).expect("physically closed relay");events.push(Event::Closed{connection:id,error:pair.error});}
        Ok(events)
    }
}
