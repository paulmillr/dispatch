//! Native process facts used by the current mux and SSH parts. No request adapter or process-title parsing.
pub(crate) mod discovery;
pub(crate) mod registration;
pub(crate) mod observed;
pub(crate) mod parent;
pub(crate) mod idle;
#[cfg(test)]
pub(crate) mod stand_in;
#[cfg(test)]
pub(crate) use stand_in::stand_in;
use messages::api::{MuxProgram, SshProcess};
use std::{io, os::fd::RawFd, path::Path};

unsafe extern "C" { fn getuid() -> u32; fn tcgetpgrp(fd: i32) -> i32; }

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot { pub process: SshProcess, pub tty:u64, pub group:i32, pub foreground:i32, pub parent:u32, pub uid:u32 }
impl Snapshot {
    /// The same process: pid, executable and start, its account and parent. Its terminal and groups move without it
    /// (a terminal's foreground follows every command typed there).
    pub fn same(&self,other:&Self)->bool{self.process==other.process&&self.uid==other.uid&&self.parent==other.parent}
}

/// Raw process facts use the shared SystemValue layout, before any ownership policy.
pub fn encode(p:&Snapshot)->Vec<u8> {
    use crate::value;
    value::map(vec![("process",value::bytes(&p.process.encoded())),("uid",value::unsigned(p.uid.into())),("parent",value::unsigned(p.parent.into())),("tty",value::unsigned(p.tty)),("group",value::signed(p.group.into())),("foreground",value::signed(p.foreground.into()))]).encoded()
}
pub fn decode(bytes:&[u8])->io::Result<Snapshot> {
    use crate::value::{self,View};
    let owned=value::read(bytes)?;let p=value::view(&owned);
    let unsigned=|key|p.get(key).and_then(View::unsigned).ok_or_else(invalid);
    let signed=|key|p.get(key).and_then(View::signed).ok_or_else(invalid);
    Ok(Snapshot{process:SshProcess::decode(p.get("process").and_then(View::bytes).ok_or_else(invalid)?).ok_or_else(invalid)?,uid:unsigned("uid")?.try_into().map_err(|_|invalid())?,parent:unsigned("parent")?.try_into().map_err(|_|invalid())?,tty:unsigned("tty")?,group:signed("group")?.try_into().map_err(|_|invalid())?,foreground:signed("foreground")?.try_into().map_err(|_|invalid())?})
}

fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }

/// The executable and native start tuple belong to the same live, same-account process instance.
pub fn identity(pid: u32) -> io::Result<SshProcess> {
    Ok(snapshot(pid)?.process)
}

pub fn snapshot(pid:u32)->io::Result<Snapshot>{snapshot_with(pid,raw,||Ok(uid()))}

/// A child a test just spawned, once its new image is in place. Spawn returns when the child has left this process's
/// memory, which Linux does before exec has finished: for a moment its executable, then its environment, are still
/// this test binary's (or empty), so a sample taken then names another process. Needs a child with an environment on
/// Linux. Darwin's spawn returns once the new image is in place, and Darwin shows no environment of a platform binary
/// (`/bin/sleep`, `/bin/bash`: KERN_PROCARGS2 holds only its arguments there), so there its arguments are what is read.
#[cfg(test)]
pub(crate) fn spawned(pid:u32)->SshProcess{
    let own=std::env::current_exe().unwrap();let until=std::time::Instant::now()+std::time::Duration::from_secs(5);
    loop{
        if let Ok(process)=identity(pid)&&std::path::Path::new(&process.executable)!=own&&platform::argdata(pid,cfg!(target_os="linux")).is_ok_and(|bytes|!bytes.is_empty())
            &&identity(pid).is_ok_and(|again|again==process){return process}
        assert!(std::time::Instant::now()<until,"the spawned child {pid} finishes its exec");std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

pub fn snapshot_with(pid:u32,mut sample:impl FnMut(u32)->io::Result<Snapshot>,mut uid:impl FnMut()->io::Result<u32>)->io::Result<Snapshot>{
    if pid <= 1 || pid > i32::MAX as u32 { return Err(io::ErrorKind::InvalidInput.into()) }
    let before = sample(pid)?;
    if before.uid != uid()? { return Err(io::ErrorKind::PermissionDenied.into()) }
    if !before.same(&sample(pid)?) { return Err(io::ErrorKind::NotFound.into()) }
    Ok(before)
}

pub fn pids() -> io::Result<Vec<u32>> { platform::pids() }

/// One process's parent and controlling terminal, as the process table showed them.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Row { pub pid:u32, pub parent:u32, pub tty:u64 }
#[cfg(test)]
thread_local!{
    /// How often this thread asked for the process table (`table`).
    pub(crate) static TABLES:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
}
/// The process table's rows, read once for every caller within `FRESH` of each other: each sample asks for it once per
/// terminal (its process list, each pane's idle check), and a host with hundreds of processes and tens of panes paid a
/// whole /proc walk for each (a helper at 100% CPU, its panes seconds late). Live observation only: callers record what
/// they derive, as before.
pub fn table() -> io::Result<std::sync::Arc<Vec<Row>>> {
    use std::{sync::{Arc,Mutex},time::{Duration,Instant}};
    const FRESH:Duration=Duration::from_millis(100);
    static TABLE:Mutex<Option<(Instant,Arc<Vec<Row>>)>>=Mutex::new(None);
    #[cfg(test)] TABLES.with(|asked|asked.set(asked.get()+1));
    let mut table=TABLE.lock().unwrap_or_else(|poisoned|poisoned.into_inner());
    if let Some((at,rows))=table.as_ref()&&at.elapsed()<FRESH{return Ok(rows.clone())}
    let rows=Arc::new(platform::rows()?);*table=Some((Instant::now(),rows.clone()));Ok(rows)
}
/// A fresh walk of the process table, for a decision that must see what runs now (process::idle::jobs).
pub fn rows() -> io::Result<Vec<Row>> { platform::rows() }

/// Native regular jsonl descriptors; the caller rechecks the complete process identity.
pub fn files(pid:u32)->io::Result<Vec<(PathBuf,u64,u64)>>{platform::files(pid,"jsonl")}
pub(crate) fn locks(pid:u32)->io::Result<Vec<(PathBuf,u64,u64)>>{platform::files(pid,"lock")}

/// Raw sampler facts are separate from policy so replay can run the same checks on recorded observations.
pub fn raw(pid:u32)->io::Result<Snapshot> {
    if pid<=1||pid>i32::MAX as u32{return Err(io::ErrorKind::InvalidInput.into())}
    // As upstream's native inspector: a vanished Darwin process is the same absent fact as /proc ENOENT.
    platform::snapshot(pid).map_err(|error|if error.raw_os_error()==Some(3){io::Error::new(io::ErrorKind::NotFound,error)}else{error})
}
pub fn uid()->u32 { unsafe{getuid()} }

/// Verify a complete parent chain using a caller's raw sampler, including repeated identity observations.
pub fn descendant_with(process:&SshProcess,owner:&SshProcess,uid:u32,mut sample:impl FnMut(u32)->io::Result<Snapshot>)->io::Result<bool> {
    let mut checked=|pid|->io::Result<Snapshot>{let value=sample(pid)?;if value.uid!=uid{return Err(io::ErrorKind::PermissionDenied.into())}if !sample(pid)?.same(&value){return Err(io::ErrorKind::NotFound.into())}Ok(value)};
    if checked(process.pid)?.process!=*process||checked(owner.pid)?.process!=*owner{return Err(io::ErrorKind::NotFound.into())}
    let mut chain=Vec::new();let mut seen=std::collections::BTreeSet::new();let mut pid=process.pid;
    let found=loop {
        if !seen.insert(pid){return Err(invalid())}let value=checked(pid)?;
        let done=value.process==*owner;let parent=value.parent;chain.push(value);
        if done{break true}if parent<=1{break false}pid=parent;
    };
    for value in chain.into_iter().rev(){if !checked(value.process.pid)?.same(&value){return Err(io::ErrorKind::WouldBlock.into())}}
    Ok(found)
}
pub fn descendant(process:&SshProcess,owner:&SshProcess)->io::Result<bool>{descendant_with(process,owner,uid(),raw)}

#[derive(Clone,Copy)]
pub struct Credentials {pub uid:u32,pub pid:u32}
/// Kernel facts only. Account and process-instance validation is deliberately performed by the caller.
pub fn credentials(fd:RawFd)->io::Result<Credentials> {
    unsafe extern "C" {fn getsockopt(fd:i32,level:i32,name:i32,value:*mut std::ffi::c_void,length:*mut u32)->i32;}
    #[cfg(target_os="linux")]
    let (uid,pid)={
        #[repr(C)] struct Credentials{pid:i32,uid:u32,gid:u32}
        let mut credentials=Credentials{pid:0,uid:0,gid:0};let mut length=std::mem::size_of_val(&credentials) as u32;
        if unsafe{getsockopt(fd,1,17,(&mut credentials as *mut Credentials).cast(),&mut length)}!=0{return Err(io::Error::last_os_error())}
        if length as usize!=std::mem::size_of_val(&credentials)||credentials.pid<=1{return Err(invalid())}(credentials.uid,credentials.pid as u32)
    };
    #[cfg(target_os="macos")]
    let (uid,pid)={
        unsafe extern "C"{fn getpeereid(fd:i32,uid:*mut u32,gid:*mut u32)->i32;}
        let (mut uid,mut gid,mut pid)=(0,0,0i32);let mut length=std::mem::size_of_val(&pid) as u32;
        if unsafe{getpeereid(fd,&mut uid,&mut gid)}!=0||unsafe{getsockopt(fd,0,2,(&mut pid as *mut i32).cast(),&mut length)}!=0{return Err(io::Error::last_os_error())}
        if length as usize!=std::mem::size_of_val(&pid)||pid<=1{return Err(invalid())}(uid,pid as u32)
    };
    Ok(Credentials{uid,pid})
}
/// The connected Unix socket's kernel-authenticated account and live process identity.
pub fn peer(fd:RawFd)->io::Result<SshProcess>{let value=credentials(fd)?;if value.uid!=uid(){return Err(io::ErrorKind::PermissionDenied.into())}identity(value.pid)}

/// Members of the actual terminal foreground group. A group switch invalidates the complete sample.
pub fn foreground(fd: RawFd) -> io::Result<Vec<MuxProgram>> {foreground_with(||group(fd),pids,platform::snapshot,identity,||Ok(uid()))}

pub fn group(fd:RawFd)->io::Result<i32>{
    // SAFETY: tcgetpgrp only inspects the supplied terminal descriptor.
    let group=unsafe{tcgetpgrp(fd)};if group<=0{Err(io::Error::last_os_error())}else{Ok(group)}
}

pub fn foreground_with(mut group:impl FnMut()->io::Result<i32>,mut pids:impl FnMut()->io::Result<Vec<u32>>,mut sample:impl FnMut(u32)->io::Result<Snapshot>,mut identity:impl FnMut(u32)->io::Result<SshProcess>,mut uid:impl FnMut()->io::Result<u32>)->io::Result<Vec<MuxProgram>> {
    let foreground=group()?;
    let mut members = Vec::new();
    for pid in pids()? {
        let Ok(before) = sample(pid) else { continue };
        if before.group != foreground || before.uid != uid()? { continue }
        let process = match identity(pid) {
            Ok(process) => process,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => continue,
            Err(error) => return Err(error),
        };
        if process != before.process || sample(pid)? != before { return Err(io::ErrorKind::WouldBlock.into()) }
        let name = Path::new(&process.executable).file_name().ok_or_else(invalid)?.to_string_lossy().into_owned();
        members.push(MuxProgram { pid, name });
    }
    if group()? != foreground { return Err(io::ErrorKind::WouldBlock.into()) }
    members.sort_by_key(|p|p.pid);
    Ok(members)
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::{fs, io::Read, os::unix::fs::MetadataExt};

    pub(super) fn snapshot(pid: u32) -> io::Result<Snapshot> {
        let root = std::path::PathBuf::from(format!("/proc/{pid}"));
        let uid = fs::metadata(&root)?.uid();
        let mut stat = String::new();
        fs::File::open(root.join("stat"))?.take(8193).read_to_string(&mut stat)?;
        if stat.len() > 8192 { return Err(invalid()) }
        let (_, tail) = stat.rsplit_once(") ").ok_or_else(invalid)?;
        let fields = tail.split_whitespace().take(20).collect::<Vec<_>>();
        if fields.len() != 20 { return Err(invalid()) }
        let executable = fs::read_link(root.join("exe"))?;
        if !executable.is_absolute() || executable.as_os_str().len() >= 4096 { return Err(invalid()) }
        Ok(Snapshot {
            // Preserve the native Linux start tuple: kernel start ticks and zero, as the existing SSH identity used.
            process: SshProcess { pid, executable: executable.to_string_lossy().into_owned(), seconds: fields[19].parse().map_err(|_|invalid())?, microseconds: 0 },
            parent:fields[1].parse().map_err(|_|invalid())?, group:fields[2].parse().map_err(|_|invalid())?,
            tty:fields[4].parse::<i64>().map_err(|_|invalid())? as u32 as u64,
            foreground:fields[5].parse().map_err(|_|invalid())?,uid,
        })
    }


    pub(super) fn argdata(pid:u32,environment:bool)->io::Result<Vec<u8>> {
        let mut bytes=Vec::new();fs::File::open(format!("/proc/{pid}/{}",if environment{"environ"}else{"cmdline"}))?.take(1_048_577).read_to_end(&mut bytes)?;
        if bytes.len()>1_048_576{return Err(invalid())}Ok(bytes)
    }
    pub(super) fn files(pid:u32,suffix:&str)->io::Result<Vec<(PathBuf,u64,u64)>> {
        use std::os::unix::fs::MetadataExt;
        let mut files=std::collections::BTreeSet::new();
        for (index,entry) in std::fs::read_dir(format!("/proc/{pid}/fd"))?.enumerate(){
            if index>=131_072{return Err(invalid())}let entry=entry?;
            let Ok(metadata)=std::fs::metadata(entry.path())else{continue};let Ok(path)=std::fs::read_link(entry.path())else{continue};
            if metadata.is_file()&&path.extension().is_some_and(|extension|extension==suffix) {
                files.insert((path,metadata.dev(),metadata.ino()));if files.len()>128{return Err(invalid())}
            }
        }Ok(files.into_iter().collect())
    }
    pub(super) fn directory(pid:u32)->io::Result<PathBuf> { fs::read_link(format!("/proc/{pid}/cwd")) }
    pub(super) fn pids() -> io::Result<Vec<u32>> {
        Ok(fs::read_dir("/proc")?.filter_map(|e|e.ok()?.file_name().to_str()?.parse().ok()).collect())
    }
    /// Each process's stat alone (no exe, no owner): a process gone meanwhile is skipped.
    pub(super) fn rows() -> io::Result<Vec<Row>> {
        let mut rows=Vec::new();let mut stat=String::new();
        for pid in pids()? {
            stat.clear();
            let read=fs::File::open(format!("/proc/{pid}/stat")).and_then(|file|file.take(8193).read_to_string(&mut stat));
            // A process gone meanwhile (its stat empty or unreadable, ESRCH) is skipped, as is a stat that does not read:
            // one process never fails the table.
            if read.is_err()||stat.len()>8192{continue}
            let Some((_,tail))=stat.rsplit_once(") ") else{continue};let fields=tail.split_whitespace().take(5).collect::<Vec<_>>();
            if fields.len()!=5{continue}
            let (Ok(parent),Ok(tty))=(fields[1].parse(),fields[4].parse::<i64>()) else{continue};
            rows.push(Row{pid,parent,tty:tty as u32 as u64});
        }
        Ok(rows)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{ffi::c_void, mem::size_of_val};

    // Darwin proc_info.h PROC_PIDTBSDINFO, the actual fixed ABI from the previously shipped native sampler.
    #[repr(C)]
    struct Bsd {
        flags:u32,status:u32,xstatus:u32,pid:u32,parent:u32,uid:u32,gid:u32,ruid:u32,rgid:u32,svuid:u32,svgid:u32,reserved:u32,
        comm:[u8;16],name:[u8;32],files:u32,group:u32,jobs:u32,tty:u32,foreground:u32,nice:i32,seconds:u64,micros:u64,
    }
    unsafe extern "C" {
        fn proc_pidinfo(pid:i32,flavor:i32,arg:u64,buffer:*mut c_void,size:i32)->i32;
        fn proc_pidpath(pid:i32,buffer:*mut c_void,size:u32)->i32;
        fn proc_listpids(kind:u32,info:u32,buffer:*mut c_void,size:i32)->i32;
    }
    #[repr(C)] struct Stat { device:u32,mode:u16,links:u16,inode:u64,uid:u32,gid:u32,atime:i64,ansec:i64,mtime:i64,mnsec:i64,ctime:i64,cnsec:i64,birth:i64,bnsec:i64,size:i64,blocks:i64,blksize:i32,flags:u32,generation:u32,rdev:u32,spare:[i64;2] }
    #[repr(C)] struct Vnode { stat:Stat,kind:i32,pad:i32,fsid:[i32;2] }
    #[repr(C)] struct VnodePath { node:Vnode,path:[u8;1024] }
    pub(super) fn files(pid:u32,suffix:&str)->io::Result<Vec<(PathBuf,u64,u64)>> {
        #[repr(C)]struct Descriptor{fd:i32,kind:u32}
        #[repr(C)]struct Info{flags:u32,status:u32,offset:i64,kind:i32,guard:u32}
        #[repr(C)]struct FilePath{file:Info,node:VnodePath}
        unsafe extern "C"{fn proc_pidfdinfo(pid:i32,fd:i32,flavor:i32,buffer:*mut c_void,size:i32)->i32;}
        let mut descriptors:Vec<Descriptor>=(0..8193).map(|_|Descriptor{fd:0,kind:0}).collect();
        let count=unsafe{proc_pidinfo(pid as i32,1,0,descriptors.as_mut_ptr().cast(),(descriptors.len()*std::mem::size_of::<Descriptor>()) as i32)};
        if count<0||count as usize%std::mem::size_of::<Descriptor>()!=0||count as usize>=descriptors.len()*std::mem::size_of::<Descriptor>(){return Err(invalid())}
        let mut files=std::collections::BTreeSet::new();let mut used=0;
        for descriptor in &descriptors[..count as usize/std::mem::size_of::<Descriptor>()] {
            if descriptor.kind!=1{continue}let mut info:FilePath=unsafe{std::mem::zeroed()};
            if unsafe{proc_pidfdinfo(pid as i32,descriptor.fd,2,(&mut info as *mut FilePath).cast(),size_of_val(&info) as i32)}!=size_of_val(&info) as i32{continue}
            if info.node.node.stat.mode&0xf000!=0x8000{continue}
            let end=info.node.path.iter().position(|byte|*byte==0).ok_or_else(invalid)?;used+=end+1;if used>262_144{return Err(invalid())}
            use std::os::unix::ffi::OsStringExt;
            let path=PathBuf::from(std::ffi::OsString::from_vec(info.node.path[..end].to_vec()));
            if path.extension().is_some_and(|extension|extension==suffix){files.insert((path,info.node.node.stat.device.into(),info.node.node.stat.inode));}
        }Ok(files.into_iter().collect())
    }
    pub(super) fn directory(pid:u32)->io::Result<PathBuf> {
        // PROC_PIDVNODEPATHINFO uses vnode_info_path records from Darwin proc_info.h.
        #[repr(C)] struct Directory { cwd:VnodePath,root:VnodePath }
        let mut info:Directory=unsafe{std::mem::zeroed()};
        if unsafe{proc_pidinfo(pid as i32,9,0,(&mut info as *mut Directory).cast(),size_of_val(&info) as i32)}!=size_of_val(&info) as i32{return Err(io::Error::last_os_error())}
        let end=info.cwd.path.iter().position(|b|*b==0).ok_or_else(invalid)?;
        use std::os::unix::ffi::OsStringExt;
        Ok(PathBuf::from(std::ffi::OsString::from_vec(info.cwd.path[..end].to_vec())))
    }
    fn bsd(pid:u32)->io::Result<Bsd> {
        // SAFETY: Bsd is a plain C record, filled only after the API confirms its whole size.
        let mut info:Bsd=unsafe{std::mem::zeroed()};
        if unsafe{proc_pidinfo(pid as i32,3,0,(&mut info as *mut Bsd).cast(),size_of_val(&info) as i32)}!=size_of_val(&info) as i32 { return Err(io::Error::last_os_error()) }
        Ok(info)
    }
    pub(super) fn snapshot(pid:u32)->io::Result<Snapshot> {
        let info=bsd(pid)?;
        let mut path=[0u8;4096];
        let n=unsafe{proc_pidpath(pid as i32,path.as_mut_ptr().cast(),path.len() as u32)};
        let executable=if n<=0 {
            let error=io::Error::last_os_error();
            if error.raw_os_error()!=Some(2){return Err(error)}
            deleted(pid).ok_or(error)?
        }else{
            if n as usize>=path.len(){return Err(invalid())}
            let end=path.iter().position(|b|*b==0).ok_or_else(invalid)?;
            String::from_utf8(path[..end].to_vec()).map_err(|_|invalid())?
        };
        if !Path::new(&executable).is_absolute(){return Err(invalid())}
        Ok(Snapshot{process:SshProcess{pid,executable,seconds:info.seconds,microseconds:info.micros},parent:info.parent,tty:info.tty as u64,foreground:info.foreground as i32,group:info.group as i32,uid:info.uid})
    }
    /// The executable of a live process whose file was deleted or replaced, which Darwin gives no path for (ENOENT): the
    /// path it was started by, named as Linux names one, so a launcher whose build is gone still links its agent to the
    /// pane's shell. The process itself could rewrite that path: with the suffix it passes no check of a program's name
    /// or file.
    fn deleted(pid:u32)->Option<String> {
        let data=procargs(pid).ok()?;let data=data.get(4..)?;
        let path=std::str::from_utf8(&data[..data.iter().position(|b|*b==0)?]).ok()?;
        (Path::new(path).is_absolute()&&path.len()<4096).then(||format!("{path} (deleted)"))
    }
    unsafe extern "C" { fn sysctl(name:*mut i32,count:u32,old:*mut std::ffi::c_void,length:*mut usize,new:*const std::ffi::c_void,newlen:usize)->i32; }
/// KERN_PROCARGS2: the argument count, the path it was started by, its arguments, its environment.
fn procargs(pid: u32) -> io::Result<Vec<u8>> {
    let mut data = vec![0; 262_144];
    let mut length = data.len();
    let mut mib = [1, 49, pid as i32];
    if unsafe {
        sysctl(
            mib.as_mut_ptr(),
            3,
            data.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null(),
            0,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    if length <= 4 || length > data.len() {
        return Err(invalid());
    }
    data.truncate(length);
    Ok(data)
}
pub(super) fn argdata(pid: u32, environment: bool) -> io::Result<Vec<u8>> {
    let data = procargs(pid)?;
    let count = i32::from_ne_bytes(data[..4].try_into().unwrap());
    if !(1..=8192).contains(&count) {
        return Err(invalid());
    }
    let begin = 4 + data[4..].iter().position(|b| *b == 0).ok_or_else(invalid)?;
    let begin = begin
        + data[begin..]
            .iter()
            .position(|b| *b != 0)
            .ok_or_else(invalid)?;
    let mut end = begin;
    for _ in 0..count {
        end += data[end..]
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(invalid)?
            + 1;
    }
    Ok(if environment {
        data[end..].to_vec()
    } else {
        data[begin..end].to_vec()
    })
}
    pub(super) fn pids()->io::Result<Vec<u32>> {
        let size=unsafe{proc_listpids(1,0,std::ptr::null_mut(),0)};
        if size<0{return Err(io::Error::last_os_error())}
        let mut pids=vec![0u32;size as usize/std::mem::size_of::<u32>()+1];
        let size=size_of_val(pids.as_slice());
        let n=unsafe{proc_listpids(1,0,pids.as_mut_ptr().cast(),i32::try_from(size).map_err(|_|invalid())?)};
        if n<0{return Err(io::Error::last_os_error())}
        if n as usize>=size{return Err(io::ErrorKind::WouldBlock.into())}
        if n as usize%std::mem::size_of::<u32>()!=0{return Err(invalid())}
        pids.truncate(n as usize/std::mem::size_of::<u32>());
        Ok(pids)
    }
    /// Each process's BSD info: a process gone meanwhile (or another account's) is skipped.
    pub(super) fn rows()->io::Result<Vec<Row>> {
        Ok(pids()?.into_iter().filter_map(|pid|bsd(pid).ok().map(|info|Row{pid,parent:info.parent,tty:info.tty as u64})).collect())
    }
}

/// Read the kernel's actual working directory, bound to the original live process instance.
pub fn directory(process:&SshProcess)->io::Result<PathBuf> {
    if identity(process.pid)?!=*process{return Err(io::ErrorKind::NotFound.into())}
    let path=platform::directory(process.pid)?;
    if !path.is_absolute(){return Err(invalid())}
    if identity(process.pid)?!=*process{return Err(io::ErrorKind::NotFound.into())}
    Ok(path)
}

/// Read only the requested environment names, bound before and after to the original live process identity.
pub fn environment(process:&SshProcess, names:&[&str])->io::Result<std::collections::BTreeMap<String,String>> {
    variables(process,names)?.into_iter().map(|(key,value)|Ok((key,String::from_utf8(value).map_err(|_|invalid())?))).collect()
}

/// Selected raw values remain private to their caller; identity and account fence both reads.
pub(crate) fn variables(process:&SshProcess,names:&[&str])->io::Result<std::collections::BTreeMap<String,Vec<u8>>> {
    variables_matching(process, |name| names.contains(&name))
}

/// A caller selects names while values remain local; the same account and live process fence both sides of the read.
pub(crate) fn variables_matching(process:&SshProcess,include:impl Fn(&str)->bool)->io::Result<std::collections::BTreeMap<String,Vec<u8>>> {
    if snapshot(process.pid)?.process!=*process{return Err(io::ErrorKind::NotFound.into())}
    let bytes=platform::argdata(process.pid,true)?;
    let mut result=std::collections::BTreeMap::new();
    for entry in bytes.split(|b|*b==0){let Some(at)=entry.iter().position(|b|*b==b'=') else{continue};
        if let Ok(name)=std::str::from_utf8(&entry[..at]) && include(name){result.insert(name.to_owned(),entry[at+1..].to_vec());}}
    if snapshot(process.pid)?.process!=*process{return Err(io::ErrorKind::NotFound.into())}Ok(result)
}

pub fn arguments(process:&SshProcess)->io::Result<Vec<String>> {
    if identity(process.pid)?!=*process{return Err(io::ErrorKind::NotFound.into())}
    let bytes=platform::argdata(process.pid,false)?;
    let bytes=bytes.strip_suffix(&[0]).ok_or_else(invalid)?;
    let result=bytes.split(|b|*b==0).map(|arg|String::from_utf8(arg.to_vec()).map_err(|_|invalid())).collect::<io::Result<Vec<_>>>()?;
    if identity(process.pid)?!=*process{return Err(io::ErrorKind::NotFound.into())}Ok(result)
}

use std::{ffi::{CStr,c_char},path::PathBuf,os::unix::ffi::OsStrExt,ffi::OsStr};
#[repr(C)]
struct Passwd {
    name: *mut c_char,
    password: *mut c_char,
    uid: u32,
    gid: u32,
    #[cfg(target_os = "macos")]
    change: i64,
    #[cfg(target_os = "macos")]
    class: *mut c_char,
    gecos: *mut c_char,
    home: *mut c_char,
    shell: *mut c_char,
    #[cfg(target_os = "macos")]
    expire: i64,
}

unsafe extern "C" {fn getpwuid_r(uid:u32,entry:*mut Passwd,bytes:*mut c_char,length:usize,result:*mut *mut Passwd)->i32;fn gethostname(bytes:*mut u8,length:usize)->i32;}
/// 0.1.9 core/dispatch/features.rs:431-438: only a distinct absolute UTF-8 login HOME, never root or NUL.
pub(crate) fn login_home(passwd:&str,login:Option<&std::path::Path>)->Option<String> {
    let login=login?.to_str()?;
    let trim=|path:&str|path.trim_end_matches('/').to_owned();
    (login.starts_with('/')&&!login.contains('\0')&&trim(login)!=trim(passwd)&&!trim(login).is_empty()).then(||login.to_owned())
}

fn account(length: usize) -> io::Result<messages::api::SshAccount> {
    let uid = unsafe { getuid() };
    let mut entry = std::mem::MaybeUninit::zeroed();
    let mut bytes = vec![0; length];
    loop {
        let mut result = std::ptr::null_mut();
        // SAFETY: the passwd record and its terminated strings belong to our live scratch buffer.
        let status = unsafe {
            getpwuid_r(
                uid,
                entry.as_mut_ptr(),
                bytes.as_mut_ptr(),
                bytes.len(),
                &mut result,
            )
        };
        if status == 34 {
            // helper2 system.rs:482: retry native ERANGE, bounded by its1MiB service limit.
            let size = bytes
                .len()
                .checked_mul(2)
                .filter(|size| *size > bytes.len() && *size <= 1_048_576)
                .ok_or_else(|| io::Error::from(io::ErrorKind::OutOfMemory))?;
            bytes.resize(size, 0);
            continue;
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        if result.is_null() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let entry = unsafe { entry.assume_init() };
        if entry.name.is_null() || entry.home.is_null() {
            return Err(io::Error::other("passwd account lookup failed"));
        }
        let home = unsafe { CStr::from_ptr(entry.home) }.to_bytes();
        if home.len() >= 4096 {
            return Err(io::Error::other("passwd account lookup failed"));
        }
        let home = PathBuf::from(OsStr::from_bytes(home));
        if !home.is_absolute() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let home=if testing() {
            let fixture=std::path::PathBuf::from(std::env::var_os("HOME").ok_or(io::ErrorKind::NotFound)?);
            if !fixture.is_absolute(){return Err(io::ErrorKind::InvalidInput.into())}let fixture=std::fs::canonicalize(fixture)?;
            if !fixture.is_dir(){return Err(io::ErrorKind::NotADirectory.into())}fixture
        }else{home};
        let home=home.to_str().ok_or_else(invalid)?.to_owned();
        let login_home=login_home(&home,std::env::var_os("HOME").as_deref().map(std::path::Path::new));
        return Ok(messages::api::SshAccount {uid,home,login_home});
    }
}

#[cfg(target_os="macos")]
fn sysctl_text_bytes(name:&CStr,limit:usize)->io::Result<Vec<u8>> {
    unsafe extern "C" {fn sysctlbyname(name:*const c_char,old:*mut std::ffi::c_void,length:*mut usize,new:*const std::ffi::c_void,newlen:usize)->i32;}
    let mut bytes=vec![0;limit];let mut length=bytes.len();
    if unsafe{sysctlbyname(name.as_ptr(),bytes.as_mut_ptr().cast(),&mut length,std::ptr::null(),0)}!=0{return Err(io::Error::last_os_error())}
    if length>limit{return Err(invalid())}bytes.truncate(length);Ok(bytes)
}
fn testing()->bool {
    #[cfg(feature="frames")]
    {crate::surface::pattern().is_some() && std::env::var_os("DISPATCH_TESTING").as_deref()==Some(OsStr::new("1"))}
    #[cfg(not(feature="frames"))]
    {false}
}
/// The account's home (its passwd entry, not HOME); a test's helper's own (`test_home`).
pub fn home()->io::Result<PathBuf>{
    if let Some(root)=test_root(){return test_home(&root)}
    Ok(PathBuf::from(account(65_536)?.home))
}

/// The HOME a helper keeps its own things under (`~/.dispatch`: its cache, run and UDP discovery folders, its stored
/// builds): the environment's; a test's helper's own (`test_home`).
pub fn home_variable()->Option<std::ffi::OsString>{
    match test_root(){Some(root)=>test_home(&root).ok().map(PathBuf::into_os_string),None=>std::env::var_os("HOME")}
}

/// The root a test runner gave this helper (DISPATCH_TEST_ROOT: helper/.cargo/config.toml, the process tests, the app's
/// XCTest runner test/xcode.py, the iPhone fixtures): a helper with one never writes the account's own home.
pub fn test_root()->Option<PathBuf>{
    std::env::var_os("DISPATCH_TEST_ROOT").map(PathBuf::from).filter(|root|root.is_absolute())
}

/// A test's helper's home: its HOME when that is a scratch folder (cargo's target/test-home, a process test's root), the
/// root's `home` (as the app's tests' System.home) when HOME is the account's own home or holds it (the app's XCTest
/// host and the iPhone fixtures run with the account's HOME: their helpers wrote the user's ~/.codex). Checked
/// (`contained`): never outside the test's folders.
fn test_home(root:&Path)->io::Result<PathBuf>{
    let given=std::env::var_os("HOME").map(PathBuf::from).filter(|home|home.is_absolute());
    let home=match given.filter(|home|!holds_account(home)){
        Some(home)=>home,
        None=>{let home=root.join("home");use std::os::unix::fs::DirBuilderExt;std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&home)?;home}
    };
    contained(&home)?;Ok(home)
}

/// Whether `path` is the account's own home or a folder holding it.
pub(crate) fn holds_account(path:&Path)->bool{
    let Ok(account)=passwd_home() else{return true};
    let real=|path:&Path|std::fs::canonicalize(path).unwrap_or_else(|_|path.to_path_buf());
    real(&account).starts_with(real(path))
}

/// Fails loudly (logged, and an error for the call that would write) when `path`, in a test's helper, is outside the
/// test's folders: its root, its scratch HOME, DISPATCH_FILE_TEST_ROOT and TMPDIR when none of these holds the account's
/// own home. Outside a test, every path is.
pub fn contained(path:&Path)->io::Result<()>{
    let Some(root)=test_root() else{return Ok(())};
    let real=|path:&Path|->PathBuf{
        // The nearest folder that exists, its links resolved, then the rest as named.
        let mut rest=Vec::new();let mut at=path.to_path_buf();
        loop{
            if let Ok(real)=std::fs::canonicalize(&at){return rest.iter().rev().fold(real,|path:PathBuf,name|path.join(name))}
            match (at.file_name().map(ToOwned::to_owned),at.parent().map(Path::to_path_buf)){(Some(name),Some(parent))=>{rest.push(name);at=parent},_=>return path.to_path_buf()}
        }
    };
    let roots=[Some(root),std::env::var_os("HOME").map(PathBuf::from),std::env::var_os("DISPATCH_FILE_TEST_ROOT").map(PathBuf::from),std::env::var_os("TMPDIR").map(PathBuf::from)]
        .into_iter().flatten().filter(|folder|folder.is_absolute()&&!holds_account(folder)).map(|folder|real(&folder)).collect::<Vec<_>>();
    let path=real(path);
    if path.components().any(|part|part==std::path::Component::ParentDir)||!roots.iter().any(|root|path.starts_with(root)){
        let error=io::Error::new(io::ErrorKind::PermissionDenied,format!("a test's helper writes only in its test folders, not {}",path.display()));
        note!("dispatch-helper: {error}");
        return Err(error)
    }
    Ok(())
}

/// The account's home as its passwd entry names it.
fn passwd_home()->io::Result<PathBuf>{
    let mut entry=std::mem::MaybeUninit::<Passwd>::zeroed();let mut bytes=vec![0 as c_char;65_536];let mut result=std::ptr::null_mut();
    // SAFETY: the record and its strings live in our buffers, which outlive their use below.
    let status=unsafe{getpwuid_r(getuid(),entry.as_mut_ptr(),bytes.as_mut_ptr(),bytes.len(),&mut result)};
    if status!=0{return Err(io::Error::from_raw_os_error(status))}
    if result.is_null(){return Err(io::ErrorKind::NotFound.into())}
    let entry=unsafe{entry.assume_init()};
    if entry.home.is_null(){return Err(invalid())}
    let home=PathBuf::from(OsStr::from_bytes(unsafe{CStr::from_ptr(entry.home)}.to_bytes()));
    if !home.is_absolute(){return Err(invalid())}
    Ok(home)
}
pub fn host()->io::Result<messages::api::SshHost> {
    let testing=testing();
    let (host,boot,hostname)=if testing {
        (if cfg!(target_os="linux"){"aa000000-0000-4000-8000-000000000002"}else{"aa000000-0000-4000-8000-000000000001"}.to_owned(),
         if cfg!(target_os="linux"){"bb000000-0000-4000-8000-000000000002"}else{"BB000000-0000-4000-8000-000000000001"}.to_owned(),"hostname".to_owned())
    }else{
        #[cfg(target_os="linux")]
        let (host,boot)={use std::io::Read;let read=|path:&str|->io::Result<String>{let mut bytes=Vec::new();std::fs::File::open(path)?.take(257).read_to_end(&mut bytes)?;if bytes.len()>256{return Err(invalid())}Ok(String::from_utf8(bytes).map_err(|_|invalid())?.trim().into())};(read("/etc/machine-id")?,read("/proc/sys/kernel/random/boot_id")?)};
        #[cfg(target_os="macos")]
        let (host,boot)={let read=|name:&CStr|->io::Result<String>{Ok(String::from_utf8(sysctl_text_bytes(name,256)?).map_err(|_|invalid())?.trim_end_matches('\0').into())};(platform_uuid()?,read(c"kern.bootsessionuuid")?)};
        let mut bytes=[0;256];if unsafe{gethostname(bytes.as_mut_ptr(),bytes.len())}!=0{return Err(io::Error::last_os_error())}
        let end=bytes.iter().position(|b|*b==0).ok_or_else(invalid)?;(host,boot,String::from_utf8(bytes[..end].to_vec()).map_err(|_|invalid())?)
    };
    if host.is_empty()||boot.is_empty(){return Err(invalid())}let release=release();
    Ok(messages::api::SshHost{identity:Some(messages::api::SshIdentity{host,boot,hostname,os:if cfg!(target_os="macos"){"Darwin"}else{"Linux"}.into(),distribution:release.distribution,os_name:release.name,os_version:release.version,os_label:release.label}),account:Some(account(65_536)?)})
}
/// The Mac's hardware platform UUID (IOPlatformUUID) through `gethostuuid(2)`, lowercase. It names the machine, where
/// `kern.uuid` named the running kernel build: that changed with every macOS update and was shared by every Mac on
/// the same build.
#[cfg(target_os = "macos")]
fn platform_uuid() -> io::Result<String> {
    unsafe extern "C" {
        fn gethostuuid(uuid: *mut u8, timeout: *const [i64; 2]) -> i32;
    }
    let mut bytes = [0u8; 16];
    let timeout = [0i64, 0];
    // SAFETY: the kernel writes exactly 16 bytes into the buffer; a zero timeout returns at once.
    if unsafe { gethostuuid(bytes.as_mut_ptr(), &timeout) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(format_uuid(&bytes))
}

/// `8-4-4-4-12` lowercase hex of 16 bytes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn format_uuid(bytes: &[u8; 16]) -> String {
    let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let hex = hex.concat();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// Optional presentation facts of the operating system; never an identity.
#[derive(Debug, Default, PartialEq, Eq)]
 struct Release {
    /// os-release ID (Linux), e.g. "ubuntu".
    pub distribution: Option<String>,
    /// os-release PRETTY_NAME, else NAME (Linux); None on macOS, where the app says "macOS".
    pub name: Option<String>,
    /// os-release VERSION_ID, or the macOS product version (kern.osproductversion), e.g. "26.1".
    pub version: Option<String>,
    /// Short display name with version: "macOS 26.1", "Ubuntu 24.04" (NAME and VERSION_ID),
    /// else the name alone.
    pub label: Option<String>,
}

/// macOS: the product version from sysctl. Linux: os-release, never sourced as shell code,
/// administrator file first, vendor file only when it is absent; upstream
/// Helpers/ssh-helper/src/host_metadata.rs:17-130 (value unchanged).
fn release() -> Release {
    #[cfg(target_os = "macos")]
    {
        let version = sysctl_text_bytes(c"kern.osproductversion", 64)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).trim_end_matches('\0').trim().to_owned())
            .filter(|version| valid_version(version));
        return Release {
            label: Some(version.as_ref().map_or("macOS".into(), |version| format!("macOS {version}"))),
            version,
            ..Release::default()
        };
    }
    #[allow(unreachable_code)]
    if !cfg!(target_os = "linux") {
        return Release::default();
    }
    let read = |path: &str| -> io::Result<String> {
        use std::io::Read;
        let file = std::fs::File::open(std::path::Path::new(path))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > FILE_LIMIT as u64 {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > FILE_LIMIT {
            return Err(invalid());
        }
        String::from_utf8(bytes).map_err(|_| invalid())
    };
    let text = match read("/etc/os-release") {
        Err(error) if error.kind() == io::ErrorKind::NotFound => read("/usr/lib/os-release"),
        result => result,
    };
    text.map(|text| parse(&text)).unwrap_or_default()
}

const FILE_LIMIT: usize = 65_536;
const VALUE_LIMIT: usize = 1024;

 fn parse(text: &str) -> Release {
    if text.len() > FILE_LIMIT {
        return Release::default();
    }
    let (mut distribution, mut pretty, mut name, mut version) = (None, None, None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        // Repeated keys use the last entry, as os-release specifies. Invalid
        // or unavailable values stay unknown instead of guessing a distro.
        match key {
            "ID" => {
                distribution = value(raw).filter(|value| {
                    value.len() <= 256
                        && value.bytes().all(|byte| {
                            byte.is_ascii_lowercase()
                                || byte.is_ascii_digit()
                                || b"._-".contains(&byte)
                        })
                });
            }
            "PRETTY_NAME" => pretty = value(raw),
            "NAME" => name = value(raw),
            "VERSION_ID" => version = value(raw).filter(|value| valid_version(value)),
            _ => {}
        }
    }
    let label = match (&name, &version) {
        (Some(name), Some(version)) => Some(format!("{name} {version}")),
        _ => pretty.clone().or_else(|| name.clone()),
    };
    Release { distribution, name: pretty.or(name), version, label }
}

/// A short dotted version ("24.04", "26.0.1", "13", "rolling"): no spaces or punctuation that
/// could pass for other text.
fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-~+".contains(&byte))
}

fn value(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() > VALUE_LIMIT * 2 || raw.chars().any(char::is_control) {
        return None;
    }
    let quote = raw
        .chars()
        .next()
        .filter(|value| matches!(value, '\'' | '"'));
    let body = if let Some(quote) = quote {
        raw.strip_prefix(quote)?.strip_suffix(quote)?
    } else {
        raw
    };
    let mut result = String::new();
    let mut characters = body.chars();
    while let Some(character) = characters.next() {
        if character == '\\' && quote != Some('\'') {
            let escaped = characters.next()?;
            if quote == Some('"') && !matches!(escaped, '$' | '`' | '"' | '\\') {
                result.push('\\');
            }
            result.push(escaped);
        } else {
            if Some(character) == quote
                || quote.is_none()
                    && (character.is_whitespace() || matches!(character, '$' | '`' | '\'' | '"'))
            {
                return None;
            }
            result.push(character);
        }
    }
    (!result.is_empty() && result.len() <= VALUE_LIMIT).then_some(result)
}

#[cfg(test)]
#[path = "process.test.rs"]
mod tests;
