//! Native installation on the generated Chat boundary. Workers own physical IO;
//! the reactor records admission and completion and never blocks on settings files.
use super::super::helper::Helper;
use messages::api;
use std::{io, path::PathBuf};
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
    worker: crate::parts::work::LazyWorker<api::ChatSetup>,
}

impl Installer {
    pub fn new(helper: Helper) -> Self {
        let source = helper.native().borrow_mut().source();
        let tape = helper.tape();
        let section = format!("chat/{source}/install");
        let worker = crate::parts::work::LazyWorker::new(32, tape.clone(), section.clone());
        Self { tape, section, home: helper.home(), storage: helper.storage(), remote: helper.remote(), worker }
    }

    pub fn start(&mut self, call: u64, params: api::ChatSetupParams, binding: Option<api::SshProcess>) -> io::Result<()> {
        if self.worker.is_closed() { return Err(io::ErrorKind::BrokenPipe.into()) }
        if self.worker.contains(call) { return Err(io::ErrorKind::AlreadyExists.into()) }
        if params.chat.is_some() && params.terminal.is_some()
            || (params.chat.is_some() || params.terminal.is_some()) && binding.is_none()
            || !matches!(params.harness.as_str(), "claude" | "codex" | "pi" | "agy" | "grok") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let args = crate::value::map(vec![("call", crate::value::unsigned(call)),
            ("params", crate::value::bytes(&params.encoded())),
            ("process", binding.as_ref().map_or_else(crate::value::null, |b| crate::value::bytes(&b.encoded()))) ]).encoded();
        let (home, storage, remote, tape) = (self.home.clone(), self.storage.clone(), self.remote, self.tape.clone());
        let section = format!("{}/{call}/io", self.section);
        self.worker.submit_cancellable(call, move |cancelled| {
            worker::run(home, storage, remote, params, binding, cancelled, tape, section)
        })?;
        self.tape.call(&self.section, "start", args, || Ok(Vec::new()))?;
        Ok(())
    }

    pub fn step(&mut self) -> io::Result<Vec<(u64, io::Result<api::ChatSetup>)>> { self.worker.step() }
    pub fn descriptors(&self) -> Vec<(crate::io::Descriptor, bool)> { self.worker.descriptors() }
    pub fn cancel(&mut self, call: u64) -> bool { self.worker.cancel(call) }
    pub fn close(&mut self) { self.worker.close() }
    pub fn finish(&mut self) -> io::Result<bool> { self.worker.finish() }
}
