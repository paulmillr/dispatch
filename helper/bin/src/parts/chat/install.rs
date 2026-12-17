//! Native installation on the generated Chat boundary. Workers own physical IO;
//! the reactor records admission and completion and never blocks on settings files.
use super::super::helper::Helper;
use messages::api;
use std::{collections::BTreeMap, io, path::PathBuf};
#[path = "install_harness.rs"]
mod harness;
pub(super) use harness::launched;
#[path = "install_worker.rs"]
pub(super) mod worker;

pub struct Installer {
    tape: crate::tape::Tape,
    section: String,
    home: PathBuf,
    storage: PathBuf,
    remote: bool,
    work: Option<crate::parts::work::Worker<io::Result<api::ChatSetup>>>,
    pending: BTreeMap<u64, Vec<u8>>,
    closed: bool,
    joined: bool,
    failure:Option<io::Error>,
}

impl Installer {
    pub fn new(helper: Helper) -> Self {
        let source = helper.native().borrow_mut().source();
        Self { tape: helper.tape(), section: format!("chat/{source}/install"), home: helper.home(),
            storage: helper.storage(), remote: helper.remote(), work: None, pending: BTreeMap::new(),
            closed: false,joined:false,failure:None }
    }

    pub fn start(&mut self, call: u64, params: api::ChatSetupParams, binding: Option<api::SshProcess>) -> io::Result<()> {
        if self.closed { return Err(io::ErrorKind::BrokenPipe.into()) }
        if self.pending.contains_key(&call) { return Err(io::ErrorKind::AlreadyExists.into()) }
        if params.chat.is_some() && params.terminal.is_some()
            || (params.chat.is_some() || params.terminal.is_some()) && binding.is_none()
            || !matches!(params.harness.as_str(), "claude" | "codex" | "pi" | "agy") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let args = crate::value::map(vec![("call", crate::value::unsigned(call)),
            ("params", crate::value::bytes(&params.encoded())),
            ("process", binding.as_ref().map_or_else(crate::value::null, |b| crate::value::bytes(&b.encoded()))) ]).encoded();
        if self.work.is_none() { self.work = Some(crate::parts::work::Worker::new(1,32,self.tape.clone(),format!("{}/worker",self.section))?); }
        let home = self.home.clone();
        let storage = self.storage.clone();
        let remote = self.remote;
        let tape=self.tape.clone();
        let section=format!("{}/{call}/io",self.section);
        self.work.as_mut().unwrap().submit_cancellable(call, move |cancelled| {
            worker::run(home,storage,remote,params,binding,cancelled,tape,section)
        })?;
        self.tape.call(&self.section,"start",args.clone(),||Ok(Vec::new()))?;
        self.pending.insert(call, args);
        Ok(())
    }

    pub fn step(&mut self)->io::Result<Vec<(u64,io::Result<api::ChatSetup>)>>{
        if let Some(error)=self.failure.take(){return Err(error)}
        if self.joined{return Ok(Vec::new())}
        let mut results=Vec::new();
        if let Some(work)=&mut self.work {work.drain_with(|done,_|results.push((done.id,done.value.unwrap_or_else(||Err(io::ErrorKind::Interrupted.into())))))?;}
        for (id,_) in &results {if self.pending.remove(id).is_none(){return Err(io::ErrorKind::InvalidData.into())}}
        Ok(results)
    }

    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.work.as_ref().and_then(|work|work.descriptor()).into_iter().collect()}
    pub fn cancel(&mut self,call:u64)->bool{
        if !self.pending.contains_key(&call){return false}
        if let Some(work)=&mut self.work {if let Err(error)=work.cancel(call){self.failure.get_or_insert(error);}}
        true
    }
    pub fn close(&mut self){self.closed=true;if let Some(work)=&mut self.work{if let Err(error)=work.close(){self.failure.get_or_insert(error);}}}
    pub fn finish(&mut self) -> io::Result<bool> {
        if let Some(error)=self.failure.take(){return Err(error)}
        if self.joined{return Ok(true)}
        if !self.closed { return Ok(false) }
        // A panicked worker has no logical completion; reap it before waiting on that completion.
        let joined=match self.work.as_mut().map_or(Ok(true), |work| work.finish()) {
            Ok(joined)=>joined,
            Err(error)=>{self.joined=true;return Err(error)},
        };
        if !self.pending.is_empty(){return Ok(false)}
        self.joined=joined;
        Ok(joined)
    }
}
