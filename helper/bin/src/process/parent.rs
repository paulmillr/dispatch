//! A stdio helper retains its actual parent's kernel exit observation, even if another writer holds stdin.
use crate::reactor::{Exit,Reactor};
use std::{io,os::fd::RawFd};

pub(crate) struct Parent {pid:u32,exit:Exit,reactor:Reactor}
impl Parent {
    pub fn new()->io::Result<Self>{
        unsafe extern "C" {fn getppid()->i32;}
        // The parent relationship binds registration to this process instance, without a PID-only probe.
        let pid=unsafe{getppid()};
        if pid<=1{return Err(io::Error::new(io::ErrorKind::NotConnected,"the helper's parent exited before startup"))}
        let reactor=Reactor::new()?;let exit=reactor.child(pid as u32)?;
        if unsafe{getppid()}!=pid{return Err(io::Error::new(io::ErrorKind::NotConnected,"the helper's parent exited during startup"))}
        Ok(Self{pid:pid as u32,exit,reactor})
    }
    pub fn fd(&self)->RawFd{self.reactor.fd()}
    /// One normalized native process-exit event; this is not a decision to skip cleanup.
    pub fn exited(&self)->io::Result<Option<u32>>{
        for _ in 0.. {
            let Some(ready)=self.reactor.poll()?else{return Ok(None)};
            if self.exit.exited(ready){return Ok(Some(self.pid))}
        }
        unreachable!("poll ends with the parent's exit or an empty queue")
    }
}
