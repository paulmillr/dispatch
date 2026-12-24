//! Raw native process observations shared by owners; authorization stays in the calling policy.
use super::{Snapshot,self as process};
use crate::{tape::Tape,value};
use messages::api::SshProcess;
use std::io;

pub(crate) struct Observed {tape:Tape,section:String}
impl Observed {
    pub fn new(tape:Tape,section:String)->Self{Self{tape,section}}
    pub fn sample(&self,pid:u32)->io::Result<Snapshot>{
        self.tape.fact(&self.section,"process",value::unsigned(pid.into()).encoded(),||process::raw(pid).map(|row|process::encode(&row)),process::decode)
    }
    pub fn uid(&self)->io::Result<u32>{
        self.tape.fact(&self.section,"uid",value::null().encoded(),||Ok(value::unsigned(process::uid().into()).encoded()),|bytes|value::view(&value::read(bytes)?).unsigned().ok_or(io::ErrorKind::InvalidData)?.try_into().map_err(|_|io::ErrorKind::InvalidData.into()))
    }
    /// A process of a verified server's tree, sampled now: same account, on a terminal, a descendant of exactly that
    /// server, both unchanged around the walk.
    pub fn member(&self,server:&SshProcess,pid:u32)->io::Result<Snapshot>{
        let uid=self.uid()?;let root=self.sample(server.pid)?;let shell=self.sample(pid)?;
        if root.process!=*server||root.uid!=uid||shell.uid!=uid||shell.tty==0||pid==server.pid
            ||!process::descendant_with(&shell.process,&root.process,uid,|pid|self.sample(pid))?{return Err(io::ErrorKind::PermissionDenied.into())}
        // The server is the same while its parent changes (its client ended: Endpoint::verify).
        if !self.sample(pid)?.same(&shell)||self.sample(server.pid).map(|again|(again.process,again.uid))?!=(root.process,root.uid){return Err(io::ErrorKind::NotFound.into())}Ok(shell)
    }
    pub fn identity(&self,pid:u32)->io::Result<SshProcess>{process::snapshot_with(pid,|pid|self.sample(pid),||self.uid()).map(|row|row.process)}
    /// The terminal's foreground members. `tty` (the terminal's own side) narrows the live candidates to the processes the
    /// shared table (process::table) puts on it: a foreground member's controlling terminal is its session's, this one, so
    /// no member is lost, and a host with hundreds of processes no longer samples each of them in full every sample (an idle
    /// shell's helper at 60-110% CPU). Recorded "pids" replay as recorded.
    pub fn foreground(&self,fd:&crate::io::Descriptor,tty:Option<&std::path::Path>)->io::Result<Vec<messages::api::MuxProgram>>{
        process::foreground_with(||{
            self.tape.fact(&self.section,"group",value::signed(fd.id().into()).encoded(),||process::group(fd.host()?).map(|group|value::signed(group.into()).encoded()),|bytes|value::view(&value::read(bytes)?).signed().and_then(|group|i32::try_from(group).ok()).ok_or_else(||io::ErrorKind::InvalidData.into()))
        },||{
            self.tape.fact(&self.section,"pids",value::null().encoded(),||{
                use std::os::unix::fs::MetadataExt;
                let terminal=tty.and_then(|path|std::fs::metadata(path).ok()).map(|meta|meta.rdev() as u32 as u64).filter(|tty|*tty!=0);
                let pids=match terminal {Some(tty)=>process::table()?.iter().filter(|row|row.tty==tty).map(|row|row.pid).collect(),None=>process::pids()?};
                Ok(value::list(pids.into_iter().map(|pid|value::unsigned(pid.into())).collect()).encoded())
            },pids)
        },|pid|self.sample(pid),|pid|self.identity(pid),||self.uid())
    }
    pub fn arguments(&self,owner:&SshProcess)->io::Result<Vec<String>>{
        self.tape.fact(&self.section,"arguments",owner.encoded(),||Ok(value::list(process::arguments(owner)?.iter().map(|arg|value::text(arg)).collect()).encoded()),|bytes|value::view(&value::read(bytes)?).array().ok_or(io::ErrorKind::InvalidData)?.map(|v|v.string().map(str::to_owned).ok_or(io::ErrorKind::InvalidData.into())).collect())
    }
    /// A foreground job belongs to its owned root, or to one unambiguous foreground transport. Only a job that reads
    /// for a tmux client or a known transport (`reads_for_tmux`) is one: never the terminal's shell at its prompt, nor
    /// any other program whose output merely spells a control stream.
    pub fn control(&self,owner:u32,fd:&crate::io::Descriptor)->io::Result<(Snapshot,Vec<Snapshot>)>{
        let uid=self.uid()?;let shell=self.sample(owner)?;
        if shell.uid!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
        let ids=self.tape.fact(&self.section,"foreground",process::encode(&shell),||{
            process::foreground(fd.host()?).map(|members|value::list(members.into_iter().map(|p|value::unsigned(p.pid.into())).collect()).encoded())
        },pids)?;
        let mut members=Vec::new();
        for pid in ids{
            let client=self.sample(pid)?;
            if client.uid!=uid||client.tty!=shell.tty||client.group!=shell.foreground||client.foreground!=shell.foreground
                ||!process::descendant_with(&client.process,&shell.process,uid,|pid|self.sample(pid))?{return Err(io::ErrorKind::PermissionDenied.into())}
            members.push(client);
        }
        if !reads_for_tmux(&members){return Err(io::ErrorKind::PermissionDenied.into())}
        let client=if members.iter().any(|p|p.process==shell.process){shell.clone()}else if let [client]=members.as_slice(){client.clone()}else{
            let mut root=None;
            for candidate in &members{
                let mut owns=true;
                for member in &members{if !process::descendant_with(&member.process,&candidate.process,uid,|pid|self.sample(pid))?{owns=false;break}}
                if owns{root=Some(candidate.clone());break}
            }
            root.ok_or(io::ErrorKind::PermissionDenied)?
        };
        for sample in std::iter::once(&shell).chain(&members){if self.sample(sample.process.pid)?!=*sample{return Err(io::ErrorKind::NotFound.into())}}
        Ok((client,members))
    }
    /// A local control client belongs to the owned carrier's foreground job, not merely its PID namespace.
    pub fn controller(&self,uid:u32,server:&Snapshot,owner:u32,client:u32,parent:Option<u32>)->io::Result<Snapshot>{
        let owner=self.sample(owner)?;let client=self.sample(client)?;
        if server.uid!=uid||owner.uid!=uid||client.uid!=uid||client.tty!=owner.tty||client.group!=client.foreground||client.group!=owner.foreground
            ||client.process.executable!=server.process.executable||parent.is_some_and(|parent|parent!=server.process.pid)
            ||!process::descendant_with(&client.process,&owner.process,uid,|pid|self.sample(pid))?{return Err(io::ErrorKind::PermissionDenied.into())}
        for sample in [&owner,&client]{if self.sample(sample.process.pid)?!=*sample{return Err(io::ErrorKind::NotFound.into())}}
        Ok(client)
    }
}

/// The programs a tmux control stream's commands may be written to, by their kernel-reported executable's name: a tmux
/// client itself, or a transport that carries what is typed to one elsewhere (ssh, mosh's client, this helper's own
/// `dispatch-helper ssh` viewer). Bytes on a terminal are untrusted (anyone's `cat`, `curl`, log or build output can spell
/// a control stream), so a stream is admitted only while its terminal's reader is positively one of these.
pub(crate) fn tmux_reader(executable:&str)->bool{
    matches!(std::path::Path::new(executable).file_name().and_then(|name|name.to_str()),Some("tmux"|"ssh"|"mosh-client"|"dispatch-helper"))
}

/// Whether a terminal's foreground job (`members`, already verified as one group of the terminal's own tree) reads for
/// a tmux client: one member is a `tmux_reader` and every other member is one of its ancestors in the job (the pane's
/// non-interactive `sh -c` running it, a wrapper such as `strace` or `time`). A job holding anything beside that chain
/// (the shell alone at its prompt, `cat`, a pipeline's other side) is refused.
pub(crate) fn reads_for_tmux(members:&[Snapshot])->bool{
    members.iter().filter(|reader|tmux_reader(&reader.process.executable)).any(|reader|{
        let mut chain=std::collections::BTreeSet::from([reader.process.pid]);let mut at=reader.parent;
        while let Some(parent)=members.iter().find(|member|member.process.pid==at){if !chain.insert(at){break}at=parent.parent;}
        members.iter().all(|member|chain.contains(&member.process.pid))
    })
}

fn pids(bytes:&[u8])->io::Result<Vec<u32>>{value::view(&value::read(bytes)?).array().ok_or(io::ErrorKind::InvalidData)?.map(|pid|pid.unsigned().and_then(|pid|u32::try_from(pid).ok()).ok_or_else(||io::ErrorKind::InvalidData.into())).collect()}

/// A pinned process exit is an owned readiness resource, including for a borrowed nonchild.
pub(crate) struct Exit {resource:crate::io::Resource<Watching>,tape:Tape,section:String,args:Vec<u8>,exited:bool,pid:u32}
struct Watching {reactor:crate::reactor::Reactor,exit:crate::reactor::Exit}
impl std::os::fd::AsRawFd for Watching {fn as_raw_fd(&self)->std::os::fd::RawFd{self.reactor.fd()}}
impl Exit {
    pub fn new(tape:Tape,section:String,owner:SshProcess)->io::Result<Self>{
        let observed=Observed::new(tape.clone(),section.clone());let before=observed.sample(owner.pid)?;
        if before.process!=owner||before.uid!=observed.uid()?{return Err(io::ErrorKind::PermissionDenied.into())}
        let args=process::encode(&before);
        let resource=crate::io::Resource::create(tape.clone(),section.clone(),args.clone(),||{
            let reactor=crate::reactor::Reactor::new()?;let exit=reactor.child(owner.pid)?;Ok(Watching{reactor,exit})
        })?;
        let after=observed.sample(owner.pid)?;
        if after.process!=owner||after.uid!=before.uid{return Err(io::ErrorKind::NotFound.into())}
        Ok(Self{resource,tape,section,args,exited:false,pid:owner.pid})
    }
    pub fn descriptor(&self)->Option<crate::io::Descriptor>{self.resource.descriptor.clone()}
    pub fn pid(&self)->u32{self.pid}
    pub fn poll(&mut self)->io::Result<bool>{
        if self.resource.descriptor.is_none(){return Err(io::ErrorKind::NotConnected.into())}
        if self.exited{return Ok(true)}
        let Some((args,result))=self.tape.ready(&self.section,"exit",||{
            let physical=self.resource.physical.as_ref()?;
            for _ in 0..{match physical.reactor.poll(){
                Ok(Some(ready))if physical.exit.exited(ready)=>return Some((self.args.clone(),Ok(value::null().encoded()))),
                Ok(Some(_))=>{},Ok(None)=>return None,Err(error)=>return Some((self.args.clone(),Err(error))),
            }}unreachable!("poll ends with process exit or an empty queue")
        })?else{return Ok(false)};
        self.tape.decoded(&self.section,"exit",&args,|args|if args==self.args{Ok(())}else{Err(io::ErrorKind::InvalidData.into())})?;
        let bytes=result?;
        self.tape.decoded(&self.section,"exit",&bytes,|bytes|if value::view(&value::read(bytes)?).is_null(){Ok(())}else{Err(io::ErrorKind::InvalidData.into())})?;
        self.exited=true;Ok(true)
    }
    pub fn close(&mut self)->io::Result<()>{self.resource.close(||{})}
}

#[cfg(test)]
#[path="observed.test.rs"]
mod tests;
