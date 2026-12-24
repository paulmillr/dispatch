//! What the drivers need beyond interop's `sys`: waiting for writability too, non-blocking descriptors, what a terminal
//! has not taken yet. Linux and macOS: the numbers that differ are per system below.

use std::os::fd::RawFd;

/// An external descriptor's identity is data during replay, never a host handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Descriptor { Live(RawFd), Recorded { section: String, id: RawFd } }
impl Descriptor {
    pub fn id(&self) -> RawFd { match self { Self::Live(fd) | Self::Recorded { id: fd, .. } => *fd } }
    pub fn host(&self) -> std::io::Result<RawFd> {
        match self { Self::Live(fd) => Ok(*fd), Self::Recorded { section, .. } => Err(std::io::Error::new(std::io::ErrorKind::Unsupported, format!("recorded descriptor on {section} cannot enter a host syscall"))) }
    }
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: Nfds, timeout: i32) -> i32;
    fn fcntl(fd: i32, command: i32, ...) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 16;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
#[cfg(target_os = "linux")]
type Nfds = u64;
#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(target_os = "linux")]
const TIOCOUTQ: u64 = 0x5411;
// Darwin (the libc crate's BSD values): nfds_t is unsigned int, O_NONBLOCK 0x4, TIOCOUTQ _IOR('t', 115, int).
#[cfg(target_vendor = "apple")]
type Nfds = u32;
#[cfg(target_vendor = "apple")]
const O_NONBLOCK: i32 = 0x4;
#[cfg(target_vendor = "apple")]
const TIOCOUTQ: u64 = 0x40047473;

/// Bytes written to a terminal that it has not read yet (0 when unknown: not a terminal).
pub fn queued(fd: RawFd) -> usize {
    let mut n: i32 = 0;
    // SAFETY: TIOCOUTQ writes one int through the pointer, which is valid for the call.
    let ok = unsafe { ioctl(fd, TIOCOUTQ, &mut n as *mut i32) } == 0;
    if ok { n.max(0) as usize } else { 0 }
}

/// Per (descriptor, wants to write): readable (or hung up), writable; within `timeout` ms (None: no limit). Negative
/// descriptors are skipped.
pub fn wait(fds: &[(RawFd, bool)], timeout: Option<u64>) -> Vec<(bool, bool)> {
    wait_on(&fds.iter().map(|&(fd,write)|(fd,true,write)).collect::<Vec<_>>(),timeout)
}

pub fn nonblocking(fd: RawFd) -> std::io::Result<()> {
    set(fd, true)
}

pub fn blocking(fd: RawFd) -> std::io::Result<()> {
    set(fd, false)
}

fn set(fd: RawFd, on: bool) -> std::io::Result<()> {
    // SAFETY: plain fcntl calls on a descriptor the caller owns.
    let ok = unsafe {
        let flags = fcntl(fd, F_GETFL);
        flags >= 0 && fcntl(fd, F_SETFL, if on { flags | O_NONBLOCK } else { flags & !O_NONBLOCK }) >= 0
    };
    if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Poll exact read/write interests without inventing an absent descriptor.
pub fn wait_on(fds:&[(RawFd,bool,bool)],timeout:Option<u64>)->Vec<(bool,bool)>{
    let active=fds.iter().enumerate().filter(|(_,entry)|entry.0>=0&&(entry.1||entry.2)).collect::<Vec<_>>();
    assert!(!active.is_empty()||timeout.is_some(),"a blocking wait needs an interested resource or a deadline");
    let mut polled:Vec<PollFd>=active.iter().map(|&(_,&(fd,read,write))|PollFd{fd,events:if read{POLLIN}else{0}|if write{POLLOUT}else{0},revents:0}).collect();
    let timeout=timeout.map_or(-1,|t|t.min(i32::MAX as u64) as i32);
    // SAFETY: this dense host array owns no identities; it only polls the selected live descriptors.
    let count=unsafe{poll(polled.as_mut_ptr(),polled.len() as Nfds,timeout)};
    let mut ready=vec![(false,false);fds.len()];
    for (&(index,&(_,read,write)),p) in active.iter().zip(&polled){
        ready[index]=(count>0&&read&&p.revents&(POLLIN|POLLERR|POLLHUP)!=0,count>0&&write&&p.revents&(POLLOUT|POLLERR|POLLHUP)!=0);
    }
    ready
}

/// Writes what it can of `pending` without blocking; drops what went out.
pub fn flush(out: &mut impl std::io::Write, pending: &mut Vec<u8>) -> std::io::Result<()> {
    for _ in 0..pending.len() {
        if pending.is_empty() {
            break;
        }
        match out.write(pending) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => drop(pending.drain(..n)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Milliseconds since the link started.
pub fn ms(start: std::time::Instant) -> u64 { start.elapsed().as_millis() as u64 }

/// Tests' executable files, written by a child: a file this multi-threaded process held open for writing could be
/// inherited by another test's fork that has not exec'd yet, and running it would fail with ETXTBSY (text file busy).
#[cfg(test)]
pub(crate) fn executable(path: &std::path::Path, bytes: &[u8]) {
    let mut writer = std::process::Command::new("/bin/sh").args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"]).arg(path)
        .stdin(std::process::Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(&mut writer.stdin.take().unwrap(), bytes).unwrap();
    assert!(writer.wait().unwrap().success());
}

pub(crate) struct Resource<T> {pub(crate) descriptor:Option<crate::io::Descriptor>,pub(crate) physical:Option<T>,tape:crate::tape::Tape,pub(crate) section:String,named:bool}
impl<T:std::os::fd::AsRawFd> Resource<T> {
    pub(crate) fn create(tape:crate::tape::Tape,section:String,args:Vec<u8>,create:impl FnOnce()->std::io::Result<T>)->std::io::Result<Self>{
        let mut physical=None;
        let descriptor=tape.descriptor(&section,"open",args,||{let opened=create()?;let fd=opened.as_raw_fd();physical=Some(opened);Ok(fd)})?;
        Ok(Self{descriptor:Some(descriptor),physical,tape,section,named:false})
    }
    /// Attach the same owned handle to a reactor selected after its transport delivered it.
    pub(crate) fn taped(&mut self,tape:&crate::tape::Tape,section:String)->std::io::Result<()>{
        if !tape.recording() || self.tape.recording() {return Ok(())}
        let physical=self.physical.take();
        *self=Self::open(tape.clone(),section,physical)?;
        Ok(())
    }
    pub(crate) fn open(tape:crate::tape::Tape,section:String,physical:Option<T>)->std::io::Result<Self>{
        Self::create(tape,section,Vec::new(),||physical.ok_or_else(||std::io::ErrorKind::Unsupported.into()))
    }
}
impl<T> Resource<T>{
    pub(crate) fn own(tape:crate::tape::Tape,section:String,args:Vec<u8>,create:impl FnOnce()->std::io::Result<T>)->std::io::Result<Self>{
        let mut physical=None;tape.fact(&section,"open",args,||{physical=Some(create()?);Ok(Vec::new())},unit)?;
        Ok(Self{descriptor:None,physical,tape,section,named:true})
    }
    pub(crate) fn close(&mut self,after:impl FnOnce())->std::io::Result<()>{
        if self.descriptor.is_some()||self.named{let args=self.descriptor.as_ref().map_or_else(crate::value::null,|d|crate::value::signed(d.id().into())).encoded();self.tape.fact(&self.section,"close",args,||{after();self.physical.take();Ok(Vec::new())},unit)?;self.descriptor=None;self.named=false;}Ok(())
    }
}
impl<T:std::io::Read> Resource<T>{
    pub(crate) fn read(&mut self,bytes:&mut[u8])->std::io::Result<usize>{let fd=self.descriptor.as_ref().ok_or(std::io::ErrorKind::NotConnected)?.id();let physical=&mut self.physical;self.tape.read(&self.section,fd,bytes,|bytes|physical.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.read(bytes))}
}
impl<T:std::io::Write> Resource<T>{
    pub(crate) fn write(&mut self,bytes:&[u8])->std::io::Result<usize>{let fd=self.descriptor.as_ref().ok_or(std::io::ErrorKind::NotConnected)?.id();let physical=&mut self.physical;self.tape.write(&self.section,fd,bytes,|bytes|physical.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.write(bytes))}
}
pub(crate) fn unit(bytes:&[u8])->std::io::Result<()>{if bytes.is_empty(){Ok(())}else{Err(std::io::ErrorKind::InvalidData.into())}}
impl<T> Drop for Resource<T>{fn drop(&mut self){let _=self.close(||{});}}

#[derive(Default)]
pub(crate) struct Secrets(std::cell::RefCell<std::collections::BTreeMap<[u8;32],u64>>);
impl Secrets{
    pub(crate) fn token(&self,secret:&[u8])->Vec<u8>{let digest=messages::sha256::hash(secret);let mut tokens=self.0.borrow_mut();let next=tokens.len() as u64+1;u128::from(*tokens.entry(digest).or_insert(next)).to_le_bytes().to_vec()}
}

/// Raw std::fs open options; policy chooses them before the effect.
pub(crate) struct Open<'a>{pub path:&'a std::path::Path,pub read:bool,pub write:bool,pub append:bool,pub create:bool,pub exclusive:bool,pub mode:u32}
impl Open<'_>{
    pub(crate) fn open(self,tape:crate::tape::Tape,section:String)->std::io::Result<Resource<std::fs::File>>{
        use std::os::unix::{ffi::OsStrExt,fs::OpenOptionsExt};
        let args=crate::value::map(vec![("path",crate::value::bytes(self.path.as_os_str().as_bytes())),("read",crate::value::boolean(self.read)),("write",crate::value::boolean(self.write)),("append",crate::value::boolean(self.append)),("create",crate::value::boolean(self.create)),("exclusive",crate::value::boolean(self.exclusive)),("mode",crate::value::unsigned(self.mode.into()))]).encoded();
        Resource::create(tape,section,args,||std::fs::File::options().read(self.read).write(self.write).append(self.append).create(self.create).create_new(self.exclusive).mode(self.mode).open(self.path))
    }
}

impl<T> Resource<T>{
    /// Operations on an owned resource validate its identity before entering the physical callback.
    pub(crate) fn effect<R>(&mut self,op:&str,args:messages::api::SystemValue,live:impl FnOnce(&mut T)->std::io::Result<Vec<u8>>,decode:impl FnOnce(&[u8])->std::io::Result<R>)->std::io::Result<R>{
        let identity=self.descriptor.as_ref().map_or_else(crate::value::null,|fd|crate::value::signed(fd.id().into()));
        let args=crate::value::list(vec![identity,args]).encoded();
        let physical=&mut self.physical;
        self.tape.fact(&self.section,op,args,||live(physical.as_mut().ok_or(std::io::ErrorKind::NotConnected)?),decode)
    }
}

/// Filesystem observations shared by resource owners; callers retain all path/security policy.
 pub(crate) struct Filesystem{pub tape:crate::tape::Tape,pub section:String}
 pub(crate) struct Metadata{pub directory:bool,pub regular:bool,pub socket:bool,pub mode:u32,pub uid:u32,pub inode:u64}
impl Filesystem{
    pub(crate) fn mkdir(&self,path:&std::path::Path,mode:u32,recursive:bool)->std::io::Result<()>{
        use std::os::unix::{ffi::OsStrExt,fs::DirBuilderExt};
        let args=crate::value::list(vec![crate::value::bytes(path.as_os_str().as_bytes()),crate::value::unsigned(mode.into()),crate::value::boolean(recursive)]).encoded();
        self.tape.fact(&self.section,"mkdir",args,||{std::fs::DirBuilder::new().mode(mode).recursive(recursive).create(path)?;Ok(Vec::new())},unit)
    }
    pub(crate) fn metadata(&self,path:&std::path::Path)->std::io::Result<Metadata>{
        use std::os::unix::{ffi::OsStrExt,fs::{MetadataExt,FileTypeExt,PermissionsExt}};
        self.tape.fact(&self.section,"metadata",crate::value::bytes(path.as_os_str().as_bytes()).encoded(),||{
            let metadata=std::fs::symlink_metadata(path)?;let kind=metadata.file_type();
            Ok(crate::value::map(vec![("directory",crate::value::boolean(kind.is_dir())),("regular",crate::value::boolean(kind.is_file())),("socket",crate::value::boolean(kind.is_socket())),("mode",crate::value::unsigned(metadata.permissions().mode().into())),("uid",crate::value::unsigned(metadata.uid().into())),("inode",crate::value::unsigned(metadata.ino()))]).encoded())
        },|bytes|{
            let owned=crate::value::read(bytes)?;let value=crate::value::view(&owned);
            let boolean=|key|value.get(key).and_then(crate::value::View::boolean).ok_or(std::io::ErrorKind::InvalidData);
            let number=|key|value.get(key).and_then(crate::value::View::unsigned).ok_or(std::io::ErrorKind::InvalidData);
            Ok(Metadata{directory:boolean("directory")?,regular:boolean("regular")?,socket:boolean("socket")?,mode:number("mode")?.try_into().map_err(|_|std::io::ErrorKind::InvalidData)?,uid:number("uid")?.try_into().map_err(|_|std::io::ErrorKind::InvalidData)?,inode:number("inode")?})
        })
    }
    pub(crate) fn read(&self,path:&std::path::Path)->std::io::Result<Vec<u8>>{
        use std::os::unix::ffi::OsStrExt;
        self.tape.fact(&self.section,"read",crate::value::bytes(path.as_os_str().as_bytes()).encoded(),||Ok(crate::value::bytes(&std::fs::read(path)?).encoded()),|bytes|{let owned=crate::value::read(bytes)?;Ok(crate::value::view(&owned).bytes().ok_or(std::io::ErrorKind::InvalidData)?.to_vec())})
    }
    pub(crate) fn remove(&self,path:&std::path::Path)->std::io::Result<()>{
        use std::os::unix::ffi::OsStrExt;
        self.tape.fact(&self.section,"remove",crate::value::bytes(path.as_os_str().as_bytes()).encoded(),||{std::fs::remove_file(path)?;Ok(Vec::new())},unit)
    }
    pub(crate) fn permissions(&self,path:&std::path::Path,mode:u32)->std::io::Result<()>{
        use std::os::unix::{ffi::OsStrExt,fs::PermissionsExt};
        let args=crate::value::list(vec![crate::value::bytes(path.as_os_str().as_bytes()),crate::value::unsigned(mode.into())]).encoded();
        self.tape.fact(&self.section,"permissions",args,||{std::fs::set_permissions(path,std::fs::Permissions::from_mode(mode))?;Ok(Vec::new())},unit)
    }
}
impl<T:std::io::Read> std::io::Read for Resource<T>{fn read(&mut self,bytes:&mut[u8])->std::io::Result<usize>{Resource::read(self,bytes)}}
impl<T:std::io::Write> std::io::Write for Resource<T>{
    fn write(&mut self,bytes:&[u8])->std::io::Result<usize>{Resource::write(self,bytes)}
    fn flush(&mut self)->std::io::Result<()>{self.effect("flush",crate::value::null(),|physical|{physical.flush()?;Ok(Vec::new())},unit)}
}

#[derive(Clone)]
pub struct Inputs{tape:crate::tape::Tape,values:std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<&'static str,Option<std::ffi::OsString>>>>}
impl Inputs{
 pub(crate) fn new(tape:crate::tape::Tape)->Self{Self{tape,values:Default::default()}}
 pub fn input(&self,key:&'static str,read:impl FnOnce()->std::io::Result<Option<std::ffi::OsString>>)->std::io::Result<Option<std::ffi::OsString>>{
  let mut values=self.values.lock().map_err(|_|std::io::Error::other("startup input lock poisoned"))?;
  if let Some(value)=values.get(key){return Ok(value.clone())}
  let value=self.tape.fact("native/startup","input",crate::value::text(key).encoded(),||Ok(read()?.map_or_else(crate::value::null,|v|crate::value::bytes({use std::os::unix::ffi::OsStrExt;v.as_bytes()})).encoded()),|bytes|{let owned=crate::value::read(bytes)?;let v=crate::value::view(&owned);if v.is_null(){Ok(None)}else{Ok(Some(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(v.bytes().ok_or(std::io::ErrorKind::InvalidData)?.to_vec())))}})?;
  values.insert(key,value.clone());Ok(value)
 }
}
/// A recorded platform (`std::env::consts::OS`) of Apple's kernel: its socket options and limits are macOS's, the
/// iPhone's included (the linked helper's).
pub(crate) fn darwin(platform:&str)->bool{matches!(platform,"macos"|"ios"|"tvos"|"watchos"|"visionos")}
/// Raw readiness uses the same complete pair layout for sockets, streams and completion handles.
pub(crate) fn readiness(bytes:&[u8])->std::io::Result<Vec<(bool,bool)>>{
    let owned=crate::value::read(bytes)?;
    crate::value::view(&owned).array().ok_or(std::io::ErrorKind::InvalidData)?.map(|pair|{
        let pair=pair.array().ok_or(std::io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
        if pair.len()!=2{return Err(std::io::ErrorKind::InvalidData.into())}
        Ok((pair[0].boolean().ok_or(std::io::ErrorKind::InvalidData)?,pair[1].boolean().ok_or(std::io::ErrorKind::InvalidData)?))
    }).collect()
}
impl<T> Resource<T>{
    pub(crate) fn wait(&mut self,write:bool,live:impl FnOnce(&mut T)->std::io::Result<Vec<(bool,bool)>>)->std::io::Result<Vec<(bool,bool)>>{
        self.effect("wait",crate::value::boolean(write),|physical|Ok(crate::value::list(live(physical)?.into_iter().map(|(r,w)|crate::value::list(vec![crate::value::boolean(r),crate::value::boolean(w)])).collect()).encoded()),readiness)
    }
}

impl Resource<std::fs::File>{
    pub(crate) fn redirect(&mut self,target:i32)->std::io::Result<()>{
        use std::os::fd::AsRawFd;
        self.effect("dup2",crate::value::signed(target.into()),|file|{
            unsafe extern "C"{fn dup2(from:i32,to:i32)->i32;}
            // SAFETY: the owned file remains live while dup2 atomically replaces the target standard descriptor.
            if unsafe{dup2(file.as_raw_fd(),target)}<0{return Err(std::io::Error::last_os_error())}Ok(Vec::new())
        },unit)
    }
}
