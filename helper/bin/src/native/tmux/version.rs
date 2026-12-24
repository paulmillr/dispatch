//! The version of the tmux found on the startup PATH.
use crate::{channel::{Channel,Event},tape::Tape};
use std::{io,path::PathBuf,process::Command};

// Retained native availability contract: one MiB of command output and three seconds per query.
const LIMIT:usize=1_048_576;
const WAIT:u64=3_000;
struct Check {channel:Channel,output:Vec<u8>,received:usize,deadline:u64,closing:bool,success:bool}

pub(super) struct Version {
    startup:std::rc::Rc<crate::native::Startup>,
    tape:Tape,
    path:PathBuf,
    check:Option<Check>,
    version:Option<String>,
    started:bool,
    ending:bool,
}
impl Version {
    pub fn new(startup:std::rc::Rc<crate::native::Startup>,tape:Tape,path:PathBuf)->Self {
        Self{startup,tape,path,check:None,version:None,started:false,ending:false}
    }
    pub fn version(&self)->Option<&str>{self.version.as_deref()}
    /// Asked once, with upstream's -V and without inherited tmux context.
    pub fn start(&mut self,now:u64)->io::Result<()> {
        if self.started||self.ending{return Ok(())}
        self.started=true;
        let mut command=Command::new(&self.path);
        command.arg("-V").env_remove("TMUX").env_remove("TMUX_PANE").current_dir(&self.startup.get()?.cwd);
        let channel=Channel::start(command,self.tape.clone(),"native/tmux/version/1".into())?;
        self.check=Some(Check{channel,output:Vec::new(),received:0,deadline:now.saturating_add(WAIT),closing:false,success:false});
        Ok(())
    }
    pub fn ready(&self)->bool{self.started&&self.check.is_none()}
    pub fn deadline(&self)->Option<u64>{self.check.as_ref().filter(|c|!c.closing).map(|c|c.deadline)}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.check.as_ref().map_or_else(Vec::new,|c|c.channel.descriptors())}
    pub fn close(&mut self)->io::Result<()> {
        self.ending=true;
        if let Some(check)=&mut self.check{check.closing=true;check.success=false;check.channel.begin_close()?;}
        Ok(())
    }
    pub fn finished(&self)->bool{self.ending&&self.check.is_none()}
    pub fn step(&mut self,now:u64)->io::Result<()> {
        let Some(check)=&mut self.check else{return Ok(())};
        if now>=check.deadline&&!check.closing{check.closing=true;check.channel.begin_close()?;}
        if !check.closing {
            loop {
                let Some(event)=check.channel.step()?else{break};
                match event {
                    event@(Event::Stdout(_)|Event::Stderr(_))=>{
                        let (bytes,stdout)=match event{Event::Stdout(bytes)=>(bytes,true),Event::Stderr(bytes)=>(bytes,false),_=>unreachable!()};
                        if bytes.len()>LIMIT.saturating_sub(check.received){
                            check.closing=true;check.channel.begin_close()?;break;
                        }
                        check.received+=bytes.len();if stdout{check.output.extend(bytes);}
                    },
                    Event::Exit{code,..}=>{check.success=code==Some(0);check.closing=true;check.channel.begin_close()?;break},
                    Event::Eof{..}|Event::Written{..}=>{},
                    Event::Connected=>return Err(io::ErrorKind::InvalidData.into()),
                }
            }
        }
        if !check.closing{return Ok(())}
        // A failed native signal is not physical completion; retry revocation on later readiness passes.
        check.channel.begin_close()?;
        if !check.channel.finished()?{return Ok(())}
        check.channel.end()?;
        let check=self.check.take().expect("the physically released version query");
        if self.ending||!check.success{return Ok(())}
        self.version=version(&check.output);
        Ok(())
    }
}

/// Upstream core/src/dispatch/features.rs: the first line's last word, bounded and containing a digit.
pub(super) fn version(stdout:&[u8])->Option<String>{
    let text=String::from_utf8_lossy(stdout);
    let word=text.lines().next()?.split_whitespace().last()?;
    (word.len()<=64&&word.chars().any(|c|c.is_ascii_digit())).then(||word.to_owned())
}
