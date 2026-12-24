//! The owned PTY resource boundary. Recorded handles are identities, never host descriptors.
use crate::{io::{Descriptor,Resource},tape::Tape,value::{self,View}};
use std::{fs::File,io::{self,Read,Write},os::unix::{net::UnixStream,process::ExitStatusExt},process::{Child,Command,Stdio},ffi::OsStr,os::unix::ffi::OsStrExt};

/// The master is None once hung up: the child, unreaped, stays until its end is seen.
pub struct Physical {pub child:Child,pub master:Option<File>,pub gate:Option<UnixStream>,pub tty:Vec<u8>}
impl Physical {
 /// Waits for the child's end, its terminal closed first: Darwin does not let a session leader's end be reaped while
 /// its terminal holds output nobody read (even a SIGKILLed one: wait4 blocks for as long as the master stays open and
 /// unread), so a wait with the master open could block the helper forever.
 fn wait(&mut self)->io::Result<std::process::ExitStatus>{self.master=None;self.gate=None;self.child.wait()}
}
struct Live {physical:Physical,reaped:bool}
impl Drop for Live {fn drop(&mut self){if !self.reaped{let _=self.physical.child.kill();let _=self.physical.wait();}}}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Status {pub code:Option<i32>,pub signal:Option<i32>,pub core:bool}
impl Status {
 pub fn code(&self)->Option<i32>{self.code}
 pub(crate) fn encode(status:std::process::ExitStatus)->Vec<u8>{value::map(vec![("code",status.code().map_or_else(value::null,|n|value::signed(n.into()))),("signal",status.signal().map_or_else(value::null,|n|value::signed(n.into()))),("core",value::boolean(status.core_dumped()))]).encoded()}
 pub(crate) fn decode(bytes:&[u8])->io::Result<Self>{let owned=value::read(bytes)?;let v=value::view(&owned);let integer=|key|->io::Result<Option<i32>>{let n=v.get(key).ok_or(io::ErrorKind::InvalidData)?;if n.is_null(){Ok(None)}else{Ok(Some(n.signed().ok_or(io::ErrorKind::InvalidData)?.try_into().map_err(|_|io::ErrorKind::InvalidData)?))}};Ok(Self{code:integer("code")?,signal:integer("signal")?,core:v.get("core").and_then(View::boolean).ok_or(io::ErrorKind::InvalidData)?})}
}
pub struct Terminal {tape:Tape,section:String,live:Option<Live>,master:Option<Descriptor>,gate:Option<Descriptor>,pub tty:Vec<u8>,pub facts:Vec<u8>,pub pid:u32,pub child:Option<messages::api::SshProcess>,status:Option<Status>}
impl Terminal {
 pub fn open(tape:Tape,section:String,args:Vec<u8>,wait:bool,command:impl FnOnce(Option<&Descriptor>)->io::Result<Command>,project:impl Fn(&OsStr,&OsStr)->io::Result<Option<Vec<u8>>>)->io::Result<Self>{
  let mut tty=None;
  let mut owner=Resource::create(tape.clone(),format!("{section}/master"),args,||{let (fd,name)=interop::sys::pty().map_err(|e|io::Error::new(e.kind(),format!("native PTY allocation: {e}")))?;tty=Some(name.into_bytes());Ok(File::from(fd))})?;
  let master=owner.descriptor.as_ref().ok_or(io::ErrorKind::NotConnected)?.clone();
  let tty=tape.fact(&section,"tty",value::signed(master.id().into()).encoded(),||Ok(value::bytes(tty.as_ref().ok_or(io::ErrorKind::NotConnected)?).encoded()),|bytes|{let owned=value::read(bytes)?;Ok(value::view(&owned).bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec())})?;
  let name=std::str::from_utf8(&tty).map_err(|_|io::ErrorKind::InvalidData)?;
  let mut slave=Resource::create(tape.clone(),format!("{section}/slave"),value::bytes(&tty).encoded(),||interop::sys::terminal(name).map_err(|e|io::Error::new(e.kind(),format!("native PTY slave open: {e}"))))?;
  let slavefd=slave.descriptor.as_ref().ok_or(io::ErrorKind::NotConnected)?;
  tape.fact(&section,"initial",value::list(vec![value::signed(slavefd.id().into()),value::unsigned(80),value::unsigned(24)]).encoded(),||{interop::sys::resize(slavefd.host()?,80,24).map_err(|e|io::Error::new(e.kind(),format!("native PTY initial size: {e}")))?;Ok(Vec::new())},unit)?;
  let mut read=None;
  let mut gate=if wait{Some(Resource::create(tape.clone(),format!("{section}/gate"),value::signed(master.id().into()).encoded(),||{let (write,input)=UnixStream::pair()?;read=Some(input);Ok(write)})?)}else{None};
  let mut read=if wait{Some(Resource::open(tape.clone(),format!("{section}/gate/read"),read)?)}else{None};
  if let Some(read)=&read{let fd=read.descriptor.as_ref().ok_or(io::ErrorKind::NotConnected)?;tape.fact(&section,"inherit",value::signed(fd.id().into()).encoded(),||{unsafe extern "C"{fn fcntl(fd:i32,command:i32,...)->i32;}if unsafe{fcntl(fd.host()?,2,0)}<0{return Err(io::Error::last_os_error())}Ok(Vec::new())},unit)?;}
  let mut command=command(read.as_ref().and_then(|r|r.descriptor.as_ref()))?;
  let environment=command.get_envs().map(|(key,actual)|{
   let actual=match actual{None=>value::null(),Some(actual)=>match project(key,actual)?{Some(token)=>value::map(vec![("lease",value::bytes(&token))]),None=>value::bytes(actual.as_bytes())}};
   Ok(value::map(vec![("key",value::bytes(key.as_bytes())),("value",actual)]))
  }).collect::<io::Result<Vec<_>>>()?;
  let request=value::map(vec![("program",value::bytes(command.get_program().as_bytes())),("argv",value::list(command.get_args().map(|arg|value::bytes(arg.as_bytes())).collect())),("environment",value::list(environment)),("inherit",value::boolean(true)),("cwd",command.get_current_dir().map_or_else(value::null,|p|value::bytes(p.as_os_str().as_bytes()))),("stdio",value::list((0..3).map(|_|value::signed(slavefd.id().into())).collect())),("session",value::text("controlled")),("gate",read.as_ref().and_then(|r|r.descriptor.as_ref()).map_or_else(value::null,|fd|value::signed(fd.id().into())))]).encoded();
  let mut live=None;
  let pid=tape.fact(&section,"spawn",request,||{
   let slave=slave.physical.as_ref().ok_or(io::ErrorKind::NotConnected)?;
   command.stdin(Stdio::from(slave.try_clone()?)).stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave.try_clone()?));
   let child=interop::sys::controlled(&mut command).spawn()?;let pid=child.id();
   live=Some(Live{physical:Physical{child,master:Some(owner.physical.take().ok_or(io::ErrorKind::NotConnected)?),gate:gate.as_mut().and_then(|r|r.physical.take()),tty:tty.clone()},reaped:false});
   Ok(value::unsigned(pid.into()).encoded())
  },|bytes|{let owned=value::read(bytes)?;value::view(&owned).unsigned().ok_or_else(||io::ErrorKind::InvalidData.into()).and_then(|pid|u32::try_from(pid).map_err(|_|io::ErrorKind::InvalidData.into()))})?;
  drop(command);if let Some(read)=&mut read{read.close(||{})?;}slave.close(||{})?;
  tape.fact(&section,"nonblocking",value::signed(master.id().into()).encoded(),||{crate::io::nonblocking(master.host()?)?;Ok(Vec::new())},unit)?;
  let facts=value::map(vec![("pid",value::unsigned(pid.into())),("tty",value::bytes(&tty)),("gated",value::boolean(wait))]).encoded();
  let child=crate::process::observed::Observed::new(tape.clone(),format!("{section}/identity")).identity(pid).ok();
  owner.descriptor.take();let gate=gate.as_mut().and_then(|r|r.descriptor.take());
  Ok(Self{tape,section,live,master:Some(master),gate,tty,facts,pid,child,status:None})
 }
 pub fn descriptor(&self)->Option<Descriptor>{self.master.clone()}
 pub fn id(&self)->u32{self.pid}
 pub fn gate_descriptor(&self)->Option<Descriptor>{self.gate.clone()}
 pub fn password(&self)->io::Result<Option<bool>>{self.tape.fact(&self.section,"password",value::signed(self.fd()?.into()).encoded(),||Ok(interop::sys::password(self.master.as_ref().ok_or(io::ErrorKind::NotConnected)?.host()?).map_or_else(value::null,value::boolean).encoded()),|bytes|{let owned=value::read(bytes)?;let v=value::view(&owned);if v.is_null(){Ok(None)}else{v.boolean().map(Some).ok_or_else(||io::ErrorKind::InvalidData.into())}})}
 fn fd(&self)->io::Result<i32>{self.master.as_ref().map(Descriptor::id).ok_or_else(||io::ErrorKind::NotConnected.into())}
 pub fn read(&mut self,bytes:&mut[u8])->io::Result<usize>{let fd=self.fd()?;let live=&mut self.live;self.tape.read(&self.section,fd,bytes,|bytes|live.as_mut().ok_or(io::ErrorKind::NotConnected)?.physical.master.as_mut().ok_or(io::ErrorKind::NotConnected)?.read(bytes))}
 pub fn write(&mut self,bytes:&[u8])->io::Result<usize>{let fd=self.fd()?;let live=&mut self.live;self.tape.write(&self.section,fd,bytes,|bytes|live.as_mut().ok_or(io::ErrorKind::NotConnected)?.physical.master.as_mut().ok_or(io::ErrorKind::NotConnected)?.write(bytes))}
 pub fn gate(&mut self,bytes:&[u8])->io::Result<usize>{let fd=self.gate.as_ref().ok_or(io::ErrorKind::NotConnected)?.id();let live=&mut self.live;self.tape.write(&format!("{}/gate",self.section),fd,bytes,|bytes|live.as_mut().and_then(|p|p.physical.gate.as_mut()).ok_or(io::ErrorKind::NotConnected)?.write(bytes))}
 pub fn release(&mut self)->io::Result<()>{let Some(fd)=&self.gate else{return Ok(())};let live=&mut self.live;self.tape.fact(&self.section,"release",value::signed(fd.id().into()).encoded(),||{drop(live.as_mut().ok_or(io::ErrorKind::NotConnected)?.physical.gate.take());Ok(Vec::new())},unit)?;self.gate=None;Ok(())}
 /// Bytes typed into the terminal that its program has not read yet, asked through its program side opened by path.
 /// The terminal's foreground process group, as its program side has it now.
 pub fn group(&self)->io::Result<i32>{let fd=self.master.as_ref().ok_or(io::ErrorKind::NotConnected)?;self.tape.fact(&self.section,"group",value::signed(fd.id().into()).encoded(),||crate::process::group(fd.host()?).map(|group|value::signed(group.into()).encoded()),|bytes|value::view(&value::read(bytes)?).signed().and_then(|group|i32::try_from(group).ok()).ok_or_else(||io::ErrorKind::InvalidData.into()))}
 pub fn unread(&self)->io::Result<usize>{self.tape.fact(&self.section,"unread",value::signed(self.fd()?.into()).encoded(),||{let path=std::str::from_utf8(&self.tty).map_err(|_|io::ErrorKind::InvalidData)?;Ok(value::unsigned(interop::sys::unread(std::os::fd::AsRawFd::as_raw_fd(&interop::sys::tty(path)?))? as u64).encoded())},|bytes|{let owned=value::read(bytes)?;value::view(&owned).unsigned().and_then(|n|usize::try_from(n).ok()).ok_or_else(||io::ErrorKind::InvalidData.into())})}
 pub fn resize(&self,cols:u16,rows:u16,resize:impl FnOnce(i32,u16,u16)->io::Result<()>)->io::Result<()>{let fd=self.fd()?;self.tape.fact(&self.section,"resize",value::list(vec![value::signed(fd.into()),value::unsigned(cols.into()),value::unsigned(rows.into())]).encoded(),||{resize(self.master.as_ref().ok_or(io::ErrorKind::NotConnected)?.host()?,cols,rows)?;Ok(Vec::new())},unit)?;Ok(())}
 pub fn foreground(&self)->io::Result<Vec<messages::api::MuxProgram>>{crate::process::observed::Observed::new(self.tape.clone(),format!("{}/foreground",self.section)).foreground(self.master.as_ref().ok_or(io::ErrorKind::NotConnected)?,Some(std::path::Path::new(std::ffi::OsStr::from_bytes(&self.tty))))}
 pub fn identity(&self,pid:u32)->io::Result<messages::api::SshProcess>{crate::process::observed::Observed::new(self.tape.clone(),format!("{}/process",self.section)).identity(pid)}
 pub fn try_wait(&mut self)->io::Result<Option<Status>>{
  if let Some(status)=&self.status{return Ok(Some(status.clone()))}
  let live=&mut self.live;let status=self.tape.fact(&self.section,"exit",value::unsigned(self.pid.into()).encoded(),||{let p=live.as_mut().ok_or(io::ErrorKind::NotConnected)?;let status=p.physical.child.try_wait()?;if status.is_some(){p.reaped=true;}Ok(status.map_or_else(||value::null().encoded(),Status::encode))},|bytes|{if value::view(&value::read(bytes)?).is_null(){Ok(None)}else{Status::decode(bytes).map(Some)}})?;
  self.status=status.clone();Ok(status)
 }
 /// Hangs its terminal up, as upstream's close (2dc162c9 core system/effects.rs `hangup`): SIGHUP to the terminal's
 /// foreground group and the child, then the master (and an unreleased gate) closes. Its end is seen later (`try_wait`).
 pub fn hangup(&mut self)->io::Result<()>{
  let args=value::list(vec![value::signed(self.fd()?.into()),value::unsigned(self.pid.into())]).encoded();
  let (master,pid,live)=(&self.master,self.pid,&mut self.live);
  self.tape.fact(&self.section,"hangup",args,||{let p=live.as_mut().ok_or(io::ErrorKind::NotConnected)?;interop::sys::hangup(master.as_ref().ok_or(io::ErrorKind::NotConnected)?.host()?,pid);p.physical.master=None;p.physical.gate=None;Ok(Vec::new())},unit)?;
  self.master=None;self.gate=None;Ok(())
 }
 pub fn kill(&mut self)->io::Result<()>{let live=&mut self.live;self.tape.fact(&self.section,"signal",value::list(vec![value::unsigned(self.pid.into()),value::signed(9)]).encoded(),||{live.as_mut().ok_or(io::ErrorKind::NotConnected)?.physical.child.kill()?;Ok(Vec::new())},unit)?;Ok(())}
 pub fn wait(&mut self)->io::Result<Status>{if let Some(status)=&self.status{return Ok(status.clone())}let live=&mut self.live;let status=self.tape.fact(&self.section,"wait",value::unsigned(self.pid.into()).encoded(),||{let p=live.as_mut().ok_or(io::ErrorKind::NotConnected)?;let status=p.physical.wait()?;p.reaped=true;Ok(Status::encode(status))},Status::decode)?;self.status=Some(status.clone());Ok(status)}
 pub fn close(&mut self)->io::Result<()>{
  if self.master.is_none(){return Ok(())}if self.status.is_none(){return Err(io::ErrorKind::WouldBlock.into())}
  let args=value::list(vec![value::signed(self.fd()?.into()),value::unsigned(self.pid.into()),self.gate.as_ref().map_or_else(value::null,|fd|value::signed(fd.id().into()))]).encoded();
  let live=&mut self.live;self.tape.fact(&self.section,"close",args,||{drop(live.take());Ok(Vec::new())},unit)?;self.master=None;self.gate=None;Ok(())
 }
}

fn unit(bytes:&[u8])->io::Result<()>{if bytes.is_empty(){Ok(())}else{Err(io::ErrorKind::InvalidData.into())}}
