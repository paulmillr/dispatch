//! The retained native idle-shell policy, including stopped, background and disowned terminal jobs.
mod worker;
pub(crate) use worker::Worker;
use super::Snapshot;
use crate::value::{self,View};
use std::{io,path::Path};

/// Kernel observations, before deciding whether a terminal can be closed.
pub(crate) struct Jobs {state:Option<String>,running:Option<i32>,input:Option<bool>,children:Vec<u32>,terminal:Vec<u32>}
impl Jobs {
    pub fn encode(&self)->Vec<u8>{
        let pids=|v:&Vec<u32>|value::list(v.iter().map(|v|value::unsigned((*v).into())).collect());
        value::map(vec![("state",self.state.as_deref().map_or_else(value::null,value::text)),("running",self.running.map_or_else(value::null,|v|value::signed(v.into()))),("input",self.input.map_or_else(value::null,value::boolean)),("children",pids(&self.children)),("terminal",pids(&self.terminal))]).encoded()
    }
    pub fn decode(bytes:&[u8])->io::Result<Self>{
        let owned=value::read(bytes)?;let row=value::view(&owned);
        let invalid=||io::Error::from(io::ErrorKind::InvalidData);
        let pids=|key|->io::Result<Vec<u32>>{row.get(key).and_then(View::array).ok_or_else(invalid)?.map(|v|v.unsigned().and_then(|v|v.try_into().ok()).ok_or_else(invalid)).collect()};
        let state=row.get("state").ok_or_else(invalid)?;let running=row.get("running").ok_or_else(invalid)?;
        Ok(Self{state:if state.is_null(){None}else{Some(state.string().ok_or_else(invalid)?.into())},running:if running.is_null(){None}else{Some(running.signed().and_then(|v|v.try_into().ok()).ok_or_else(invalid)?)},input:row.get("input").and_then(View::boolean),children:pids("children")?,terminal:pids("terminal")?})
    }
}

fn interactive(shell:&Snapshot,arguments:&[String])->bool{
    let name=Path::new(&shell.process.executable).file_name().and_then(|n|n.to_str());
    let interactive=!arguments.is_empty()&&arguments.iter().skip(1).all(|arg|{
        matches!(arg.as_str(),"--login"|"--interactive")
            ||(name==Some("bash")&&matches!(arg.as_str(),"--posix"|"--noprofile"))
            ||arg.strip_prefix('-').is_some_and(|v|!v.is_empty()&&v.bytes().all(|c|matches!(c,b'i'|b'l')))
    });
    matches!(name,Some("sh"|"bash"|"zsh"|"fish"|"dash"|"ksh"|"tcsh"|"csh"))
        &&shell.foreground>1&&shell.foreground==shell.group&&shell.tty!=0&&shell.tty!=u32::MAX as u64&&interactive
}

/// One job that keeps an otherwise interactive shell busy. If it exits, inspect again for the remaining jobs.
fn blocking_job(shell:&Snapshot,arguments:&[String],jobs:&Jobs)->Option<u32>{
    if !interactive(shell,arguments){return None}
    jobs.children.iter().chain(&jobs.terminal).copied().find(|&pid|pid>1&&pid!=shell.process.pid)
}

pub(crate) fn check(shell:&Snapshot,arguments:&[String],jobs:&Jobs)->bool{
    if !interactive(shell,arguments){return false}
    let sleeping=match (&jobs.state,jobs.running){(Some(state),None)=>state=="S",(None,Some(running))=>running==0,_=>false};
    sleeping&&jobs.input!=Some(false)&&jobs.children.iter().all(|pid|*pid==shell.process.pid)
        &&jobs.terminal.contains(&shell.process.pid)&&jobs.terminal.iter().all(|pid|*pid==shell.process.pid)
}

#[cfg(target_os="linux")]
/// `shared`: the sample's process table (a display check); else a walk of its own (a decision sees what runs now).
pub(crate) fn jobs(shell:&Snapshot,shared:bool)->io::Result<Jobs>{
    use std::{fs::File,io::Read};
    let read=|pid|->io::Result<String>{
        let mut bytes=String::new();File::open(format!("/proc/{pid}/stat"))?.take(8193).read_to_string(&mut bytes)?;
        if bytes.len()>8192{return Err(io::ErrorKind::InvalidData.into())}Ok(bytes)
    };
    let text=read(shell.process.pid)?;
    let state=text.rsplit_once(") ").and_then(|(_,v)|v.split_whitespace().next()).ok_or(io::ErrorKind::InvalidData)?.to_owned();
    let mut jobs=Jobs{state:Some(state),running:None,input:None,children:Vec::new(),terminal:vec![shell.process.pid]};
    // The other processes from the shared table: every pane checks in the same sample (process::table).
    let rows=if shared{super::table()?}else{std::sync::Arc::new(super::rows()?)};
    for row in rows.iter().filter(|row|row.pid!=shell.process.pid){
        let (mut child,mut terminal)=(row.parent==shell.process.pid,row.tty==shell.tty);
        if shared && (child||terminal) {
            // A display sample may reuse a snapshot of the table, but an exited/reassigned job cannot keep a
            // shell busy. Confirm only the candidates, never walk the table again or relax a close decision.
            match read(row.pid) {
                Ok(stat)=>{
                    let (_,tail)=stat.rsplit_once(") ").ok_or(io::ErrorKind::InvalidData)?;
                    let mut fields=tail.split_whitespace();
                    if matches!(fields.next(),Some("Z"|"X")){continue}
                    let parent=fields.next().and_then(|f|f.parse::<u32>().ok()).ok_or(io::ErrorKind::InvalidData)?;
                    let tty=fields.nth(2).and_then(|f|f.parse::<i32>().ok()).ok_or(io::ErrorKind::InvalidData)?;
                    child=parent==shell.process.pid;terminal=tty as u32 as u64==shell.tty;
                }
                Err(error) if error.kind()==io::ErrorKind::NotFound=>continue,
                // A failed observation is not evidence that the recorded member is gone.
                Err(_)=>{},
            }
        }
        if child{jobs.children.push(row.pid)}
        if terminal{jobs.terminal.push(row.pid)}
    }jobs.children.sort_unstable();jobs.terminal.sort_unstable();
    // A login Bash also sleeps in profile scripts (for instance reading a command substitution's
    // pipe before its child becomes visible). Verify the terminal wait, not just TASK_INTERRUPTIBLE.
    if jobs.state.as_deref()==Some("S")&&jobs.children.is_empty()&&jobs.terminal==[shell.process.pid]
        &&Path::new(&shell.process.executable).file_name().is_some_and(|name|name=="bash") {
        jobs.input=bash_input(shell);
    }
    Ok(jobs)
}

#[cfg(target_os="linux")]
fn bash_input(shell:&Snapshot)->Option<bool>{
    use std::os::unix::fs::{FileTypeExt,MetadataExt};
    #[cfg(target_arch="x86_64")]
    const CALLS:(i32,i32)=(0,270); // read, pselect6
    #[cfg(target_arch="aarch64")]
    const CALLS:(i32,i32)=(63,72);
    #[cfg(not(any(target_arch="x86_64",target_arch="aarch64")))]
    const CALLS:(i32,i32)=(-2,-2);
    if CALLS.0<0{return None}
    let proc=format!("/proc/{}",shell.process.pid);
    // Ptrace restrictions can hide this on external panes; retain the older conservative facts there.
    let call=std::fs::read_to_string(format!("{proc}/syscall")).ok()?;
    let mut fields=call.split_whitespace();
    let number=match fields.next()?{"running"=>return Some(false),field=>field.parse::<i32>().ok()?};
    let mut arg=||u64::from_str_radix(fields.next()?.strip_prefix("0x")?,16).ok();
    let first=arg()?;
    let fd=if number==CALLS.0{first}
    else if number==CALLS.1&&first==1&&arg()?!=0&&arg()?==0&&arg()?==0{0} // Readline waits for stdin only.
    else{return Some(false)};
    let file=std::fs::metadata(format!("{proc}/fd/{fd}")).ok()?;
    Some(file.file_type().is_char_device()&&file.rdev() as u32 as u64==shell.tty)
}


#[cfg(target_os="macos")]
pub(crate) fn jobs(shell:&Snapshot,_shared:bool)->io::Result<Jobs>{
    use std::{ffi::c_void,mem::{size_of,size_of_val}};
    // Darwin proc_info.h proc_taskinfo, unchanged from the retained native sampler.
    #[repr(C)]
    struct Task{
        virtual_size:u64,resident_size:u64,total_user:u64,total_system:u64,threads_user:u64,threads_system:u64,
        policy:i32,faults:i32,pageins:i32,cow_faults:i32,messages_sent:i32,messages_received:i32,
        syscalls_mach:i32,syscalls_unix:i32,switches:i32,threads:i32,running:i32,priority:i32,
    }
    unsafe extern "C"{
        fn proc_pidinfo(pid:i32,flavor:i32,arg:u64,buffer:*mut c_void,size:i32)->i32;
        fn proc_listpids(kind:u32,info:u32,buffer:*mut c_void,size:i32)->i32;
    }
    let mut info:Task=unsafe{std::mem::zeroed()};
    // PROC_PIDTASKINFO=4 inspects this exact process; the complete buffer must be returned.
    if unsafe{proc_pidinfo(shell.process.pid as i32,4,0,(&mut info as *mut Task).cast(),size_of_val(&info) as i32)}!=size_of_val(&info) as i32{
        return Err(io::ErrorKind::InvalidData.into())
    }
    let mut jobs=Jobs{state:None,running:Some(info.running),input:None,children:Vec::new(),terminal:Vec::new()};
    // PROC_PPID_ONLY=6, PROC_TTY_ONLY=3 include background/stopped/disowned terminal work.
    for (kind,value) in [(6,shell.process.pid),(3,shell.tty as u32)]{
        let mut pids=[0i32;1024];
        let count=unsafe{proc_listpids(kind,value,pids.as_mut_ptr().cast(),size_of_val(&pids) as i32)};
        if count<0||count as usize>=size_of_val(&pids)||count as usize%size_of::<i32>()!=0{return Err(io::ErrorKind::InvalidData.into())}
        let members=&pids[..count as usize/size_of::<i32>()];
        let target=if kind==3{&mut jobs.terminal}else{&mut jobs.children};
        target.extend(members.iter().copied().filter(|pid|*pid>0).map(|pid|pid as u32));target.sort_unstable();
    }Ok(jobs)
}
