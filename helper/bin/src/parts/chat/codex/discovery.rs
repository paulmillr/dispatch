//! Native foreground discovery owns bounded physical work; replay validates the same raw facts.
use crate::{process::discovery,tape::Tape,value::{self,View}};
use messages::api;
use std::{collections::BTreeMap,io,os::unix::fs::MetadataExt,path::PathBuf,sync::{Arc,Mutex,atomic::Ordering},time::{Duration,Instant}};

pub(in crate::parts::chat) struct Found {pub pane:u16,pub owner:api::SshProcess,pub process:api::SshProcess,pub directory:PathBuf,pub version:Option<String>,pub session:Option<String>,pub transcript:Option<PathBuf>,pub failure:Option<Vec<u8>>}
type Versions=BTreeMap<(PathBuf,u64,u64,i64,i64),Result<(Option<i32>,Vec<u8>),Vec<u8>>>;
pub(super) struct Discovery {worker:discovery::worker::Worker,versions:Arc<Mutex<Versions>>,scanned:discovery::Scanned,selected:BTreeMap<Vec<u8>,Selected>}
/// The session a process is known to be in beyond the files it holds, as 0.1.9 (helper/harnesses/codex/src/harness.rs
/// identify(): `statuses`, then `replacements`): the one its chat was bound to when the chat's /fork, /clear or /new
/// began, then the one the /status typed after it showed. A TUI with no private server keeps the parent's rollout open
/// beside the fork's, and opens no rollout for a new conversation before its first turn. `held`: its rollout was seen
/// open; once it no longer is, the selection ends (0.1.9 'replacement no longer owned').
pub(super) struct Selected {pub session:String,pub held:bool}
pub(super) fn panes(native:&crate::native::Native)->Vec<u8>{discovery::panes(native,|program|program.name=="codex")}

fn found(bytes:&[u8],input:&[u8])->io::Result<Vec<Found>> {
    let identify=|process:&api::SshProcess|std::path::Path::new(&process.executable).file_name().is_some_and(|name|name=="codex");
    let accept=|arguments:&[String]|!arguments.is_empty()&&!arguments.iter().skip(1).any(|argument|["exec","e","review","app-server","mcp-server","login","logout","debug","sandbox","completion","--version","-V","--help","-h"].contains(&argument.as_str()));
    discovery::found(bytes,input,&[],identify,accept).map(|facts|facts.into_iter().map(|fact|Found{pane:fact.pane,owner:fact.owner,process:fact.process,directory:fact.directory,version:None,session:None,transcript:None,failure:None}).collect())
}

/// Capture only files the verified native process actually holds, never a directory search.
pub(super) fn observe(process:&api::SshProcess)->io::Result<Vec<u8>> {
    use std::{io::Read,os::unix::{ffi::OsStrExt,fs::OpenOptionsExt}};
    let before=crate::process::raw(process.pid)?;let mut files=Vec::new();
    for (path,device,inode) in crate::process::files(process.pid)? {
        let read=(||->io::Result<_>{
            let file=std::fs::OpenOptions::new().read(true).custom_flags(crate::parts::chat::write::native::O_NONBLOCK).open(&path)?;let before=file.metadata()?;
            if !before.is_file()||before.dev()!=device||before.ino()!=inode{return Err(io::ErrorKind::PermissionDenied.into())}let mut bytes=Vec::new();file.take(65_536).read_to_end(&mut bytes)?;let after=std::fs::metadata(&path)?;
            Ok(value::map(vec![("before",value::bytes(&crate::process::registration::metadata(&before).encoded())),("after",value::bytes(&crate::process::registration::metadata(&after).encoded())),("bytes",value::bytes(&bytes))]))
        })();
        files.push(value::map(vec![("path",value::bytes(path.as_os_str().as_bytes())),("device",value::unsigned(device)),("inode",value::unsigned(inode)),("read",match read{Ok(read)=>read,Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))])})]));
    }
    let after=crate::process::raw(process.pid)?;
    Ok(value::map(vec![("before",value::bytes(&crate::process::encode(&before))),("after",value::bytes(&crate::process::encode(&after))),("uid",value::unsigned(crate::process::uid().into())),("files",value::list(files))]).encoded())
}

/// The process's session and rollout, and whether `selected` named them. A selection not yet seen open names the
/// session alone (0.1.9: 'Until its rollout opens, a TUI is known by the session its /status showed').
pub(super) fn identity(bytes:&[u8],expected:&api::SshProcess,selected:Option<&Selected>)->io::Result<(Option<String>,Option<PathBuf>,bool)> {
    if let Some(selected)=selected {
        match rollout(bytes,expected,Some(&selected.session))? {
            Some((session,path))=>return Ok((Some(session),Some(path),true)),
            None if !selected.held=>return Ok((Some(selected.session.clone()),None,true)),
            None=>{}
        }
    }
    Ok(match rollout(bytes,expected,None)? {Some((session,path))=>(Some(session),Some(path),false),None=>(None,None,false)})
}

/// `session`: only that session's rollout counts (0.1.9 jobs.rs scan()'s session filter).
pub(super) fn rollout(bytes:&[u8],expected:&api::SshProcess,session:Option<&str>)->io::Result<Option<(String,PathBuf)>> {
    use std::os::unix::ffi::OsStringExt;
    let owned=value::read(bytes)?;let root=value::view(&owned);
    let data=|view:View<'_>,key:&str|view.get(key).and_then(View::bytes).map(Vec::from).ok_or(io::ErrorKind::InvalidData);
    let before=crate::process::decode(&data(root,"before")?)?;let after=crate::process::decode(&data(root,"after")?)?;
    let uid=root.get("uid").and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData)?;
    if before.process!=*expected||after.process!=*expected||u64::from(before.uid)!=uid||u64::from(after.uid)!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
    let mut found=std::collections::BTreeSet::new();let mut changed=false;
    for file in root.get("files").and_then(View::array).ok_or(io::ErrorKind::InvalidData)? {
        let path=PathBuf::from(std::ffi::OsString::from_vec(data(file,"path")?));
        if !path.is_absolute()||path.extension().is_none_or(|extension|extension!="jsonl"){return Err(io::ErrorKind::InvalidData.into())}
        let device=file.get("device").and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData)?;let inode=file.get("inode").and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData)?;
        let read=file.get("read").ok_or(io::ErrorKind::InvalidData)?;
        if read.get("error").is_some(){changed=true;continue}
        let valid=|key|->io::Result<bool>{let bytes=data(read,key)?;let metadata=value::read(&bytes)?;let fields=value::view(&metadata).array().ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
            Ok(fields.len()==9&&fields[0].unsigned()==Some(device)&&fields[1].unsigned()==Some(inode)&&fields[4].unsigned().is_some_and(|mode|mode&0o170000==0o100000))};
        if !valid("before")?||!valid("after")?{changed=true;continue}
        let bytes=data(read,"bytes")?;if bytes.len()>65_536{return Err(io::ErrorKind::InvalidData.into())}
        if let Some((id,_,subagent))=super::records::identity(&bytes)&&!subagent&&crate::parts::chat::hooks::uuid(&id)&&session.is_none_or(|session|session==id){found.insert((id,path));}
    }
    if found.len()>1{return Err(io::Error::other("identity: Multiple Codex session files are open. Continue in Terminal until the session is unambiguous."))}
    if found.is_empty()&&changed{return Err(io::Error::other("identity: The Codex rollout identity changed."))}
    Ok(found.pop_first())
}

impl Discovery {
    pub fn new(tape:Tape)->Self{Self{worker:discovery::worker::Worker::paced(tape,"chat/codex/discovery".into()),versions:Default::default(),scanned:Default::default(),selected:BTreeMap::new()}}
    pub fn select(&mut self,process:&api::SshProcess,selected:Option<Selected>){match selected {Some(selected)=>{self.selected.insert(process.encoded(),selected);},None=>{self.selected.remove(&process.encoded());}}}
    pub fn selected(&self,process:&api::SshProcess)->Option<&Selected>{self.selected.get(&process.encoded())}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.worker.descriptors()}
    pub fn scanned(&self,pane:u16,owner:u32,generation:u64)->bool{self.scanned.contains(pane,owner,generation)}
    pub fn deadline(&self)->Option<u64>{self.worker.deadline()}
    pub fn step(&mut self,input:impl FnOnce()->Vec<u8>,known:&[api::SshProcess],now:u64)->io::Result<Option<(Vec<Found>,Vec<api::SshProcess>)>>{
        self.worker.at(now);
        let query=||value::map(vec![("panes",value::bytes(&input())),("known",value::bytes(&value::list(known.iter().map(|process|value::bytes(&process.encoded())).collect()).encoded()))]).encoded();
        let versions=self.versions.clone();
        let complete=self.worker.step_with(query,move|query,stop|{
            let query=value::read(query)?;let query=value::view(&query);
            let panes=query.get("panes").and_then(View::bytes).ok_or(io::ErrorKind::InvalidData)?;
            let known=query.get("known").and_then(View::bytes).ok_or(io::ErrorKind::InvalidData)?;
            let processes=discovery::scan(panes,&[],stop)?;
            let mut identified=Vec::new();let mut rollouts=Vec::new();
            for candidate in found(&processes,panes)? {
                if stop.load(Ordering::Acquire){break}
                let held=observe(&candidate.process);
                rollouts.push(value::map(vec![("process",value::bytes(&candidate.process.encoded())),("value",match held {Ok(bytes)=>value::bytes(&bytes),Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))])})]));
                let observed=(||->io::Result<_>{
                    let path=PathBuf::from(&candidate.process.executable);
                    let before=std::fs::metadata(&path)?;
                    if !before.is_file(){return Err(io::ErrorKind::InvalidData.into())}
                    let process_before=crate::process::identity(candidate.process.pid)?;
                    let key=(path.clone(),before.dev(),before.ino(),before.mtime(),before.mtime_nsec());
                    let cached=versions.lock().map_err(|_|io::Error::other("Version cache failed"))?.get(&key).cloned();
                    let hit=cached.is_some();
                    let result=if let Some(result)=cached {result}else{
                        let mut command=std::process::Command::new(&path);
                        command.arg("--version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
                        // Preserve upstream Job::Run's two-second probe and output resource bound.
                        let result=crate::collect::run(command,Vec::new(),Some(Instant::now()+Duration::from_secs(2)),12_000_013)
                            .map(|(status,stdout)|(status.code(),stdout)).map_err(|error|value::error(&error));
                        versions.lock().map_err(|_|io::Error::other("Version cache failed"))?.insert(key,result.clone());result
                    };
                    let after=std::fs::metadata(&path)?;
                    let process_after=crate::process::identity(candidate.process.pid)?;
                    Ok(value::map(vec![("before",value::bytes(&crate::process::registration::metadata(&before).encoded())),
                        ("after",value::bytes(&crate::process::registration::metadata(&after).encoded())),
                        ("process_before",value::bytes(&process_before.encoded())),("process_after",value::bytes(&process_after.encoded())),
                        ("cached",value::boolean(hit)),("result",match result {
                            Ok((status,stdout))=>value::map(vec![("status",status.map_or_else(value::null,|status|value::signed(status.into()))),("stdout",value::bytes(&stdout))]),
                            Err(error)=>value::map(vec![("error",value::bytes(&error))])})]))
                })();
                identified.push(value::map(vec![("process",value::bytes(&candidate.process.encoded())),("value",match observed {
                    Ok(value)=>value,Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))])})]));
            }
            Ok(value::map(vec![("processes",value::bytes(&processes)),("alive",value::bytes(&discovery::observe(known)?)),("versions",value::list(identified)),("rollouts",value::list(rollouts))]).encoded())
        })?;
        let Some((query,bytes))=complete else{return Ok(None)};
        let query=value::read(&query)?;let query=value::view(&query);let bytes=value::read(&bytes)?;let bytes=value::view(&bytes);
        fn data<'a>(v:View<'a>,key:&str)->io::Result<&'a[u8]>{v.get(key).and_then(View::bytes).ok_or(io::ErrorKind::InvalidData.into())}
        self.scanned.observe(data(query,"panes")?)?;
        let ended=discovery::ended(data(query,"known")?,data(bytes,"alive")?)?;
        let mut found=found(data(bytes,"processes")?,data(query,"panes")?)?;
        found.retain(|found|!ended.contains(&found.process));for process in &ended {self.selected.remove(&process.encoded());}
        self.read(&mut found,bytes)?;
        Ok(Some((found,ended)))
    }
    /// What a pass read of each candidate (`bytes`: its `rollouts` and `versions` rows) sets on it: its session and
    /// rollout, or its failure, and its version.
    fn read(&mut self,found:&mut [Found],bytes:View<'_>)->io::Result<()> {
        fn data<'a>(v:View<'a>,key:&str)->io::Result<&'a[u8]>{v.get(key).and_then(View::bytes).ok_or(io::ErrorKind::InvalidData.into())}
        let versions=bytes.get("versions").and_then(View::array).ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
        for candidate in found {
            let process=candidate.process.encoded();
            let rows=bytes.get("rollouts").and_then(View::array).ok_or(io::ErrorKind::InvalidData)?.filter(|row|row.get("process").and_then(View::bytes)==Some(process.as_slice())).collect::<Vec<_>>();
            // One row per process read (one process two panes show, a tmux session two clients follow, was read
            // for each and its rows' count ended the helper's loop): the first stands for it; none fails that candidate.
            let Some(row)=rows.first()else{candidate.failure=Some(value::error(&io::Error::new(io::ErrorKind::InvalidData,"the process was not read")));continue};let held=row.get("value").ok_or(io::ErrorKind::InvalidData)?;
            let result=if let Some(error)=held.get("error").and_then(View::bytes){Err(value::failure(error)?)}else{identity(held.bytes().ok_or(io::ErrorKind::InvalidData)?,&candidate.process,self.selected.get(&process))};
            match result {
                Ok((session,path,stands))=>{
                    if !stands {self.selected.remove(&process);}else if path.is_some()&&let Some(selected)=self.selected.get_mut(&process){selected.held=true;}
                    candidate.session=session;candidate.transcript=path;
                },Err(error)=>candidate.failure=Some(value::error(&error))}

            let rows=versions.iter().filter(|row|row.get("process").and_then(View::bytes)==Some(process.as_slice())).collect::<Vec<_>>();
            let Some(row)=rows.first()else{continue};
            let observed=row.get("value").ok_or(io::ErrorKind::InvalidData)?;
            if observed.get("error").is_some(){continue}
            let before=data(observed,"before")?;let after=data(observed,"after")?;
            if before!=after||data(observed,"process_before")?!=process||data(observed,"process_after")?!=process{continue}
            let metadata=value::read(before)?;let metadata=value::view(&metadata).array().ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
            if metadata.len()!=9||!metadata[4].unsigned().is_some_and(|mode|mode&0o170000==0o100000){continue}
            let result=observed.get("result").ok_or(io::ErrorKind::InvalidData)?;
            if result.get("error").is_some(){continue}
            candidate.version=result.get("stdout").and_then(View::bytes).and_then(|bytes|std::str::from_utf8(bytes).ok())
                .and_then(|text|text.trim().strip_prefix("codex-cli ")).map(str::trim).filter(|version|!version.is_empty()).map(str::to_owned);
        }
        Ok(())
    }
    pub fn close(&mut self){self.worker.close();self.scanned=Default::default();}
    pub fn closed(&self)->bool{self.worker.closed()}
    pub fn resume(&mut self)->io::Result<bool>{self.worker.resume()}
    pub fn finished(&mut self)->io::Result<bool>{self.worker.finished()}
}

#[cfg(test)]
#[path="discovery.test.rs"]
mod tests;
