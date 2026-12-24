//! macOS: kqueue and FSEvents (plugins/files/README.md). Each watched path is a kqueue vnode watch, its key the
//! descriptor (synchronous; entries added, removed or renamed, a Unix socket bound, a watched file written), as before;
//! FSEvents adds what kqueue on a directory never tells: a write to a file already in it (an open Files listing
//! showed a file's old size). FSEvents' events are a directory's (the key of that directory's path), from one stream
//! per watched path no other watched path holds, on a serial dispatch queue of this platform's own; its callback
//! marks keys and wakes the kqueue through a pipe registered in it. What waits is a set of keys (at most one per
//! watched path), never a queue of events, so a busy or hostile tree costs time, not memory. FSEvents never reports a
//! Unix socket's creation, hence kqueue stays. FSEvents and CoreFoundation are loaded with the first watch
//! (`dlopen`): a helper that watches nothing loads neither, and the app that links the helper needs no framework.
use std::{collections::{BTreeMap,BTreeSet},ffi::{c_char,c_void},fs::File,io,os::{fd::{AsRawFd,FromRawFd},unix::ffi::OsStrExt},path::{Path,PathBuf},sync::{Arc,Mutex,OnceLock}};

type Stream=*mut c_void;
type Callback=extern "C" fn(Stream,*mut c_void,usize,*mut c_void,*const u32,*const u64);
#[repr(C)]
struct Context {version:isize,info:*mut c_void,retain:*const c_void,release:*const c_void,description:*const c_void}

/// The functions this uses, from the system's frameworks.
struct Api {
    string:unsafe extern "C" fn(*const c_void,*const c_char)->*const c_void,
    array:unsafe extern "C" fn(*const c_void,*const *const c_void,isize,*const c_void)->*const c_void,
    callbacks:*const c_void,
    release:unsafe extern "C" fn(*const c_void),
    create:unsafe extern "C" fn(*const c_void,Callback,*const Context,*const c_void,u64,f64,u32)->Stream,
    queue:unsafe extern "C" fn(Stream,*mut c_void),
    start:unsafe extern "C" fn(Stream)->u8,
    stop:unsafe extern "C" fn(Stream),
    invalidate:unsafe extern "C" fn(Stream),
    stream_release:unsafe extern "C" fn(Stream),
}
// SAFETY: function addresses and a constant data address from loaded system images.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

unsafe extern "C" {
    fn dlopen(path:*const c_char,mode:i32)->*mut c_void;
    fn dlsym(handle:*mut c_void,name:*const c_char)->*mut c_void;
    fn dispatch_queue_create(label:*const c_char,attributes:*const c_void)->*mut c_void;
    fn dispatch_sync_f(queue:*mut c_void,context:*mut c_void,work:extern "C" fn(*mut c_void));
    fn dispatch_release(object:*mut c_void);
    fn pipe(fds:*mut i32)->i32;
    fn fcntl(fd:i32,command:i32,...)->i32;
}

fn api()->io::Result<&'static Api>{
    static API:OnceLock<Option<Api>>=OnceLock::new();
    API.get_or_init(||{
        // SAFETY: dlopen and dlsym with terminated names; each symbol is the C function or constant its type says.
        unsafe {
            let core=dlopen(c"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation".as_ptr(),1);
            let services=dlopen(c"/System/Library/Frameworks/CoreServices.framework/CoreServices".as_ptr(),1);
            if core.is_null()||services.is_null(){return None}
            let symbol=|handle,name:&std::ffi::CStr|{let address=dlsym(handle,name.as_ptr());(!address.is_null()).then_some(address)};
            Some(Api {
                string:std::mem::transmute(symbol(core,c"CFStringCreateWithFileSystemRepresentation")?),
                array:std::mem::transmute(symbol(core,c"CFArrayCreate")?),
                callbacks:symbol(core,c"kCFTypeArrayCallBacks")?.cast_const(),
                release:std::mem::transmute(symbol(core,c"CFRelease")?),
                create:std::mem::transmute(symbol(services,c"FSEventStreamCreate")?),
                queue:std::mem::transmute(symbol(services,c"FSEventStreamSetDispatchQueue")?),
                start:std::mem::transmute(symbol(services,c"FSEventStreamStart")?),
                stop:std::mem::transmute(symbol(services,c"FSEventStreamStop")?),
                invalidate:std::mem::transmute(symbol(services,c"FSEventStreamInvalidate")?),
                stream_release:std::mem::transmute(symbol(services,c"FSEventStreamRelease")?),
            })
        }
    }).as_ref().ok_or_else(||io::Error::new(io::ErrorKind::Unsupported,"FSEvents could not be loaded"))
}

/// What the queue's callback and the reactor share.
struct Shared {keys:BTreeMap<PathBuf,i32>,pending:BTreeSet<i32>,signaled:bool,wake:File}
impl Shared {
    /// The keys `path` changes: its own (a directory's event), and, `below`, every key under it (FSEvents could not
    /// say what changed there, or the watched root itself moved).
    fn mark(&mut self,path:&Path,below:bool){
        if below {
            let marked=self.keys.range(path.to_path_buf()..).take_while(|(key,_)|key.starts_with(path)).map(|(_,id)|*id).collect::<Vec<_>>();
            self.pending.extend(marked);
        } else if let Some(id)=self.keys.get(path) {self.pending.insert(*id);}
    }
    fn wake(&mut self){
        if self.signaled||self.pending.is_empty(){return}
        use std::io::Write;
        // A full pipe already wakes the reactor.
        let _=(&self.wake).write(&[1]);self.signaled=true;
    }
}

/// kFSEventStreamEventFlag: MustScanSubDirs, UserDropped, KernelDropped, RootChanged.
const SCAN:u32=0x1;const DROPPED:u32=0x2|0x4;const ROOT:u32=0x20;

extern "C" fn changed(_:Stream,info:*mut c_void,count:usize,paths:*mut c_void,flags:*const u32,_:*const u64){
    // SAFETY: `info` is the platform's Shared (kept alive until its streams are gone and its queue drained); FSEvents
    // passes `count` C paths and flags.
    let shared=unsafe{&*info.cast::<Mutex<Shared>>()};
    let Ok(mut shared)=shared.lock() else{return};
    let (paths,flags)=unsafe{(std::slice::from_raw_parts(paths.cast::<*const c_char>(),count),std::slice::from_raw_parts(flags,count))};
    for (&path,&flag) in paths.iter().zip(flags) {
        if flag&DROPPED!=0 {shared.pending.insert(-1);continue}
        let bytes=unsafe{std::ffi::CStr::from_ptr(path)}.to_bytes();
        let bytes=match bytes.strip_suffix(b"/"){Some(bytes) if !bytes.is_empty()=>bytes,_=>bytes};
        shared.mark(Path::new(std::ffi::OsStr::from_bytes(bytes)),flag&(SCAN|ROOT)!=0);
    }
    shared.wake();
}

extern "C" fn drained(_:*mut c_void){}

/// The FSEvents side: the keys of watched paths (kqueue's), the pipe its callback wakes the kqueue through, its streams.
struct Writes {shared:Arc<Mutex<Shared>>,read:File,streams:BTreeMap<PathBuf,Stream>,queue:*mut c_void}
impl Writes {
    fn new()->io::Result<Self>{
        let mut fds=[0;2];
        // SAFETY: plain calls; the descriptors are owned by the Files made of them.
        if unsafe{pipe(fds.as_mut_ptr())}<0{return Err(io::Error::last_os_error())}
        let (read,write)=unsafe{(File::from_raw_fd(fds[0]),File::from_raw_fd(fds[1]))};
        for fd in fds {
            // O_NONBLOCK (F_SETFL), FD_CLOEXEC (F_SETFD).
            if unsafe{fcntl(fd,4,0x4)}<0||unsafe{fcntl(fd,2,1)}<0{return Err(io::Error::last_os_error())}
        }
        let queue=unsafe{dispatch_queue_create(c"dispatch-helper.watch".as_ptr(),std::ptr::null())};
        if queue.is_null(){return Err(io::Error::other("no dispatch queue for FSEvents"))}
        Ok(Self {shared:Arc::new(Mutex::new(Shared {keys:BTreeMap::new(),pending:BTreeSet::new(),signaled:false,wake:write})),read,streams:BTreeMap::new(),queue})
    }
    fn shared(&self)->std::sync::MutexGuard<'_,Shared>{self.shared.lock().unwrap_or_else(|poisoned|poisoned.into_inner())}
    /// `path`'s writes reach `id`; watched from now (before its caller lists it), unless a stream holds it already.
    fn add(&mut self,path:&Path,id:i32)->io::Result<()>{
        self.shared().keys.insert(path.to_path_buf(),id);
        if !self.streams.keys().any(|root|path.starts_with(root)) {self.stream(path)?;}
        Ok(())
    }
    fn prune(&mut self,used:&BTreeSet<i32>)->io::Result<()>{
        let kept={let mut shared=self.shared();shared.keys.retain(|_,id|used.contains(id));shared.pending.retain(|id|used.contains(id)||(*id==-1&&!used.is_empty()));shared.keys.keys().cloned().collect::<Vec<_>>()};
        // The streams: one for each kept path no other kept path holds.
        let roots=kept.iter().filter(|path|!kept.iter().any(|other|other!=*path&&path.starts_with(other))).cloned().collect::<BTreeSet<_>>();
        for gone in self.streams.keys().filter(|root|!roots.contains(*root)).cloned().collect::<Vec<_>>() {self.end(&gone);}
        for root in roots {if !self.streams.contains_key(&root){self.stream(&root)?;}}
        Ok(())
    }
    /// The keys FSEvents marked since the last time.
    fn take(&mut self)->io::Result<BTreeSet<i32>>{
        use std::io::Read;
        let mut shared=self.shared();
        let mut bytes=[0;64];
        loop {match (&self.read).read(&mut bytes){Ok(0)=>break,Ok(_)=>continue,Err(e) if e.kind()==io::ErrorKind::WouldBlock=>break,Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,Err(e)=>return Err(e)}}
        shared.signaled=false;
        Ok(std::mem::take(&mut shared.pending))
    }
    /// A stream for the tree at `root`, started on this queue; streams for paths it holds end.
    fn stream(&mut self,root:&Path)->io::Result<()>{
        let api=api()?;
        let name=std::ffi::CString::new(root.as_os_str().as_bytes()).map_err(|_|io::ErrorKind::InvalidInput)?;
        // SAFETY: CoreFoundation and FSEvents calls with live arguments; every object made here is released here or
        // owned by `streams` (released in `end`). The context's `info` is `shared`, which outlives the stream.
        let stream=unsafe{
            let path=(api.string)(std::ptr::null(),name.as_ptr());
            if path.is_null(){return Err(io::ErrorKind::InvalidInput.into())}
            let paths=(api.array)(std::ptr::null(),&path,1,api.callbacks);
            (api.release)(path);
            if paths.is_null(){return Err(io::ErrorKind::OutOfMemory.into())}
            let context=Context {version:0,info:Arc::as_ptr(&self.shared).cast_mut().cast(),retain:std::ptr::null(),release:std::ptr::null(),description:std::ptr::null()};
            // Since now, 50 ms of latency, NoDefer (the first event at once) and WatchRoot (the root itself moved).
            let stream=(api.create)(std::ptr::null(),changed,&context,paths,u64::MAX,0.05,0x2|0x4);
            (api.release)(paths);
            if stream.is_null(){return Err(io::Error::other("FSEvents made no stream"))}
            (api.queue)(stream,self.queue);
            if (api.start)(stream)==0{(api.invalidate)(stream);(api.stream_release)(stream);return Err(io::Error::other(format!("FSEvents did not start watching {}",root.display())))}
            stream
        };
        for held in self.streams.keys().filter(|other|other.starts_with(root)).cloned().collect::<Vec<_>>() {self.end(&held);}
        self.streams.insert(root.to_path_buf(),stream);
        Ok(())
    }
    fn end(&mut self,root:&Path){
        let (Some(stream),Ok(api))=(self.streams.remove(root),api()) else{return};
        // SAFETY: a stream this side made and still owns.
        unsafe{(api.stop)(stream);(api.invalidate)(stream);(api.stream_release)(stream);}
    }
}
impl Drop for Writes {
    fn drop(&mut self){
        for root in self.streams.keys().cloned().collect::<Vec<_>>() {self.end(&root);}
        // SAFETY: the queue is this side's; a callback already running on it ends before `shared` can go.
        unsafe{dispatch_sync_f(self.queue,std::ptr::null_mut(),drained);dispatch_release(self.queue);}
    }
}

#[repr(C)]
#[derive(Clone,Copy)]
struct Event {ident:usize,filter:i16,flags:u16,fflags:u32,data:isize,udata:*mut c_void}
unsafe extern "C" {fn kqueue()->i32;fn kevent(fd:i32,changes:*const Event,count:i32,events:*mut Event,room:i32,timeout:*const [isize;2])->i32;}
/// The descriptors this helper's watches hold (every observer's).
static WATCHED:std::sync::atomic::AtomicUsize=std::sync::atomic::AtomicUsize::new(0);
/// `WATCHES`, and at most a quarter of the descriptors this process may open: its terminals need theirs.
fn budget()->usize{
    unsafe extern "C" {fn getrlimit(resource:i32,limit:*mut [u64;2])->i32;}
    let mut limit=[0u64;2];
    let soft=if unsafe{getrlimit(8,&mut limit)}==0{usize::try_from(limit[0]).unwrap_or(usize::MAX)}else{256};
    (soft/4).clamp(16,super::WATCHES)
}
pub(super) struct Platform {pub(super) fd:File,paths:BTreeMap<PathBuf,i32>,files:BTreeMap<i32,File>,writes:Writes}
impl Platform {
    pub(super) fn new()->io::Result<Self>{
        let fd=unsafe{kqueue()};if fd<0{return Err(io::Error::last_os_error())}
        let fd=unsafe{File::from_raw_fd(fd)};let writes=Writes::new()?;
        // The FSEvents side's pipe wakes this kqueue (EVFILT_READ, EV_ADD|EV_ENABLE).
        let event=Event {ident:writes.read.as_raw_fd() as usize,filter:-1,flags:0x1|0x4,fflags:0,data:0,udata:std::ptr::null_mut()};
        if unsafe{kevent(fd.as_raw_fd(),&event,1,std::ptr::null_mut(),0,std::ptr::null())}<0{return Err(io::Error::last_os_error())}
        Ok(Self {fd,paths:BTreeMap::new(),files:BTreeMap::new(),writes})
    }
    // O_EVTONLY|O_CLOEXEC|O_NOFOLLOW|O_NONBLOCK: a link at the path is an error (ELOOP), a FIFO does not block.
    pub(super) fn add(&mut self,path:&Path)->io::Result<i32>{
        use std::os::unix::fs::{OpenOptionsExt,MetadataExt};use std::sync::atomic::Ordering::Relaxed;
        // The path watched already and still the same: its key, without a descriptor opened to find out.
        if let Some(id)=self.paths.get(path)&&let Some(old)=self.files.get(id)&&let (Ok(old),Ok(now))=(old.metadata(),std::fs::symlink_metadata(path))&&old.dev()==now.dev()&&old.ino()==now.ino(){return Ok(*id)}
        if WATCHED.load(Relaxed)>=budget(){return Err(io::Error::other(format!("more than {} paths are watched",budget())))}
        let file=File::options().read(true).custom_flags(0x8000|0x1000000|0x100|0x4).open(path)?;
        let id=file.as_raw_fd();let event=Event {ident:id as usize,filter:-4,flags:0x1|0x4|0x20,fflags:0xff,data:0,udata:std::ptr::null_mut()};if unsafe{kevent(self.fd.as_raw_fd(),&event,1,std::ptr::null_mut(),0,std::ptr::null())}<0{return Err(io::Error::last_os_error())}
        self.paths.insert(path.to_path_buf(),id);if self.files.insert(id,file).is_none(){WATCHED.fetch_add(1,Relaxed);}
        // Writes to files already there: FSEvents, where it can be had (kqueue alone otherwise, as before).
        if let Err(error)=self.writes.add(path,id){noted(&error);}
        Ok(id)
    }
    pub(super) fn prune(&mut self,used:&BTreeSet<i32>)->io::Result<()>{
        self.paths.retain(|_,id|used.contains(id));let before=self.files.len();self.files.retain(|id,_|used.contains(id));WATCHED.fetch_sub(before-self.files.len(),std::sync::atomic::Ordering::Relaxed);
        if let Err(error)=self.writes.prune(used){noted(&error);}
        Ok(())
    }
    pub(super) fn changed(&mut self)->io::Result<BTreeSet<i32>>{
        let mut events=[Event {ident:0,filter:0,flags:0,fflags:0,data:0,udata:std::ptr::null_mut()};256];
        let count=unsafe{kevent(self.fd.as_raw_fd(),std::ptr::null(),0,events.as_mut_ptr(),events.len() as i32,&[0,0])};
        if count<0{let error=io::Error::last_os_error();return if error.kind()==io::ErrorKind::Interrupted{Ok(BTreeSet::new())}else{Err(error)}}
        let wake=self.writes.read.as_raw_fd() as usize;
        let mut keys=events[..count as usize].iter().filter(|e|e.ident!=wake).map(|e|e.ident as i32).collect::<BTreeSet<_>>();
        keys.extend(self.writes.take()?);
        Ok(keys)
    }
}
impl Drop for Platform {fn drop(&mut self){WATCHED.fetch_sub(self.files.len(),std::sync::atomic::Ordering::Relaxed);}}

/// FSEvents failing (not loaded, no stream) is logged once a helper: the watch goes on with kqueue alone.
fn noted(error:&io::Error){
    static NOTED:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
    if !NOTED.swap(true,std::sync::atomic::Ordering::Relaxed){note!("dispatch-helper: writes to watched files are not seen (FSEvents: {error})");}
}
