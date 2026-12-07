//! Native startup resource facts. No construction effects occur before Tape selects live or replay.
use crate::{io::Descriptor,tape::Tape,value::{self,View}};
use std::{cell::{Cell,OnceCell,RefCell},fs::File,io,os::{fd::AsRawFd,unix::{ffi::{OsStrExt,OsStringExt},fs::{DirBuilderExt,MetadataExt,OpenOptionsExt,PermissionsExt}}},path::PathBuf,rc::Rc};

pub struct Startup {tape:Tape,context:OnceCell<Context>,owner:OnceCell<Owner>,inputs:Inputs,search_path:OnceCell<std::ffi::OsString>,search_home:OnceCell<Option<PathBuf>>,searching:Cell<bool>}
/// `environment`: the INTEGRATION names this process was started with.
pub struct Context {pub root:Option<PathBuf>,pub os:Option<String>,pub shell:Option<PathBuf>,pub cwd:PathBuf,pub home:Option<PathBuf>,pub image:PathBuf,pub uid:u32,pub pid:u32,pub environment:Vec<(String,String)>,pub mode:Option<String>}
/// What the app sets on its local helper for every shell that helper starts (upstream HerdrLaunch.nativeEnvironment's
/// executables, which its wrappers and codex-chat-hook.sh run; the transport its panes' logins take, relay.rs `Mode`):
/// Native::environment passes on those set, to a multiplexer's pane too whatever its server was started with (one
/// unset is not passed: the shell keeps its own environment's).
pub const INTEGRATION:[&str;3]=["DISPATCH_EXECUTABLE","DISPATCH_HELPER_EXECUTABLE","DISPATCH_TRANSPORT"];
pub struct Owner {pub os:Option<String>,pub shell:PathBuf,pub cwd:PathBuf,pub home:PathBuf,pub image:PathBuf,pub path:PathBuf,pub uid:u32,pub pid:u32,tape:Tape,descriptor:Descriptor,lock:RefCell<Option<File>>,closed:Cell<bool>}
fn path(v:View<'_>,key:&str)->io::Result<PathBuf>{Ok(PathBuf::from(std::ffi::OsString::from_vec(v.get(key).and_then(View::bytes).ok_or(io::ErrorKind::InvalidData)?.to_vec())))}
pub(crate) use crate::io::Inputs;

impl Startup {
 pub(crate) fn registry(home:&std::path::Path,root:Option<&std::path::Path>)->PathBuf{root.unwrap_or(home).join(".dispatch/run")}
 pub fn new(tape:Tape)->Rc<Self>{Rc::new(Self{tape:tape.clone(),context:OnceCell::new(),owner:OnceCell::new(),inputs:Inputs::new(tape.clone()),search_path:OnceCell::new(),search_home:OnceCell::new(),searching:Cell::new(false)})}
 pub fn searching(&self)->bool{self.searching.get()}
 pub fn search_pending(&self,pending:bool){self.searching.set(pending)}
 pub fn search_path(&self)->Option<&std::ffi::OsStr>{self.search_path.get().map(|path|path.as_os_str())}
 pub fn searched(&self,path:std::ffi::OsString,home:Option<std::ffi::OsString>){let _=self.search_path.set(path);let _=self.search_home.set(home.map(PathBuf::from));}
 /// The login shell's HOME when it was queried, else the process's startup HOME (0.1.9 helper main.rs:237-281).
 pub fn login_home(&self)->io::Result<Option<&std::path::Path>>{Ok(self.search_home.get().and_then(Option::as_deref).or(self.context()?.home.as_deref()))}
 pub fn inputs(&self)->Inputs{self.inputs.clone()}
 pub fn context(&self)->io::Result<&Context>{
  if let Some(context)=self.context.get(){return Ok(context)}
  let context=self.tape.fact("native/startup","context",Vec::new(),||{
   unsafe extern "C"{fn geteuid()->u32;}
   let home=std::env::var_os("HOME");let shell=std::env::var_os("SHELL");
   let mode=std::env::args().nth(1).filter(|mode|mode=="login");
   Ok(value::map(vec![("root",std::env::var_os("DISPATCH_TEST_ROOT").map_or_else(value::null,|v|value::bytes(v.as_bytes()))),("os",value::text(std::env::consts::OS)),("shell",shell.map_or_else(value::null,|v|value::bytes(v.as_bytes()))),("cwd",value::bytes(std::env::current_dir()?.as_os_str().as_bytes())),("home",home.map_or_else(value::null,|v|value::bytes(v.as_bytes()))),("image",value::bytes(crate::process::raw(std::process::id())?.process.executable.as_bytes())),("uid",value::unsigned(unsafe{geteuid()}.into())),("pid",value::unsigned(std::process::id().into())),("environment",value::list(INTEGRATION.iter().filter_map(|name|Some(value::list(vec![value::text(name),value::text(&std::env::var(name).ok()?)]))).collect())),("mode",mode.map_or_else(value::null,|mode|value::text(&mode)))]).encoded())
  },|bytes|{
   let owned=value::read(bytes)?;let context=value::view(&owned);
   let uid:u32=context.get("uid").and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData)?.try_into().map_err(|_|io::ErrorKind::InvalidData)?;
   let pid:u32=context.get("pid").and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData)?.try_into().map_err(|_|io::ErrorKind::InvalidData)?;
   let optional=|key|{let value=context.get(key).ok_or(io::ErrorKind::InvalidData)?;if value.is_null(){Ok(None)}else{path(context,key).map(Some)}};
   let os=context.get("os").map(|v|v.string().filter(|os|matches!(*os,"macos"|"linux")).map(str::to_owned).ok_or(io::ErrorKind::InvalidData)).transpose()?;
   Ok(Context{root:if context.get("root").is_some(){optional("root")?}else{None},os,shell:optional("shell")?,cwd:path(context,"cwd")?,home:optional("home")?,image:path(context,"image")?,uid,pid,environment:context.get("environment").map(|v|v.array().ok_or(io::ErrorKind::InvalidData)?.map(|pair|match pair.array().and_then(|p|p.map(|v|v.string()).collect::<Option<Vec<_>>>()).as_deref(){Some(&[name,value])=>Ok((name.to_owned(),value.to_owned())),_=>Err(io::ErrorKind::InvalidData.into())}).collect::<io::Result<Vec<_>>>()).transpose()?.unwrap_or_default(),mode:context.get("mode").and_then(View::string).map(str::to_owned)})
  })?;
  let _=self.context.set(context);Ok(self.context.get().expect("startup context captured"))
 }
 pub fn get(&self)->io::Result<&Owner>{
  if let Some(owner)=self.owner.get(){return if owner.closed.get(){Err(io::ErrorKind::NotConnected.into())}else{Ok(owner)}}
  let context=self.context()?;
  let (shell,cwd,home,image,uid,pid)=(context.shell.clone().unwrap_or_else(||"/bin/sh".into()),context.cwd.clone(),context.home.clone().ok_or_else(||io::Error::other("HOME is not set"))?,context.image.clone(),context.uid,context.pid);
  let directory=Self::registry(&home,context.root.as_deref());
  for directory in [directory.parent().expect("registry parent"),directory.as_path()]{
   let (isdir,owner,mode)=self.tape.fact("native/startup","parent",value::bytes(directory.as_os_str().as_bytes()).encoded(),||{
    match mkdir(directory){Ok(())=>{},Err(error)if error.kind()==io::ErrorKind::AlreadyExists=>{},Err(error)=>return Err(error)}
    let m=std::fs::symlink_metadata(&directory)?;
    Ok(value::map(vec![("directory",value::boolean(m.is_dir())),("uid",value::unsigned(m.uid().into())),("mode",value::unsigned(m.permissions().mode().into()))]).encoded())
   },|bytes|{
    let owned=value::read(bytes)?;let m=value::view(&owned);
    Ok((m.get("directory").and_then(View::boolean).ok_or(io::ErrorKind::InvalidData)?,m.get("uid").and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData)?,m.get("mode").and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData)?))
   })?;
   if !isdir||owner!=uid as u64||mode&0o022!=0{return Err(io::Error::new(io::ErrorKind::PermissionDenied,"native startup parent is writable by another account"))}
  }
  let mut physical=None;
  let descriptor=self.tape.descriptor("native/startup","lock",value::bytes(directory.as_os_str().as_bytes()).encoded(),||{
   static NEXT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
   let path=(0..).find_map(|_|{let path=directory.join(format!("native-{pid}-{}",NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed)));match mkdir(&path){Ok(())=>Some(Ok(path)),Err(error)if error.kind()==io::ErrorKind::AlreadyExists=>None,Err(error)=>Some(Err(error))}}).expect("native directory search has no finite bound")?;
   let opened=(||{let file=File::options().read(true).write(true).create_new(true).mode(0o600).open(path.join("lock"))?;file.lock()?;Ok::<_,io::Error>(file)})();
   let file=match opened{Ok(file)=>file,Err(error)=>{let _=std::fs::remove_dir_all(&path);return Err(error)}};
   let fd=file.as_raw_fd();physical=Some((path,file));Ok(fd)
  })?;
  let path=self.tape.fact("native/startup","owner",value::signed(descriptor.id().into()).encoded(),||Ok(value::bytes(physical.as_ref().ok_or(io::ErrorKind::NotConnected)?.0.as_os_str().as_bytes()).encoded()),|bytes|{let owned=value::read(bytes)?;Ok(PathBuf::from(std::ffi::OsString::from_vec(value::view(&owned).bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec())))})?;
  let lock=physical.map(|(_,file)|file);
  let _=self.owner.set(Owner{os:context.os.clone(),shell,cwd,home,image,path,uid,pid,tape:self.tape.clone(),descriptor,lock:RefCell::new(lock),closed:Cell::new(false)});
  Ok(self.owner.get().expect("startup owner acquired"))
 }
 pub fn close(&self)->io::Result<()>{if let Some(owner)=self.owner.get(){owner.close()?}Ok(())}
}
impl Owner {
 fn close(&self)->io::Result<()>{
  if self.closed.get(){return Ok(())}
  self.tape.fact("native/startup","close",value::list(vec![value::signed(self.descriptor.id().into()),value::bytes(self.path.as_os_str().as_bytes())]).encoded(),||{drop(self.lock.borrow_mut().take());std::fs::remove_dir_all(&self.path)?;Ok(Vec::new())},|bytes|if bytes.is_empty(){Ok(())}else{Err(io::ErrorKind::InvalidData.into())})?;
  self.closed.set(true);Ok(())
 }
}
impl Drop for Owner{fn drop(&mut self){if self.lock.get_mut().take().is_some(){let _=std::fs::remove_dir_all(&self.path);}}}

impl Owner {
 /// `environment` (Native::environment) is set where the helper sets nothing for the shell itself.
 pub fn prepare(&self,original:Option<&str>,integration:&crate::startup::Integration,environment:&[(String,String)])->io::Result<std::process::Command>{
  let content=value::list(vec![value::text(&integration.posix),value::text(&integration.fish),value::boolean(integration.lasting),value::list(integration.wrappers.iter().map(|(name,script)|value::list(vec![value::text(name),value::text(script)])).collect())]).encoded();
  let variant=messages::sha256::hash(&content).iter().map(|byte|format!("{byte:02x}")).collect::<String>();let directory=self.path.join(&variant);
  let plan=|path:&std::path::Path,env:&dyn Fn(&str)->Option<std::ffi::OsString>,dir:&dyn Fn(&std::path::Path)->bool|{
   let resources=crate::startup::resources(env,&self.image);
   crate::startup::prepare(&self.shell,&self.home,&path,&self.image,original,Some(integration),resources.as_deref(),env,dir)
  };
  let (mut command,files,selected)=self.tape.fact("native/startup","prepare",original.map_or_else(value::null,value::text).encoded(),||{
   let variables=RefCell::new(Vec::new());let directories=RefCell::new(Vec::new());
   let env=|key:&str|{let v=std::env::var_os(key);variables.borrow_mut().push((key.to_owned(),v.clone()));v};
   let dir=|path:&std::path::Path|{let v=path.is_dir();directories.borrow_mut().push((path.to_owned(),v));v};
   let _=plan(&directory,&env,&dir);
   Ok(value::map(vec![
    ("path",value::bytes(directory.as_os_str().as_bytes())),("integration",value::bytes(&content)),
    ("environment",value::list(variables.into_inner().into_iter().map(|(key,v)|value::map(vec![("key",value::text(&key)),("value",v.map_or_else(value::null,|v|value::bytes(v.as_bytes())))])).collect())),
    ("directories",value::list(directories.into_inner().into_iter().map(|(path,v)|value::map(vec![("path",value::bytes(path.as_os_str().as_bytes())),("directory",value::boolean(v))])).collect()))
   ]).encoded())
  },|bytes|{
   let owned=value::read(bytes)?;let p=value::view(&owned);let invalid=Cell::new(false);let at=Cell::new(0usize);let next=Cell::new(0usize);
   let variables=p.get("environment").and_then(View::array).ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
   let directories=p.get("directories").and_then(View::array).ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
   let env=|key:&str|{
    let index=at.get();at.set(index+1);
    let Some(v)=variables.get(index).filter(|v|v.get("key").and_then(View::string)==Some(key)).and_then(|v|v.get("value"))else{invalid.set(true);return None};
    if v.is_null(){None}else{match v.bytes(){Some(v)=>Some(std::ffi::OsString::from_vec(v.to_vec())),None=>{invalid.set(true);None}}}
   };
   let dir=|path:&std::path::Path|{
    let index=next.get();next.set(index+1);
    match directories.get(index).filter(|v|v.get("path").and_then(View::bytes)==Some(path.as_os_str().as_bytes())).and_then(|v|v.get("directory")).and_then(View::boolean){Some(v)=>v,None=>{invalid.set(true);false}}
   };
   let selected=if p.get("path").is_some(){path(p,"path")?}else{self.path.clone()};
   if p.get("integration").is_some_and(|v|v.bytes()!=Some(content.as_slice())){return Err(io::ErrorKind::InvalidData.into())}
   let result=plan(&selected,&env,&dir);
   if invalid.get()||at.get()!=variables.len()||next.get()!=directories.len(){return Err(io::ErrorKind::InvalidData.into())}
   Ok((result.0,result.1,selected))
  })?;
  for (name,bytes) in files {let relative=selected.strip_prefix(&self.path).map_err(io::Error::other)?.join(name);self.install(&relative.to_string_lossy(),&bytes,false)?;}
  for (name,value) in environment {if !command.get_envs().any(|(key,_)|key==name.as_str()){command.env(name,value);}}
  Ok(command)
 }
 pub(crate) fn install(&self,name:&str,bytes:&[u8],executable:bool)->io::Result<()>{
  use std::io::Write;
  let path=self.path.join(name);let section=format!("native/startup/file/{name}");let mut file=None;
  let opened=self.tape.descriptor(&section,"open",value::bytes(path.as_os_str().as_bytes()).encoded(),||{
   if let Some(parent)=path.parent(){std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;}
   let f=File::options().write(true).create_new(true).mode(if executable{0o700}else{0o600}).open(&path)?;let fd=f.as_raw_fd();file=Some(f);Ok(fd)
  });
  let fd=match opened{
   Ok(fd)=>fd,
   Err(error)if error.kind()==io::ErrorKind::AlreadyExists=>{
    let current=self.tape.fact(&section,"read",value::bytes(path.as_os_str().as_bytes()).encoded(),||std::fs::read(&path),|v|Ok(v.to_vec()))?;
    return if current==bytes {Ok(())}else{Err(io::Error::other("native startup files changed within one owner"))}
   }
   Err(error)=>return Err(error),
  };
  let mut at=0;
  for _ in 0..{if at==bytes.len(){break}let n=self.tape.write(&section,fd.id(),&bytes[at..],|bytes|file.as_mut().ok_or(io::ErrorKind::NotConnected)?.write(bytes))?;if n==0{return Err(io::ErrorKind::WriteZero.into())}at+=n;}
  self.tape.fact(&section,"close",value::signed(fd.id().into()).encoded(),||{drop(file.take());Ok(Vec::new())},|bytes|if bytes.is_empty(){Ok(())}else{Err(io::ErrorKind::InvalidData.into())})?;
  Ok(())
 }
}
/// A private folder at `path`; an error names the path (a fixture's missing test root otherwise said only 'No such
/// file or directory').
fn mkdir(path:&std::path::Path)->io::Result<()>{std::fs::DirBuilder::new().mode(0o700).create(path).map_err(|error|io::Error::new(error.kind(),format!("{}: {error}",path.display())))}
#[cfg(test)]
#[path="startup.test.rs"]
mod tests;
