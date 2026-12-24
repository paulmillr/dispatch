//! Upstream tmux backends/open/start: the installed factory can start; connecting only opens an existing socket.
use super::*;
use crate::channel::{Channel,Event,socket::Address};

enum Phase { Check, Start, Peer }
pub(super) struct Opening {
    serial:u64,path:String,phase:Phase,done:bool,success:bool,endpoint:Option<endpoint::Endpoint>,
    pub(super) channel:Option<Channel>,pub(super) waiters:Vec<(u64,u64)>,pub(super) error:Option<String>,
}

impl Tmux {
    pub fn factory(&mut self,model:&mut mux::Model)->Option<u16>{
        self.program.as_ref()?;
        Some(*self.factory.get_or_insert_with(||model.backend("tmux:factory",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()})))
    }
    pub fn is_factory(&self,id:u16)->bool{self.factory==Some(id)}
    pub fn start(&mut self,owner:u64,call:u64)->Result<(),String>{self.open_default(owner,call,true)}
    pub(super) fn open_default(&mut self,owner:u64,call:u64,start:bool)->Result<(),String>{
        if self.closed.contains(&owner){return Err("the tmux default owner is closing".into())}
        let tape=self.tape.as_ref().ok_or("tmux was not initialized")?.clone();
        let uid=crate::process::observed::Observed::new(tape.clone(),"native/tmux/default".into()).uid().map_err(|e|e.to_string())?;
        let bytes=tape.call("native/tmux/default","path",Vec::new(),||{
            let base=std::env::var_os("TMUX_TMPDIR").unwrap_or_else(||"/tmp".into());
            let path=std::path::Path::new(&base);
            if !path.is_absolute(){return Err(std::io::ErrorKind::InvalidInput.into())}
            Ok(crate::value::text(path.join(format!("tmux-{uid}/default")).to_str().ok_or(std::io::ErrorKind::InvalidInput)?).encoded())
        }).map_err(|e|e.to_string())?;
        let value=crate::value::read(&bytes).map_err(|e|e.to_string())?;
        let path=crate::value::view(&value).string().ok_or("invalid default tmux path")?.to_owned();
        self.next=self.next.checked_add(1).ok_or("tmux owner identity exhausted")?;
        let mut opening=Opening{serial:self.next,path,phase:if start{Phase::Check}else{Phase::Peer},done:false,success:false,endpoint:None,channel:None,waiters:vec![(owner,call)],error:None};
        self.default_channel(&mut opening)?;
        self.defaults.push_back(opening);Ok(())
    }
    fn default_channel(&self,opening:&mut Opening)->Result<(),String>{
        let tape=self.tape.as_ref().expect("initialized tmux").clone();
        let section=format!("native/tmux/default/{}",opening.serial);
        opening.channel=Some(match opening.phase{
            Phase::Peer=>Channel::connect(Address::Unix(opening.path.clone().into()),tape,format!("{section}/peer")),
            Phase::Check|Phase::Start=>{
                let mut command=std::process::Command::new(self.program.as_deref().ok_or("tmux is not available")?);
                command.arg("-u").env_remove("TMUX").env_remove("TMUX_PANE");
                if let Some(path)=&self.path{command.env("PATH",path);}
                if matches!(opening.phase,Phase::Check){command.args(["-N","list-sessions","-F","#{session_id}"]);}else{command.args(["new-session","-d"]);}
                Channel::start(command,tape,format!("{section}/{}",if matches!(opening.phase,Phase::Check){"sessions"}else{"start"}))
            },
        }.map_err(|e|e.to_string())?);Ok(())
    }
    pub(super) fn defaults(&mut self)->Result<(),String>{
        let Some(mut opening)=self.defaults.pop_front()else{return Ok(())};
        let tape=self.tape.as_ref().expect("initialized tmux").clone();
        let stepped=(||->Result<(),String>{
            if opening.error.is_some()||opening.done{return Ok(())}
            let channel=opening.channel.as_mut().expect("default operation owns its channel");
            for _ in 0..256{match channel.step().map_err(|e|e.to_string())?{
                Some(Event::Connected)if matches!(opening.phase,Phase::Peer)=>{
                    let peer=channel.peer().map_err(|e|e.to_string())?;
                    let endpoint=endpoint::Endpoint::bind(&tape,&format!("native/tmux/default/{}/endpoint",opening.serial),opening.path.clone(),peer.pid).map_err(|e|e.to_string())?;
                    if endpoint.server!=peer{return Err("the default tmux socket changed its owner".into())}
                    // Upstream's default lives in this account's private tmux directory.
                    let bytes=tape.call(&format!("native/tmux/default/{}/endpoint",opening.serial),"directory",Vec::new(),||{
                        use std::os::unix::fs::MetadataExt;
                        let parent=std::fs::metadata(std::path::Path::new(&opening.path).parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
                        Ok(crate::value::boolean(parent.is_dir()&&parent.uid()==endpoint.uid&&parent.mode()&0o077==0).encoded())
                    }).map_err(|e|e.to_string())?;
                    let value=crate::value::read(&bytes).map_err(|e|e.to_string())?;
                    if crate::value::view(&value).boolean()!=Some(true){return Err("the default tmux directory is not private to this account".into())}
                    opening.endpoint=Some(endpoint);opening.success=true;opening.done=true;break
                },
                Some(Event::Exit{code,signal})=>{opening.success=code==Some(0)&&signal.is_none();opening.done=true;if !opening.success&&matches!(opening.phase,Phase::Start){return Err("tmux new-session failed".into())}break},
                Some(Event::Eof{..})if matches!(opening.phase,Phase::Peer)=>return Err("the default tmux socket closed".into()),
                Some(_)=>{},None=>return Ok(()),
            }}
            if opening.done{channel.begin_close().map_err(|e|e.to_string())?;}Ok(())
        })();
        if let Err(error)=stepped{opening.error=Some(error)}
        // A successful exit/peer, or a failure, closes and joins before the next stage or its answer.
        if opening.done||opening.error.is_some(){
            if !Self::join([&mut opening.channel].into_iter(),&mut opening.error){self.defaults.push_front(opening);return Ok(())}
            if let Some(error)=opening.error{for (owner,call) in opening.waiters{self.finished.push((owner,call,api::Outcome::Error(error.clone())));}return Ok(())}
            if let Some(endpoint)=opening.endpoint{
                let key=endpoint.key(&endpoint.identity());
                for (owner,call) in opening.waiters{if let Err(error)=self.find(owner,call,&key){self.finished.push((owner,call,api::Outcome::Error(error)));}}return Ok(())
            }
            opening.phase=match opening.phase{Phase::Check if !opening.success=>Phase::Start,Phase::Check|Phase::Start=>Phase::Peer,Phase::Peer=>return Err("tmux default peer was not verified".into())};
            opening.success=false;opening.done=false;
            if let Err(error)=self.default_channel(&mut opening){opening.error=Some(error)}
        }
        self.defaults.push_front(opening);Ok(())
    }
}
