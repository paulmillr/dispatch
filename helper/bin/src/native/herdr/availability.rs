//! Real executable availability and upstream multiplexer version reporting. Herdr also searches the login PATH.
use crate::{channel::{Channel,Event},tape::Tape,value};
use std::{ffi::{OsStr,OsString},io,os::{fd::RawFd,unix::ffi::{OsStrExt,OsStringExt}},path::{Path,PathBuf},process::Command};

// Retained native availability contract: one MiB of command output and three seconds per query.
const LIMIT:usize=1_048_576;
const WAIT:u64=3_000;
enum Phase {Login,Version(PathBuf)}
struct Check {channel:Channel,phase:Phase,output:Vec<u8>,received:usize,deadline:u64,closing:bool,success:bool}

pub(crate) struct Availability {
    startup:std::rc::Rc<crate::native::Startup>,
    tape:Tape,
    check:Option<Check>,
    program:Option<PathBuf>,
    version:Option<String>,
    direct:Option<PathBuf>,
    argument:&'static str,
    section:&'static str,
    started:bool,
    ending:bool,
    serial:u64,
}
impl Availability {
    pub fn new(startup:std::rc::Rc<crate::native::Startup>,tape:Tape)->Self {
        Self{startup,tape,check:None,program:None,version:None,direct:None,argument:"--version",section:"native/herdr/availability",started:false,ending:false,serial:0}
    }
    /// Tmux was already found through the startup PATH; query it with upstream's -V, without inherited tmux context.
    pub fn tmux(startup:std::rc::Rc<crate::native::Startup>,tape:Tape,path:PathBuf)->Self {
        Self{direct:Some(path),argument:"-V",section:"native/tmux/version",..Self::new(startup,tape)}
    }
    pub fn version(&self)->Option<&str>{self.version.as_deref()}
    fn lookup(&self,path:&OsStr)->io::Result<Option<PathBuf>> {
        let args=value::map(vec![("path",value::bytes(path.as_bytes())),("directory",value::bytes(self.startup.get()?.cwd.as_os_str().as_bytes()))]).encoded();
        let bytes=self.tape.call("native/herdr","program",args,||{
            match crate::launch::locate("herdr",path,&self.startup.get()?.cwd){
                Ok(path)=>Ok(value::bytes(path.as_os_str().as_bytes()).encoded()),
                Err(error)if error.kind()==io::ErrorKind::NotFound=>Ok(value::null().encoded()),
                Err(error)=>Err(error),
            }
        })?;
        let bytes=value::read(&bytes)?;let result=value::view(&bytes);
        if result.is_null(){return Ok(None)}
        let path=result.bytes().ok_or(io::ErrorKind::InvalidData)?;
        Ok(Some(PathBuf::from(OsString::from_vec(path.into()))))
    }
    fn query(&mut self,phase:Phase,now:u64)->io::Result<()> {
        let mut command=match &phase{
            Phase::Version(path)=>{let mut command=Command::new(path);command.arg(self.argument);if self.argument=="-V"{command.env_remove("TMUX").env_remove("TMUX_PANE");}command},
            Phase::Login=>{let mut command=Command::new(&self.startup.get()?.shell);command.args(["-lc","printf '\\036%s\\037' \"$PATH\""]);command},
        };
        command.current_dir(&self.startup.get()?.cwd);
        self.serial=self.serial.checked_add(1).expect("Herdr availability identity exhausted");
        let channel=Channel::start(command,self.tape.clone(),format!("{}/{}",self.section,self.serial))?;
        self.check=Some(Check{channel,phase,output:Vec::new(),received:0,deadline:now.saturating_add(WAIT),closing:false,success:false});
        Ok(())
    }
    pub fn start(&mut self,now:u64)->io::Result<()> {
        if self.started||self.ending{return Ok(())}
        if let Some(path)=self.direct.clone(){self.started=true;self.query(Phase::Version(path),now)?;return Ok(())}
        let path=self.tape.call("native/herdr","path",Vec::new(),||Ok(value::bytes(self.startup.search_path().map(OsStr::to_owned).or_else(||std::env::var_os("PATH")).unwrap_or_else(||"/usr/bin:/bin".into()).as_bytes()).encoded()))?;
        let path=value::read(&path)?;
        let path=OsStr::from_bytes(value::view(&path).bytes().ok_or(io::ErrorKind::InvalidData)?);
        let phase=self.lookup(path)?.map_or(Phase::Login,Phase::Version);
        self.query(phase,now)?;self.started=true;Ok(())
    }
    pub fn program(&self)->Option<&Path>{self.program.as_deref()}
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
        let check=self.check.take().expect("the physically released availability query");
        if self.ending||!check.success{return Ok(())}
        match check.phase {
            Phase::Version(path)=>{self.version=version(&check.output);self.program=Some(path);},
            Phase::Login=>{
                if let Some(start)=check.output.iter().rposition(|byte|*byte==30)
                    &&let Some(path)=check.output[start+1..].split(|byte|*byte==31).next().filter(|p|!p.is_empty())
                    &&let Some(program)=self.lookup(OsStr::from_bytes(path))? {
                        self.query(Phase::Version(program),now)?;
                    }
            },
        }
        Ok(())
    }
}

/// Upstream core/src/dispatch/features.rs: the first line's last word, bounded and containing a digit.
pub(crate) fn version(stdout:&[u8])->Option<String>{
    let text=String::from_utf8_lossy(stdout);
    let word=text.lines().next()?.split_whitespace().last()?;
    (word.len()<=64&&word.chars().any(|c|c.is_ascii_digit())).then(||word.to_owned())
}
