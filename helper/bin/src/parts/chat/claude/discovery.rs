//! One native foreground/registry observer, with raw captured IO and unchanged identity validation on replay.
use super::identity::{self,Session};
use crate::{process::{self,discovery},value::{self,View},tape::Tape};
use std::{collections::BTreeMap,io::{self,Read},os::{fd::RawFd,unix::{ffi::OsStringExt,fs::OpenOptionsExt}},path::PathBuf,rc::Rc,cell::RefCell};
const NAMES:[&str;2]=["HOME","CLAUDE_CONFIG_DIR"];
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}

pub(in crate::parts::chat) struct Discovery {
    worker:discovery::worker::Worker,native:Rc<RefCell<crate::native::Native>>,home:PathBuf,remote:bool,
    tape:Tape,watch:Option<crate::watch::Shared>,watched:BTreeMap<PathBuf,u64>,known:BTreeMap<u32,(messages::api::SshProcess,PathBuf)>,revision:u64,sealed:bool,failure:Option<io::Error>,scanned:discovery::Scanned,
    /// Claude processes whose registry did not read whole in the last passes, and when the next pass looks again.
    unread:BTreeMap<u32,u8>,retry:Option<u64>,
}
impl Discovery {
    pub fn new(helper:&crate::parts::helper::Helper)->Self {
        Self{worker:discovery::worker::Worker::paced(helper.tape(),"chat/claude/discovery".into()),native:helper.native(),home:helper.home(),remote:helper.remote(),tape:helper.tape(),watch:None,watched:BTreeMap::new(),known:BTreeMap::new(),revision:0,sealed:false,failure:None,scanned:Default::default(),unread:BTreeMap::new(),retry:None}
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.worker.descriptors().into_iter().chain(self.watch.iter().flat_map(|watch|watch.borrow().descriptor())).collect()}
    pub fn scanned(&self,pane:u16,owner:u32,generation:u64)->bool{self.scanned.contains(pane,owner,generation)}
    pub fn close(&mut self){self.worker.close();self.scanned=Default::default();self.unread.clear();self.retry=None;if let Some(watch)=self.watch.take()&&let Err(error)=watch.borrow_mut().close(){self.failure.get_or_insert(error);}self.watched.clear();}
    pub fn seal(&mut self){self.sealed=true;self.close()}
    pub fn refresh(&mut self)->io::Result<u64>{self.revision=self.revision.checked_add(1).ok_or_else(invalid)?;Ok(self.revision)}
    pub fn finished(&mut self)->io::Result<bool>{let joined=self.worker.finished()?;if joined&&let Some(error)=self.failure.take(){return Err(error)}Ok(joined)}
    /// When a scan held back after its panes printed is due (worker::PAUSE).
    pub fn deadline(&self)->Option<u64>{self.worker.deadline().into_iter().chain(self.retry).min()}
    pub fn step(&mut self,allowed:bool,now:u64)->io::Result<Option<(u64,Vec<Session>,Vec<messages::api::SshProcess>)>> {
        self.worker.at(now);
        if self.retry.is_some_and(|at|now>=at){self.retry=None;self.revision=self.revision.checked_add(1).ok_or_else(invalid)?;}
        let allowed=allowed&&!self.sealed;
        if !allowed{self.close()}
        if allowed&&!self.worker.resume()?{return Ok(None)}
        // A watch it cannot make now (inotify instances or descriptors exhausted) is made on a later pass; meanwhile
        // the registry is read when its panes change, never this helper's end.
        if allowed&&self.watch.is_none(){match crate::watch::Observer::new(self.tape.clone(),"chat/claude/registry-watch".into()){
            Ok(watch)=>self.watch=Some(watch),
            Err(error)=>crate::hooks::noted(&WATCH,&format!("dispatch-helper: the Claude registry is not watched: {error}")),
        }}
        if let Some(watch)=&self.watch&&!watch.borrow_mut().changed()?.is_empty(){self.revision=self.revision.checked_add(1).ok_or_else(invalid)?;}
        let query=||value::map(vec![("panes",value::bytes(&discovery::panes(&self.native.borrow(),|_|true))),("home",value::bytes(self.home.as_os_str().as_encoded_bytes())),("remote",value::boolean(self.remote)),("revision",value::unsigned(self.revision)),("known",value::list(self.known.values().map(|(process,_)|value::bytes(&process.encoded())).collect()))]).encoded();
        let complete=self.worker.step_with(query,|query,stop|{
            let query=value::read(query)?;let query=value::view(&query);
            let panes=query.get("panes").and_then(View::bytes).ok_or_else(invalid)?;
            let home=PathBuf::from(std::ffi::OsString::from_vec(query.get("home").and_then(View::bytes).ok_or_else(invalid)?.to_vec()));
            let processes=discovery::scan(panes,&NAMES,stop)?;
            let mut rows=Vec::new();
            for found in discovery::found(&processes,panes,&NAMES,identity::matches,identity::interactive)? {
                if stop.load(std::sync::atomic::Ordering::Acquire){break}
                let facts=(||->io::Result<_>{
                    let home=found.environment.get("CLAUDE_CONFIG_DIR").filter(|s|!s.is_empty()).map(PathBuf::from)
                        .or_else(||found.environment.get("HOME").filter(|s|!s.is_empty()).map(|s|PathBuf::from(s).join(".claude"))).unwrap_or_else(||home.join(".claude"));
                    if !home.is_absolute()||home.as_os_str().len()>4096{return Err(invalid())}
                    let registry=home.join("sessions").join(format!("{}.json",found.process.pid));
                    let facts=process::registration::observe(&found.process)?;
                    let file=std::fs::File::options().read(true).custom_flags(super::super::write::native::O_NOFOLLOW|super::super::write::native::O_NONBLOCK|super::super::write::native::O_CLOEXEC).open(&registry)?;
                    let before=file.metadata()?;if !before.is_file(){return Err(invalid())}
                    let mut bytes=Vec::new();(&file).take(65_537).read_to_end(&mut bytes)?;if bytes.len()>65_536{return Err(invalid())}
                    let after=file.metadata()?;let process_after=process::snapshot(found.process.pid)?;
                    Ok(value::map(vec![("home",value::bytes(home.as_os_str().as_encoded_bytes())),("registry",value::bytes(registry.as_os_str().as_encoded_bytes())),("facts",value::bytes(&facts)),
                        ("before",value::bytes(&identity::metadata(&before).encoded())),("after",value::bytes(&identity::metadata(&after).encoded())),("data",value::bytes(&bytes)),("process_after",value::bytes(&process::encode(&process_after)))]))
                })();
                rows.push(value::map(vec![("pane",value::unsigned(found.pane.into())),("pid",value::unsigned(found.process.pid.into())),("value",match facts{Ok(facts)=>facts,Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))])})]));
            }
            let expected=value::list(query.get("known").and_then(View::array).ok_or_else(invalid)?.map(|row|row.bytes().map(value::bytes).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?).encoded();
            Ok(value::map(vec![("processes",value::bytes(&processes)),("registrations",value::list(rows)),("alive",value::bytes(&discovery::observe(&expected)?))]).encoded())
        })?;
        let Some((query,bytes))=complete else{return Ok(None)};
        let query=value::read(&query)?;let query=value::view(&query);let bytes=value::read(&bytes)?;let bytes=value::view(&bytes);
        let remote=query.get("remote").and_then(View::boolean).ok_or_else(invalid)?;
        let panes=query.get("panes").and_then(View::bytes).ok_or_else(invalid)?;
        self.scanned.observe(panes)?;
        let rows=bytes.get("registrations").and_then(View::array).ok_or_else(invalid)?.collect::<Vec<_>>();
        let mut sessions=Vec::new();let mut unread=Vec::new();
        for found in discovery::found(bytes.get("processes").and_then(View::bytes).ok_or_else(invalid)?,panes,&NAMES,identity::matches,identity::interactive)? {
            let matching=rows.iter().filter(|row|row.get("pane").and_then(View::unsigned)==Some(found.pane.into())&&row.get("pid").and_then(View::unsigned)==Some(found.process.pid.into())).collect::<Vec<_>>();
            let [row]=matching.as_slice()else{return Err(invalid())};let row=row.get("value").ok_or_else(invalid)?;
            let pid=found.process.pid;if row.get("error").is_some(){unread.push(pid);continue}
            let checked=(||->io::Result<_>{
                let bytes=|name|row.get(name).and_then(View::bytes).ok_or_else(invalid);
                let facts=bytes("facts")?;let (before,_,_,_)=process::registration::read(facts,&found.process)?;
                if process::decode(bytes("process_after")?)?!=before{return Err(invalid())}
                let metadata=value::read(bytes("before")?)?;
                if bytes("before")?!=bytes("after")?{return Err(invalid())}
                let metadata=value::view(&metadata).array().ok_or_else(invalid)?.collect::<Vec<_>>();let data=bytes("data")?;
                if metadata.len()!=9||metadata[..5].iter().any(|v|v.unsigned().is_none())||metadata[5..].iter().any(|v|v.signed().is_none())||metadata[2].unsigned()!=Some(before.uid.into())||metadata[3].unsigned()!=Some(data.len() as u64)||!metadata[4].unsigned().is_some_and(|mode|mode&0o170000==0o100000){return Err(invalid())}
                let home=PathBuf::from(std::ffi::OsString::from_vec(bytes("home")?.to_vec()));
                let registry=PathBuf::from(std::ffi::OsString::from_vec(bytes("registry")?.to_vec()));
                if !home.is_absolute()||home.as_os_str().len()>4096||registry!=home.join("sessions").join(format!("{}.json",found.process.pid)){return Err(invalid())}
                let registration=identity::decode(data,facts,&found.process,&home,remote)?;
                Ok(Session{pane:found.pane,owner:found.owner,process:found.process,registry,registration})
            })();
            if let Ok(session)=checked {
                if let Some((_,old))=self.known.insert(session.process.pid,(session.process.clone(),session.registry.clone())) && old!=session.registry && let Some(token)=self.watched.remove(&old) && let Some(watch)=&self.watch{watch.borrow_mut().unwatch(token);}
                if let Some(watch)=&self.watch&&!self.watched.contains_key(&session.registry){if let Ok(token)=watch.borrow_mut().watch(&session.registry,false){self.watched.insert(session.registry.clone(),token);}}
                sessions.push(session);
            }else{unread.push(pid);}
        }
        // Claude rewrites its registry as its status changes, and a read can meet the rewrite. Dropping that session
        // from a pass unhooks its chat and can lose its last status (idle) for good, so the pass is withheld and looked
        // at again shortly. A registry that stays unreadable (one not written yet, or refused) is left out after
        // `RETRIES` looks.
        self.unread=unread.into_iter().map(|pid|(pid,self.unread.get(&pid).copied().unwrap_or(0).saturating_add(1))).collect();
        if self.unread.values().any(|&looks|looks<=RETRIES){self.retry=Some(now.saturating_add(RETRY));return Ok(None)}
        let expected=value::list(query.get("known").and_then(View::array).ok_or_else(invalid)?.map(|row|row.bytes().map(value::bytes).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?).encoded();
        let ended=discovery::ended(&expected,bytes.get("alive").and_then(View::bytes).ok_or_else(invalid)?)?;
        for process in &ended {
            if self.known.get(&process.pid).is_some_and(|(current,_)|current==process) {
                if let Some((_,path))=self.known.remove(&process.pid)&&let Some(token)=self.watched.remove(&path)&&let Some(watch)=&self.watch{watch.borrow_mut().unwatch(token);}
            }
        }
        sessions.retain(|session|!ended.contains(&session.process));
        Ok(Some((query.get("revision").and_then(View::unsigned).ok_or_else(invalid)?,sessions,ended)))
    }
}

/// How many more passes look again at a Claude registry that did not read whole, and how long after.
const RETRIES:u8=3;const RETRY:u64=100;

/// The registry watch could not be made (said once a helper: `hooks::noted`).
static WATCH:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);

/// A registry watch the platform refuses (out of watches or descriptors) leaves the registry unwatched for now: the pass
/// goes on, and a later pass makes the watch (it was an error that ended the helper).
#[test]
fn a_registry_watch_that_cannot_be_made_is_made_later() {
    if isolation::isolated(){return}
    let helper=crate::parts::helper::Helper::fixture(false);let mut discovery=Discovery::new(&helper);
    crate::watch::REFUSED.set(true);
    let refused=(0..3).map(|_|discovery.step(true,0).map(drop)).collect::<io::Result<Vec<_>>>();
    crate::watch::REFUSED.set(false);
    refused.expect("a refused watch is not the helper's end");assert!(discovery.watch.is_none());
    discovery.step(true,0).unwrap();assert!(discovery.watch.is_some(),"a later pass makes it");
    discovery.close();
}
