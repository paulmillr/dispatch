//! One captured native scan at a time, with physical worker completion before final release.
use crate::{parts::work::Executor,tape::Tape,value};
use std::{io,os::fd::AsRawFd};

pub(crate) struct Worker {
    tape:Tape,section:String,names:Vec<&'static str>,worker:Option<Executor<io::Result<Vec<u8>>>>,descriptor:Option<crate::io::Descriptor>,
    requested:Option<Vec<u8>>,last:Option<Vec<u8>>,made:bool,closing:bool,joined:bool,pause:Option<Pause>,
}

/// Scans started because a pane only printed (its query changed only in its panes' output versions): at most `BURST`
/// in any `PAUSE` milliseconds start at once, the next when the oldest of them is that old (a pane that prints is
/// looked at again, not on every print).
pub(crate) const PAUSE:u64=1000;
pub(crate) const BURST:usize=1;

/// A paced worker's time (the pass's), when its scans for prints started (within the last `PAUSE`), the query of its
/// last scan as `quiet` leaves it, and when a held query is due.
struct Pause {now:u64,printed:std::collections::VecDeque<u64>,quiet:Option<Vec<u8>>,due:Option<u64>}
impl Worker {
    pub fn new(tape:Tape,section:String,names:Vec<&'static str>)->Self {
        Self{tape,section,names,worker:None,descriptor:None,requested:None,last:None,made:false,closing:false,joined:false,pause:None}
    }
    /// A worker whose queries that changed only in their panes' output versions (`super::quiet`) wait for `PAUSE` after
    /// the last scan ended; any other change scans at once. The time is the pass's (`at`).
    pub fn paced(tape:Tape,section:String)->Self{Self{pause:Some(Pause{now:0,printed:Default::default(),quiet:None,due:None}),..Self::new(tape,section,Vec::new())}}
    /// The pass's time, for a paced worker.
    pub fn at(&mut self,now:u64){if let Some(pause)=&mut self.pause{pause.now=now}}
    /// When a held query scans.
    pub fn deadline(&self)->Option<u64>{self.pause.as_ref().and_then(|pause|pause.due)}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{if !self.joined{self.descriptor.clone().map(|fd|vec![(fd,false)]).unwrap_or_default()}else{Vec::new()}}
    pub fn step(&mut self,input:impl FnOnce()->Vec<u8>)->io::Result<Option<(Vec<u8>,Vec<u8>)>> {
        let names=self.names.clone();self.step_with(input,move|input,stop|super::scan(input,&names,stop))
    }
    pub fn step_with(&mut self,input:impl FnOnce()->Vec<u8>,scan:impl FnOnce(&[u8],&std::sync::atomic::AtomicBool)->io::Result<Vec<u8>>+Send+'static)->io::Result<Option<(Vec<u8>,Vec<u8>)>> {
        let mut done=None;
        if self.requested.is_some()&&let Some((args,result))=self.tape.ready(&self.section,"complete",||{
            let worker=self.worker.as_mut()?;let mut came=None;
            let result=worker.drain_with(|completion,_|came=Some(completion.value.unwrap_or_else(||Err(io::ErrorKind::Interrupted.into()))));
            if let Err(error)=result{return Some((self.requested.clone().unwrap_or_default(),Err(error)))}
            came.map(|result|(self.requested.clone().unwrap_or_default(),result))
        })? {
            if self.requested.take().as_deref()!=Some(args.as_slice()){return Err(io::ErrorKind::InvalidData.into())}
            match result {Ok(bytes)=>{if !self.closing{done=Some((args,bytes))}},Err(error) if self.closing&&error.kind()==io::ErrorKind::Interrupted=>{},Err(error)=>return Err(error)}
        }
        if !self.closing&&self.requested.is_none() {
            let input=self.tape.call(&self.section,"panes",value::null().encoded(),||Ok(input()))?;
            if let Some(pause)=&mut self.pause {
                pause.due=None;
                if self.last.as_ref()!=Some(&input) {
                    let quiet=super::quiet(&input);
                    let now=pause.now;
                    pause.printed.retain(|at|now<at.saturating_add(PAUSE));
                    if pause.quiet.as_ref()==Some(&quiet) {
                        if pause.printed.len()>=BURST {
                            pause.due=pause.printed.front().map(|at|at.saturating_add(PAUSE));
                            return Ok(done)
                        }
                        pause.printed.push_back(now);
                    }
                    pause.quiet=Some(quiet);
                }
            }
            if self.last.as_ref()!=Some(&input) {
                if self.descriptor.is_none(){
                    // A worker that cannot start now (descriptors or threads exhausted) scans on a later pass, never
                    // this helper's end (a replay's error is its recording's).
                    match self.tape.descriptor(&format!("{}/resource",self.section),"open",Vec::new(),||{let worker=Executor::new(1,1)?;let fd=worker.as_raw_fd();self.worker=Some(worker);Ok(fd)}){
                        Ok(descriptor)=>self.descriptor=Some(descriptor),
                        Err(error) if !self.tape.replaying()=>{crate::hooks::noted(&WORKER,&format!("dispatch-helper: a discovery worker did not start: {error}"));return Ok(done)}
                        Err(error)=>return Err(error),
                    }
                }
                self.last=Some(input.clone());self.requested=Some(input.clone());self.made=true;
                if !self.tape.replaying() {
                    self.worker.as_mut().unwrap().submit_cancellable(1,move|stop|scan(&input,&stop)).map_err(|_|io::ErrorKind::WouldBlock)?;
                }
            }
        }
        Ok(done)
    }
    pub fn close(&mut self){self.closing=true;if let Some(worker)=&mut self.worker{worker.close()}}
    pub fn closed(&self)->bool{self.closing}
    pub fn joined(&self)->bool{self.joined}
    pub fn resume(&mut self)->io::Result<bool> {
        if !self.closing{return Ok(true)}
        if !self.finished()?{return Ok(false)}
        let pause=self.pause.as_ref().map(|pause|Pause{now:pause.now,printed:Default::default(),quiet:None,due:None});
        *self=Self{pause,..Self::new(self.tape.clone(),self.section.clone(),self.names.clone())};Ok(true)
    }
    pub fn finished(&mut self)->io::Result<bool> {
        if !self.made{return Ok(true)}
        if !self.joined&&let Some((_,result))=self.tape.ready(&self.section,"joined",||{
            let worker=self.worker.as_mut()?;
            match worker.finish(){Ok(false)=>None,Ok(true)=>Some((Vec::new(),Ok(Vec::new()))),Err(error)=>Some((Vec::new(),Err(error)))}
        })?{self.joined=true;result?;}
        if self.joined&&let Some(descriptor)=&self.descriptor{self.tape.call(&format!("{}/resource",self.section),"close",value::signed(descriptor.id().into()).encoded(),||{self.worker.take();Ok(Vec::new())})?;self.descriptor=None;}
        Ok(self.joined)
    }
}

/// A discovery worker did not start (said once a helper: hooks::noted).
static WORKER:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
