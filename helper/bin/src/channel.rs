//! Owned external native process streams. Replay checks sends and never starts a process.
#[path="channel/socket.rs"]
pub mod socket;
pub(crate) mod listener;
pub(crate) mod relay;
use crate::{reactor::{Exit, Reactor}, tape::Tape, value};
use std::{collections::VecDeque, fs::File, io::{self, Read, Write}, os::{fd::{AsFd, AsRawFd, RawFd, FromRawFd, IntoRawFd}, unix::{ffi::OsStrExt, process::ExitStatusExt}},
    process::{Child, Command, Stdio}};

pub enum Event {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Eof { stderr: bool },
    Connected,
    Written { tag: u64, count: usize, complete: bool },
    Exit { code: Option<i32>, signal: Option<i32> },
}
struct Send { tag: u64, bytes: Vec<u8>, offset: usize }
type Environment = std::collections::BTreeMap<String, Vec<u8>>;
type SelectEnvironment = Box<dyn FnOnce(Environment) -> io::Result<Environment>>;
struct Process {
    owned: bool,
    child: Option<Child>,
    input: Option<File>,
    output: Option<File>,
    error: Option<File>,
    reactor: Reactor,
    exit: Option<Exit>,
    connecting: bool,
}
impl Process {
    fn signal(&mut self)->io::Result<()> {
        if self.owned&&let Some(child)=&mut self.child {
            unsafe extern "C"{fn kill(pid:i32,signal:i32)->i32;}
            // The unreaped child pins its group. Darwin can report EPERM for an empty group.
            if unsafe{kill(-(child.id() as i32),9)}!=0 {
                let error=io::Error::last_os_error();
                if error.raw_os_error()==Some(1)&&child.try_wait()?.is_some(){self.child=None;}
                else if error.raw_os_error()!=Some(3){return Err(error)}
            }
        }
        if !self.owned{self.child=None;self.exit=None;}
        self.input=None;self.output=None;self.error=None;Ok(())
    }
    fn finished(&mut self)->io::Result<bool>{
        if let Some(child)=&mut self.child {
            if child.try_wait()?.is_none(){return Ok(false)}
            self.child=None;
        }
        self.exit=None;Ok(true)
    }
    fn start(command: &mut Command,owned:bool) -> io::Result<Self> {
        // An app-server has pipes, not a controlling terminal.
        let reactor=Reactor::new()?;
        if owned{interop::sys::detached(command);}else{use std::os::unix::process::CommandExt;command.process_group(0);}
        if owned{command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());}
        else{command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());}
        let mut child = command.spawn()?;
        // SAFETY: each standard-stream descriptor is transferred exactly once into File.
        let input=child.stdin.take().map(|p|unsafe {File::from_raw_fd(p.into_raw_fd())});
        let output=child.stdout.take().map(|p|unsafe {File::from_raw_fd(p.into_raw_fd())});
        let error=child.stderr.take().map(|p|unsafe {File::from_raw_fd(p.into_raw_fd())});
        let mut process=Self { owned,child:Some(child),input,output,error,reactor,exit:None,connecting:false };
        let result=(|| {
            for fd in [process.input.as_ref(),process.output.as_ref(),process.error.as_ref()].into_iter().flatten().map(AsRawFd::as_raw_fd) {
                crate::io::nonblocking(fd)?;
            }
            for fd in [process.output.as_ref(),process.error.as_ref()].into_iter().flatten(){process.reactor.interest(fd.as_raw_fd(),true,false)?;}
            process.exit=Some(process.reactor.child(process.child.as_ref().unwrap().id())?);
            Ok(())
        })();
        if let Err(error)=result {process.owned=true;process.stop()?;return Err(error)}
        Ok(process)
    }
    fn connect(address:&socket::Address)->io::Result<Self> {
        let mut reactor=Reactor::new()?;
        let input=socket::start(address)?;
        let output=input.try_clone()?;
        reactor.interest(input.as_raw_fd(),false,true)?;
        Ok(Self {owned:false,child:None,input:Some(input),output:Some(output),error:None,reactor,exit:None,connecting:true})
    }
    fn accepted(stream:std::os::unix::net::UnixStream)->io::Result<Self>{
        let mut reactor=Reactor::new()?;
        stream.set_nonblocking(true)?;
        // Ownership moves once from the accepted socket into the channel's ordinary file engine.
        let input=unsafe{File::from_raw_fd(stream.into_raw_fd())};let output=input.try_clone()?;
        reactor.interest(output.as_raw_fd(),true,false)?;
        Ok(Self{owned:false,child:None,input:Some(input),output:Some(output),error:None,reactor,exit:None,connecting:false})
    }
    fn stop(&mut self) -> io::Result<()> {
        self.signal()?;
        if let Some(child)=&mut self.child{child.wait()?;}
        self.child=None;self.exit=None;Ok(())
    }
}
impl Drop for Process {fn drop(&mut self){let _=self.stop();}}

pub struct Channel {
    tape:Tape,
    section:String,
    /// The reader that looks at this stream in turn with others (the section they are all under), if one does.
    reader:Option<String>,
    process:Option<Process>,
    descriptor:Option<crate::io::Descriptor>,
    send:VecDeque<Send>,
    pending:usize,
    ended:bool,
    closing:bool,
    released:bool,
    reading:bool,
    write_closed:bool,
    pub pid:Option<u32>,
}
impl Channel {
    fn resource(tape:&Tape,section:&str,process:&Option<Process>)->io::Result<crate::io::Descriptor>{
        tape.descriptor(&format!("{section}/resource"),"open",Vec::new(),||process.as_ref().map(|p|p.reactor.fd()).ok_or_else(||io::ErrorKind::NotConnected.into()))
    }
    pub fn start(command:Command,tape:Tape,section:String)->io::Result<Self>{Self::spawn(command,tape,section,true,None)}
    /// An explicitly started persistent service outlives this helper. Observe/reap it while retained;
    /// closing releases our process observation without signalling or waiting for the service to exit.
    pub(crate) fn daemon(command:Command,tape:Tape,section:String)->io::Result<Self>{Self::spawn(command,tape,section,false,None)}
    /// Only the fixed names and parent identity enter the capture; values are read inside live spawn. A `command` that
    /// names the parent's executable is recorded with that path on every system; Linux runs the parent's own image
    /// (/proc/<pid>/exe) under it.
    pub(crate) fn inherit(command:Command,parent:messages::api::SshProcess,names:&[&str],tape:Tape,section:String)->io::Result<Self>{
        Self::spawn(command,tape,section,true,Some((parent,names,None)))
    }
    /// Select further credentials inside the live spawn, under the same verified parent and final identity fence.
    pub(crate) fn inherit_selected(command:Command,parent:messages::api::SshProcess,names:&[&str],tape:Tape,section:String,
        select:impl FnOnce(Environment)->io::Result<Environment>+'static)->io::Result<Self>{
        Self::spawn(command,tape,section,true,Some((parent,names,Some(Box::new(select)))))
    }
    fn spawn(mut command:Command,tape:Tape,section:String,owned:bool,inherit:Option<(messages::api::SshProcess,&[&str],Option<SelectEnvironment>)>)->io::Result<Self>{
        let mut fields=vec![
            ("program",value::bytes(command.get_program().as_bytes())),
            ("arguments",value::list(command.get_args().map(|v|value::bytes(v.as_bytes())).collect())),
            ("directory",command.get_current_dir().map_or_else(value::null,|v|value::bytes(v.as_os_str().as_bytes()))),
            ("environment",value::list(command.get_envs().map(|(key,v)|value::list(vec![value::bytes(key.as_bytes()),v.map_or_else(value::null,|v|value::bytes(v.as_bytes()))])).collect())),
        ];
        if let Some((parent,names,_))=&inherit {fields.push(("inherit",value::map(vec![("process",value::bytes(&parent.encoded())),("names",value::list(names.iter().map(|name|value::bytes(name.as_bytes())).collect()))])));}
        let args=value::map(fields).encoded();
        let mut process=None;
        let bytes=tape.call(&section,if owned{"start"}else{"daemon"},args,||{
            if let Some((parent,names,select))=inherit {
                use std::{ffi::OsString,os::unix::ffi::OsStringExt};
                let overrides=command.get_envs().map(|(key,value)|(key.to_owned(),value.map(ToOwned::to_owned))).collect::<Vec<_>>();
                let mut variables=crate::process::variables(&parent,names)?;
                if let Some(select)=select {variables=select(variables)?;}
                command.env_clear().envs(variables.into_iter().map(|(key,value)|(key,OsString::from_vec(value))));
                for (key,value) in overrides {if let Some(value)=value{command.env(key,value);}else{command.env_remove(key);}}
                if crate::process::snapshot(parent.pid)?.process!=parent{return Err(io::ErrorKind::NotFound.into())}
                #[cfg(target_os="linux")]
                if command.get_program()==std::ffi::OsStr::new(&parent.executable){
                    use std::os::unix::process::CommandExt;
                    let mut image=Command::new(format!("/proc/{}/exe",parent.pid));
                    image.arg0(command.get_program()).args(command.get_args()).env_clear();
                    for (key,value) in command.get_envs() {if let Some(value)=value{image.env(key,value);}}
                    if let Some(directory)=command.get_current_dir(){image.current_dir(directory);}
                    command=image;
                }
            }
            let child=Process::start(&mut command,owned)?;
            let pid=child.child.as_ref().unwrap().id();process=Some(child);
            Ok(value::unsigned(u64::from(pid)).encoded())
        })?;
        let result=value::read(&bytes)?;
        let pid=value::view(&result).unsigned().and_then(|v|v.try_into().ok()).ok_or(io::ErrorKind::InvalidData)?;
        let descriptor=Some(Self::resource(&tape,&section,&process)?);
        Ok(Self {tape,section,reader:None,process,descriptor,send:VecDeque::new(),pending:0,ended:false,closing:false,released:false,reading:true,write_closed:false,pid:Some(pid)})
    }
    /// The native backend validates endpoint ownership and peer identity before attachment/handshake.
    pub fn connect(address:socket::Address,tape:Tape,section:String)->io::Result<Self>{
        use std::os::unix::ffi::OsStrExt;
        let args=match &address {socket::Address::Unix(path)=>value::map(vec![("unix",value::bytes(path.as_os_str().as_bytes()))]),
            socket::Address::Tcp(address)=>value::map(vec![("tcp",value::text(&address.to_string()))])}.encoded();
        let mut process=None;
        tape.call(&section,"connect",args,||{process=Some(Process::connect(&address)?);Ok(Vec::new())})?;
        let descriptor=Some(Self::resource(&tape,&section,&process)?);
        Ok(Self {tape,section,reader:None,process,descriptor,send:VecDeque::new(),pending:0,ended:false,closing:false,released:false,reading:true,write_closed:false,pid:None})
    }
    /// An accepted connection is borrowed from its peer: close releases our descriptors and never signals it.
    /// Replay has no socket; the existing channel engine consumes its recorded bytes and physical write counts.
    pub fn accepted(stream:Option<std::os::unix::net::UnixStream>,tape:Tape,section:String)->io::Result<Self>{
        let mut process=None;
        tape.call(&section,"accepted",Vec::new(),||{
            process=Some(Process::accepted(stream.ok_or(io::ErrorKind::NotConnected)?)?);Ok(Vec::new())
        })?;
        let descriptor=Some(Self::resource(&tape,&section,&process)?);
        Ok(Self{tape,section,reader:None,process,descriptor,send:VecDeque::new(),pending:0,ended:false,closing:false,released:false,reading:true,write_closed:false,pid:None})
    }
    /// Stop reading when a relay's destination is full, while its write completions keep progressing.
    pub fn reading(&mut self,enabled:bool)->io::Result<()> {
        if self.reading==enabled{return Ok(())}
        self.tape.call(&self.section,"reading",value::boolean(enabled).encoded(),||{
            if let Some(process)=&mut self.process
                &&let Some(output)=&process.output {
                process.reactor.interest(output.as_raw_fd(),enabled,false)?;
            }
            Ok(Vec::new())
        })?;
        self.reading=enabled;Ok(())
    }
    /// Release only our write direction after its last byte was physically written; reads remain live.
    pub fn eof(&mut self)->io::Result<()> {
        if self.write_closed{return Ok(())}
        if !self.send.is_empty(){return Err(io::ErrorKind::WouldBlock.into())}
        let owned=self.pid.is_some();
        self.tape.call(&self.section,"write-eof",Vec::new(),||{
            if let Some(process)=&mut self.process&&let Some(input)=&process.input {
                // A socket's duplicate read descriptor stays open, so shutdown its write half.
                // A child's stdin is a pipe: dropping our last writer is its EOF.
                if !owned{
                    interop::sys::eof(input.as_fd())?;
                }
                process.reactor.interest(input.as_raw_fd(),false,false)?;
                process.input=None;
            }
            Ok(Vec::new())
        })?;
        self.write_closed=true;Ok(())
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.descriptor.clone().map(|fd|vec![(fd,false)]).unwrap_or_default()}
    /// Kernel-authenticated Unix peer facts; attached peers are observed and never owned or signalled.
    pub fn peer(&self)->io::Result<messages::api::SshProcess>{
        if self.pid.is_some(){return Err(io::ErrorKind::InvalidInput.into())}
        let bytes=self.tape.call(&self.section,"peer",Vec::new(),||{
            let fd=self.process.as_ref().and_then(|p|p.input.as_ref()).ok_or(io::ErrorKind::NotConnected)?.as_raw_fd();
            crate::process::peer(fd).map(|process|process.encoded())
        })?;
        messages::api::SshProcess::decode(&bytes).ok_or_else(||io::ErrorKind::InvalidData.into())
    }
    pub fn send(&mut self,tag:u64,bytes:Vec<u8>)->io::Result<()>{
        if !self.writable(){return Err(io::ErrorKind::BrokenPipe.into())}
        if bytes.len()>8_388_608usize.saturating_sub(self.pending){return Err(io::ErrorKind::InvalidInput.into())}
        let args=value::map(vec![("tag",value::unsigned(tag)),("bytes",value::bytes(&bytes))]).encoded();
        self.tape.call(&self.section,"send",args,||Ok(Vec::new()))?;
        self.pending+=bytes.len();self.send.push_back(Send{tag,bytes,offset:0});
        if let Some(process)=&mut self.process {
            process.reactor.interest(process.input.as_ref().ok_or(io::ErrorKind::BrokenPipe)?.as_raw_fd(),false,true)?;
        }
        Ok(())
    }
    /// Read in turn with the other streams under `reader` (`Tape::ready_among`).
    pub fn reader(&mut self,reader:String){self.reader=Some(reader);}
    /// Writes are still taken: not ended, closing, or released (eof, or a refused write).
    pub fn writable(&self)->bool{!(self.ended||self.closing||self.write_closed)}
    /// One completion, so a continuously writing native process cannot monopolize the helper loop.
    pub fn step(&mut self)->io::Result<Option<Event>>{
        if self.ended||self.closing{return Ok(None)}
        let process=&mut self.process;let send=&self.send;let reading=self.reading;
        let Some((args,result))=self.tape.ready_among(self.reader.as_deref(),&self.section,"io",||{
            let process=process.as_mut()?;let mut refused=Vec::new();
            let result=(||->io::Result<Option<(Vec<u8>,Vec<u8>)>>{
                let ready=process.reactor.poll()?;
                if process.connecting {
                    if !ready.is_some_and(|r|r.write&&process.input.as_ref().is_some_and(|p|r.fd==p.as_raw_fd())) {return Ok(None)}
                    socket::complete(process.input.as_ref().unwrap().as_raw_fd())?;
                    process.connecting=false;
                    process.reactor.interest(process.input.as_ref().unwrap().as_raw_fd(),false,!send.is_empty())?;
                    process.reactor.interest(process.output.as_ref().unwrap().as_raw_fd(),true,false)?;
                    return Ok(Some((value::text("connected").encoded(),value::null().encoded())))
                }
                let mut bytes=[0u8;16_384];
                for stderr in [false,true] {
                    let read=if stderr {
                        process.error.as_mut().filter(|p|ready.is_some_and(|r|r.fd==p.as_raw_fd())).map(|p|p.read(&mut bytes))
                    }else{
                        process.output.as_mut().filter(|p|reading&&ready.is_some_and(|r|r.fd==p.as_raw_fd())).map(|p|p.read(&mut bytes))
                    };
                    match read {
                        Some(Ok(count))=>{
                            let kind=if count==0 {if stderr {"stderr-eof"}else{"stdout-eof"}}else{if stderr {"stderr"}else{"stdout"}};
                            if count==0 {
                                let fd=if stderr {process.error.as_ref().unwrap().as_raw_fd()}else{process.output.as_ref().unwrap().as_raw_fd()};
                                process.reactor.interest(fd,false,false)?;
                                if stderr {process.error=None}else{process.output=None}
                            }
                            return Ok(Some((value::text(kind).encoded(),value::bytes(&bytes[..count]).encoded())))
                        }
                        Some(Err(e)) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{},
                        Some(Err(e))=>return Err(e),None=>{},
                    }
                }
                if let Some(next)=send.front().filter(|_|process.input.as_ref().is_some_and(|p|ready.is_some_and(|r|r.fd==p.as_raw_fd()&&r.write))) {
                    let pending=&next.bytes[next.offset..];
                    let args=value::map(vec![("tag",value::unsigned(next.tag)),("bytes",value::bytes(pending))]).encoded();
                    match process.input.as_mut().ok_or(io::ErrorKind::BrokenPipe)?.write(pending) {
                        Ok(0) if !pending.is_empty()=>return Err(io::ErrorKind::WriteZero.into()),
                        Ok(count)=>return Ok(Some((args,value::unsigned(count as u64).encoded()))),
                        Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{},
                        Err(e)=>{refused=args;return Err(e)},
                    }
                }
                if process.output.is_none()&&process.error.is_none()&&(process.child.is_some()||process.input.is_none()) {
                    let status=process.child.as_mut().map(Child::try_wait).transpose()?;
                    if !matches!(status,Some(None)) {
                        let status=status.flatten();
                        process.child=None;process.exit=None;process.input=None;
                        return Ok(Some((value::text("exit").encoded(),value::map(vec![
                            ("code",status.and_then(|s|s.code()).map_or_else(value::null,|n|value::signed(i64::from(n)))),
                            ("signal",status.and_then(|s|s.signal()).map_or_else(value::null,|n|value::signed(i64::from(n)))),
                        ]).encoded())))
                    }
                }
                Ok(None)
            })();
            match result {Ok(Some((args,bytes)))=>Some((args,Ok(bytes))),Ok(None)=>None,Err(e)=>Some((refused,Err(e)))}
        })? else{return Ok(None)};
        // A refused write (its args: the bytes it could not write) releases our write direction, as eof: what the peer
        // wrote before it stopped reading is still read, up to its own end.
        if result.is_err()&&!args.is_empty(){
            if let Some(p)=&mut self.process&&let Some(input)=p.input.take(){p.reactor.interest(input.as_raw_fd(),false,false)?;}
            self.write_closed=true;self.send.clear();self.pending=0;
        }
        let result=value::read(&result?)?;let result=value::view(&result);let args=value::read(&args)?;let args=value::view(&args);
        let event=match args.string() {
            Some("connected")=>Event::Connected,
            Some("stdout")=>{if !self.reading{return Err(io::ErrorKind::InvalidData.into())}Event::Stdout(result.bytes().ok_or(io::ErrorKind::InvalidData)?.into())},
            Some("stderr")=>Event::Stderr(result.bytes().ok_or(io::ErrorKind::InvalidData)?.into()),
            Some("stdout-eof")=>Event::Eof{stderr:false},Some("stderr-eof")=>Event::Eof{stderr:true},
            Some("exit")=>{
                self.ended=true;
                let code=result.get("code").and_then(value::View::signed).map(|n|i32::try_from(n)).transpose().map_err(|_|io::ErrorKind::InvalidData)?;
                let signal=result.get("signal").and_then(value::View::signed).map(|n|i32::try_from(n)).transpose().map_err(|_|io::ErrorKind::InvalidData)?;
                Event::Exit{code,signal}
            }
            None=>{
                let next=self.send.front_mut().ok_or(io::ErrorKind::InvalidData)?;
                if args.get("tag").and_then(value::View::unsigned)!=Some(next.tag)
                    || args.get("bytes").and_then(value::View::bytes)!=Some(&next.bytes[next.offset..]) {return Err(io::ErrorKind::InvalidData.into())}
                let count:usize=result.unsigned().and_then(|n|n.try_into().ok()).filter(|n|*n<=next.bytes.len()-next.offset).ok_or(io::ErrorKind::InvalidData)?;
                next.offset+=count;self.pending-=count;
                let complete=next.offset==next.bytes.len();let tag=next.tag;
                if complete {self.send.pop_front();}
                if self.send.is_empty() {if let Some(p)=&mut self.process {p.reactor.interest(p.input.as_ref().unwrap().as_raw_fd(),false,false)?;}}
                Event::Written{tag,count,complete}
            }
            _=>return Err(io::ErrorKind::InvalidData.into()),
        };
        Ok(Some(event))
    }
    /// Start revocation without waiting on a child in the reactor thread.
    pub fn begin_close(&mut self)->io::Result<()>{
        if self.closing||self.ended{return Ok(())}
        self.tape.call(&self.section,"begin-close",Vec::new(),||{
            self.process.as_mut().map_or(Ok(Vec::new()),|p|p.signal().map(|()|Vec::new()))
        })?;
        self.closing=true;self.send.clear();self.pending=0;Ok(())
    }
    /// A successful exit/close completion has reaped the owned child and retired its IO.
    pub fn joined(&self)->bool{self.ended}
    /// Child-exit readiness wakes the parent through fds(); replay waits for the recorded close completion.
    pub fn finished(&mut self)->io::Result<bool>{
        if self.ended{return Ok(true)}
        if !self.closing{return Ok(false)}
        let process=&mut self.process;
        let result=self.tape.ready(&self.section,"closed",||{
            let result=process.as_mut().map_or(Ok(true),Process::finished);
            match result{Ok(false)=>None,Ok(true)=>Some((Vec::new(),Ok(value::boolean(true).encoded()))),Err(error)=>Some((Vec::new(),Err(error)))}
        })?;
        let Some((args,bytes))=result else{return Ok(false)};
        if !args.is_empty(){return Err(io::ErrorKind::InvalidData.into())}
        let bytes=value::read(&bytes?)?;
        if value::view(&bytes).boolean()!=Some(true){return Err(io::ErrorKind::InvalidData.into())}
        self.ended=true;Ok(true)
    }
    /// Called after normal close completion; a pending child is reported, never synchronously waited here.
    pub fn end(&mut self)->io::Result<()>{
        if self.released{return Ok(())}
        self.begin_close()?;
        if !self.finished()?{return Err(io::ErrorKind::WouldBlock.into())}
        self.tape.call(&self.section,"end",Vec::new(),||self.process.as_mut().map_or(Ok(Vec::new()),|p|p.stop().map(|()|Vec::new())))?;
        if let Some(descriptor)=self.descriptor.take(){self.tape.call(&format!("{}/resource",self.section),"close",value::signed(descriptor.id().into()).encoded(),||{self.process=None;Ok(Vec::new())})?;}
        self.send.clear();self.pending=0;self.ended=true;self.released=true;Ok(())
    }
}

#[cfg(all(test, feature = "capture"))]
#[path = "channel.test.rs"]
mod tests;
