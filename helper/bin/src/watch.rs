//! Native directory invalidation. Watch the nearest parent before the target, then re-arm after changes.
//!
//! What is watched is often other people's content (a repository open in Files): a target that cannot be armed again
//! (a symbolic link loop where a directory was, no access, the platform out of watches) ends alone, logged, and counts
//! as changed once so its reader looks again; `changed` never fails for it. A watch never follows a symbolic link at
//! its own path (O_NOFOLLOW, IN_DONT_FOLLOW), never blocks opening one (O_NONBLOCK: a FIFO where a directory was), and
//! the helper keeps at most `WATCHES` of them (on macOS each is a descriptor).
use std::{collections::{BTreeMap,BTreeSet},fs::File,io,os::{fd::{AsRawFd,FromRawFd,RawFd},unix::ffi::OsStrExt},path::{Path,PathBuf},rc::Rc,cell::RefCell};
pub type Shared=Rc<RefCell<Observer>>;
/// The most paths this helper watches at once (all its observers); macOS: also at most a quarter of its descriptors.
const WATCHES:usize=4096;
/// A target: the path its caller named, the one it names now with its links resolved when it was first armed (live
/// only: a replay arms nothing), whether it is watched with its subdirectories, its keys (none: it ended).
struct Target { path:PathBuf,resolved:Option<PathBuf>,recursive:bool,keys:Vec<i32> }
pub struct Observer { platform:Option<Platform>,descriptor:Option<crate::io::Descriptor>,failure:Option<io::Error>,targets:BTreeMap<u64,Target>,serial:u64,tape:crate::tape::Tape,section:String }
/// Tests: every watch this thread makes next is refused, as the platform refuses one when it is out of watches.
#[cfg(test)]
thread_local!{pub(crate) static REFUSED:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
impl Observer {
    pub fn new(tape:crate::tape::Tape,section:String)->io::Result<Shared>{
        #[cfg(test)]
        if REFUSED.get(){return Err(io::Error::other("no watch can be made"))}
        let mut platform=None;
        let descriptor=tape.descriptor(&section,"open",Vec::new(),||{let opened=Platform::new()?;let fd=opened.fd.as_raw_fd();platform=Some(opened);Ok(fd)})?;
        Ok(Rc::new(RefCell::new(Self {platform,descriptor:Some(descriptor),failure:None,targets:BTreeMap::new(),serial:0,tape,section})))
    }
    pub fn close(&mut self)->io::Result<()> {
        self.targets.clear();
        let result=if let Some(descriptor)=self.descriptor.take(){self.tape.call(&self.section,"close",crate::value::signed(descriptor.id().into()).encoded(),||{self.platform.take();Ok(Vec::new())}).map(|_|())}else{Ok(())};
        match self.failure.take(){Some(error)=>Err(error),None=>result}
    }
    pub fn descriptor(&self)->Option<(crate::io::Descriptor,bool)>{self.descriptor.clone().map(|descriptor|(descriptor,false))}
    pub fn watch(&mut self,path:&Path,recursive:bool)->io::Result<u64>{if !path.is_absolute(){return Err(io::ErrorKind::InvalidInput.into())}self.serial+=1;let id=self.serial;let mut resolved=None;let keys=self.arm(path,recursive,&mut resolved)?;self.targets.insert(id,Target {path:path.to_path_buf(),resolved,recursive,keys});Ok(id)}
    /// Arms `path` (recorded by the path its caller named); live, at the path its links named when it was first armed
    /// (`resolved`, set then): a link put where it was later is not followed.
    fn arm(&mut self,path:&Path,recursive:bool,resolved:&mut Option<PathBuf>)->io::Result<Vec<i32>>{
        let tape=self.tape.clone();
        let args=crate::value::map(vec![("path",crate::value::bytes(path.as_os_str().as_bytes())),("recursive",crate::value::boolean(recursive))]).encoded();
        let bytes=tape.call(&self.section,"arm",args,||{
        let platform=self.platform.as_mut().ok_or(io::ErrorKind::Unsupported)?;
        let path=resolved.get_or_insert_with(||std::fs::canonicalize(path).unwrap_or_else(|_|path.to_path_buf())).as_path();
        let parent=path.parent().unwrap_or(path);let mut keys=Vec::new();
        for ancestor in parent.ancestors(){match platform.add(ancestor){Ok(key)=>{keys.push(key);break},Err(e) if absent(&e)=>continue,Err(e)=>return Err(e)}}
        let mut pending=vec![path.to_path_buf()];
        for _ in 0..usize::MAX {
            let Some(path)=pending.pop() else{break};
            match platform.add(&path){Ok(key)=>keys.push(key),Err(e) if matches!(e.kind(),io::ErrorKind::NotFound|io::ErrorKind::NotADirectory)=>continue,Err(e)=>return Err(e)}
            if !recursive{continue}
            // Subscribe before enumeration. A child created during enumeration is queued on its parent;
            // each new child is itself subscribed before its immediate rescan.
            let entries=match std::fs::read_dir(&path){Ok(entries)=>entries,Err(e) if matches!(e.kind(),io::ErrorKind::NotFound|io::ErrorKind::NotADirectory)=>continue,Err(e)=>return Err(e)};
            for entry in entries{let entry=entry?;if entry.file_type()?.is_dir(){pending.push(entry.path())}}
        }
        keys.sort_unstable();keys.dedup();
        Ok(crate::value::list(keys.iter().map(|key|crate::value::signed((*key).into())).collect()).encoded())
        })?;
        let value=crate::value::read(&bytes)?;
        crate::value::view(&value).array().ok_or(io::ErrorKind::InvalidData)?.map(|key|key.signed().and_then(|key|key.try_into().ok()).ok_or_else(||io::ErrorKind::InvalidData.into())).collect()
    }
    pub fn unwatch(&mut self,id:u64){self.targets.remove(&id);if let Err(error)=self.prune(){note!("dispatch-helper: a watch was not released: {error}");}}
    fn prune(&mut self)->io::Result<()> {
        let used=self.targets.values().flat_map(|t|t.keys.iter().copied()).collect::<BTreeSet<_>>();
        let args=crate::value::list(used.iter().map(|key|crate::value::signed((*key).into())).collect()).encoded();
        self.tape.call(&self.section,"prune",args,||{self.platform.as_mut().ok_or(io::ErrorKind::Unsupported)?.prune(&used)?;Ok(Vec::new())}).map(|_|())
    }
    /// The targets that changed, each armed again. One that cannot be (`arm` failed) ends alone (no keys: nothing
    /// wakes it again), logged, and is among them; the platform failing to say what changed makes every target one.
    /// Errors only from a replay's tape, never from what is watched.
    pub fn changed(&mut self)->io::Result<BTreeSet<u64>>{
        if let Some(error)=self.failure.take(){note!("dispatch-helper: a watch was not released: {error}");}
        let tape=self.tape.clone();
        let captured=tape.ready(&self.section,"changed",||{
            let keys=match self.platform.as_mut().ok_or_else(||io::Error::from(io::ErrorKind::Unsupported)).and_then(Platform::changed){Ok(keys)=>keys,Err(error)=>return Some((Vec::new(),Err(error)))};
            let ids=self.targets.iter().filter(|(_,t)|keys.contains(&-1)||t.keys.iter().any(|k|keys.contains(k))).map(|(&id,_)|id).collect::<BTreeSet<_>>();
            (!ids.is_empty()).then(||(Vec::new(),Ok(crate::value::list(ids.iter().map(|id|crate::value::unsigned(*id)).collect()).encoded())))
        })?;
        let Some((_,bytes))=captured else{return Ok(BTreeSet::new())};
        let ids=match bytes {
            Ok(bytes)=>{let value=crate::value::read(&bytes)?;crate::value::view(&value).array().ok_or(io::ErrorKind::InvalidData)?.map(|v|v.unsigned().ok_or_else(||io::Error::from(io::ErrorKind::InvalidData))).collect::<io::Result<BTreeSet<_>>>()?},
            Err(error)=>{note!("dispatch-helper: watched paths could not be read, all are looked at again: {error}");return Ok(self.targets.keys().copied().collect())},
        };
        for id in &ids {
            let Some((path,recursive,mut resolved))=self.targets.get(id).map(|t|(t.path.clone(),t.recursive,t.resolved.clone())) else{continue};
            let keys=self.arm(&path,recursive,&mut resolved).unwrap_or_else(|error|{note!("dispatch-helper: a watch ended: {}: {error}",path.display());Vec::new()});
            let target=self.targets.get_mut(id).expect("a changed target is kept");(target.keys,target.resolved)=(keys,resolved);
        }
        if let Err(error)=self.prune(){note!("dispatch-helper: a watch was not released: {error}");}
        Ok(ids)
    }
}

/// A path that is not there to watch (an ancestor of a target that is not made yet), or an ancestor that is a link
/// (only a target's own path is resolved: `arm`), which its parent stands for.
fn absent(error:&io::Error)->bool{
    #[cfg(target_os="macos")] const ELOOP:i32=62;
    #[cfg(not(target_os="macos"))] const ELOOP:i32=40;
    matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::NotADirectory)||error.raw_os_error()==Some(ELOOP)
}
// A remote helper has one reactor thread. Logical observers retain their own
// recorded scopes, but share its native instance (Linux budgets instances per UID).
#[cfg(target_os="linux")]
thread_local! {static NATIVE:RefCell<std::rc::Weak<RefCell<Hub>>>=RefCell::new(std::rc::Weak::new());}
#[cfg(target_os="linux")]
#[derive(Default)]
struct Subscriber {keys:BTreeSet<i32>,pending:BTreeSet<i32>}
#[cfg(target_os="linux")]
struct Hub {native:File,wake:File,ready:crate::reactor::Reactor,signaled:bool,keys:BTreeSet<i32>,users:Vec<std::rc::Weak<RefCell<Subscriber>>>}
#[cfg(target_os="linux")]
impl Hub {
    fn new()->io::Result<Self>{
        unsafe extern "C" {fn inotify_init1(flags:i32)->i32;fn eventfd(value:u32,flags:i32)->i32;}
        let fd=unsafe{inotify_init1(0x800|0x80000)};if fd<0{return Err(io::Error::last_os_error())}
        let native=unsafe{File::from_raw_fd(fd)};
        let fd=unsafe{eventfd(0,0x800|0x80000)};if fd<0{return Err(io::Error::last_os_error())}
        let wake=unsafe{File::from_raw_fd(fd)};
        let mut ready=crate::reactor::Reactor::new()?;
        ready.interest(native.as_raw_fd(),true,false)?;ready.interest(wake.as_raw_fd(),true,false)?;
        Ok(Self {native,wake,ready,signaled:false,keys:BTreeSet::new(),users:Vec::new()})
    }
    // A later part can drain events after an earlier part stepped. Its queued
    // invalidations must remain pollable even though inotify itself is empty.
    fn signal(&mut self)->io::Result<()>{
        use std::io::{Read,Write};
        let pending=self.users.iter().filter_map(std::rc::Weak::upgrade).any(|user|!user.borrow().pending.is_empty());
        if pending!=self.signaled {
            if pending{(&self.wake).write_all(&1u64.to_ne_bytes())?}else{(&self.wake).read_exact(&mut [0;8])?}
            self.signaled=pending;
        }
        Ok(())
    }
    fn prune(&mut self)->io::Result<()>{
        unsafe extern "C" {fn inotify_rm_watch(fd:i32,id:i32)->i32;}
        self.users.retain(|user|user.strong_count()!=0);
        let used=self.users.iter().filter_map(std::rc::Weak::upgrade).flat_map(|user|user.borrow().keys.clone()).collect::<BTreeSet<_>>();
        for &id in self.keys.difference(&used){unsafe{inotify_rm_watch(self.native.as_raw_fd(),id)};}
        self.keys=used;self.signal()
    }
    fn read(&mut self)->io::Result<()>{
        use std::io::Read;
        let mut changed=BTreeSet::new();let mut bytes=[0;65536];
        for _ in 0..64 {match (&self.native).read(&mut bytes){Ok(0)=>break,Ok(n)=>{let mut at=0;for _ in 0..n/16 {if at+16>n{break}let id=i32::from_ne_bytes(bytes[at..at+4].try_into().unwrap());let mask=u32::from_ne_bytes(bytes[at+4..at+8].try_into().unwrap());let len=u32::from_ne_bytes(bytes[at+12..at+16].try_into().unwrap()) as usize;changed.insert(if mask&0x4000!=0{-1}else{id});at+=16+len;}},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>break,Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,Err(e)=>return Err(e)}}
        for user in self.users.iter().filter_map(std::rc::Weak::upgrade){let mut user=user.borrow_mut();let selected=changed.iter().copied().filter(|id|*id==-1||user.keys.contains(id)).collect::<Vec<_>>();user.pending.extend(selected);}
        Ok(())
    }
}
#[cfg(target_os="linux")]
struct Platform {fd:std::sync::Arc<std::os::fd::OwnedFd>,paths:BTreeMap<PathBuf,i32>,hub:Rc<RefCell<Hub>>,user:Rc<RefCell<Subscriber>>}
#[cfg(target_os="linux")]
impl Platform {
    fn new()->io::Result<Self>{
        let hub=NATIVE.with(|slot|->io::Result<_>{
            if let Some(hub)=slot.borrow().upgrade(){return Ok(hub)}
            let hub=Rc::new(RefCell::new(Hub::new()?));
            *slot.borrow_mut()=Rc::downgrade(&hub);Ok(hub)
        })?;
        let user=Rc::new(RefCell::new(Subscriber::default()));hub.borrow_mut().users.push(Rc::downgrade(&user));
        let fd=hub.borrow().ready.handle();Ok(Self {fd,paths:BTreeMap::new(),hub,user})
    }
    // MODIFY, ATTRIB, CLOSE_WRITE, MOVE, CREATE, DELETE, DELETE_SELF, MOVE_SELF,
    // and UNMOUNT. Opening/reading our own source must not invalidate it again.
    // IN_DONT_FOLLOW: a link at the path is watched itself.
    fn add(&mut self,path:&Path)->io::Result<i32>{use std::ffi::CString;unsafe extern "C" {fn inotify_add_watch(fd:i32,path:*const std::ffi::c_char,mask:u32)->i32;fn inotify_rm_watch(fd:i32,id:i32)->i32;}let c=CString::new(path.as_os_str().as_bytes()).map_err(|_|io::ErrorKind::InvalidInput)?;let native=self.hub.borrow().native.as_raw_fd();let id=unsafe{inotify_add_watch(native,c.as_ptr(),0x00000fce|0x00002000|0x02000000)};if id<0{return Err(io::Error::last_os_error())}
        if !self.hub.borrow().keys.contains(&id)&&self.hub.borrow().keys.len()>=WATCHES{unsafe{inotify_rm_watch(native,id)};return Err(io::Error::other(format!("more than {WATCHES} paths are watched")))}
        self.paths.insert(path.to_path_buf(),id);self.user.borrow_mut().keys=self.paths.values().copied().collect();self.hub.borrow_mut().keys.insert(id);Ok(id)}
    fn prune(&mut self,used:&BTreeSet<i32>)->io::Result<()>{
        self.paths.retain(|_,id|used.contains(id));
        {let mut user=self.user.borrow_mut();user.keys=self.paths.values().copied().collect();user.pending.retain(|id|used.contains(id)||(*id==-1&&!used.is_empty()));}
        self.hub.borrow_mut().prune()
    }
    fn changed(&mut self)->io::Result<BTreeSet<i32>>{
        let mut hub=self.hub.borrow_mut();hub.read()?;
        let pending=std::mem::take(&mut self.user.borrow_mut().pending);hub.signal()?;Ok(pending)
    }
}
#[cfg(target_os="linux")]
impl Drop for Platform {fn drop(&mut self){{let mut user=self.user.borrow_mut();user.keys.clear();user.pending.clear();}let _=self.hub.borrow_mut().prune();}}
#[cfg(target_os="macos")]
#[repr(C)]
#[derive(Clone,Copy)]
struct Event {ident:usize,filter:i16,flags:u16,fflags:u32,data:isize,udata:*mut std::ffi::c_void}
#[cfg(target_os="macos")]
unsafe extern "C" {fn kqueue()->i32;fn kevent(fd:i32,changes:*const Event,count:i32,events:*mut Event,room:i32,timeout:*const [isize;2])->i32;}
#[cfg(target_os="macos")]
struct Platform {fd:File,paths:BTreeMap<PathBuf,i32>,files:BTreeMap<i32,File>}
/// The descriptors this helper's watches hold (every observer's).
#[cfg(target_os="macos")]
static WATCHED:std::sync::atomic::AtomicUsize=std::sync::atomic::AtomicUsize::new(0);
/// `WATCHES`, and at most a quarter of the descriptors this process may open: its terminals need theirs.
#[cfg(target_os="macos")]
fn budget()->usize{
    unsafe extern "C" {fn getrlimit(resource:i32,limit:*mut [u64;2])->i32;}
    let mut limit=[0u64;2];
    let soft=if unsafe{getrlimit(8,&mut limit)}==0{usize::try_from(limit[0]).unwrap_or(usize::MAX)}else{256};
    (soft/4).clamp(16,WATCHES)
}
#[cfg(target_os="macos")]
impl Platform {
    fn new()->io::Result<Self>{let fd=unsafe{kqueue()};if fd<0{return Err(io::Error::last_os_error())}Ok(Self {fd:unsafe{File::from_raw_fd(fd)},paths:BTreeMap::new(),files:BTreeMap::new()})}
    // O_EVTONLY|O_CLOEXEC|O_NOFOLLOW|O_NONBLOCK: a link at the path is an error (ELOOP), a FIFO does not block.
    fn add(&mut self,path:&Path)->io::Result<i32>{
        use std::os::unix::fs::{OpenOptionsExt,MetadataExt};use std::sync::atomic::Ordering::Relaxed;
        // The path watched already and still the same: its key, without a descriptor opened to find out.
        if let Some(id)=self.paths.get(path)&&let Some(old)=self.files.get(id)&&let (Ok(old),Ok(now))=(old.metadata(),std::fs::symlink_metadata(path))&&old.dev()==now.dev()&&old.ino()==now.ino(){return Ok(*id)}
        if WATCHED.load(Relaxed)>=budget(){return Err(io::Error::other(format!("more than {} paths are watched",budget())))}
        let file=File::options().read(true).custom_flags(0x8000|0x1000000|0x100|0x4).open(path)?;
        let id=file.as_raw_fd();let event=Event {ident:id as usize,filter:-4,flags:0x1|0x4|0x20,fflags:0xff,data:0,udata:std::ptr::null_mut()};if unsafe{kevent(self.fd.as_raw_fd(),&event,1,std::ptr::null_mut(),0,std::ptr::null())}<0{return Err(io::Error::last_os_error())}
        self.paths.insert(path.to_path_buf(),id);if self.files.insert(id,file).is_none(){WATCHED.fetch_add(1,Relaxed);}Ok(id)
    }
    fn prune(&mut self,used:&BTreeSet<i32>)->io::Result<()>{self.paths.retain(|_,id|used.contains(id));let before=self.files.len();self.files.retain(|id,_|used.contains(id));WATCHED.fetch_sub(before-self.files.len(),std::sync::atomic::Ordering::Relaxed);Ok(())}
    fn changed(&mut self)->io::Result<BTreeSet<i32>>{let mut events=[Event {ident:0,filter:0,flags:0,fflags:0,data:0,udata:std::ptr::null_mut()};256];let count=unsafe{kevent(self.fd.as_raw_fd(),std::ptr::null(),0,events.as_mut_ptr(),events.len() as i32,&[0,0])};if count<0{let error=io::Error::last_os_error();return if error.kind()==io::ErrorKind::Interrupted{Ok(BTreeSet::new())}else{Err(error)}}Ok(events[..count as usize].iter().map(|e|e.ident as i32).collect())}
}
#[cfg(target_os="macos")]
impl Drop for Platform {fn drop(&mut self){WATCHED.fetch_sub(self.files.len(),std::sync::atomic::Ordering::Relaxed);}}

#[cfg(all(test,target_os="linux"))]
#[path="watch.test.rs"]
mod tests;
#[cfg(test)]
#[path="watch.rearm.test.rs"]
mod rearm;
