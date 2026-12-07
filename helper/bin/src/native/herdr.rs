//! Native Herdr availability, foreground ownership and physical transport.
//! The controller is not registered as a mux backend until its command and snapshot lifecycle is complete.
pub(super) mod availability;
mod discovery;
mod endpoint;
mod transport;
mod source;
mod command;
mod control;
mod config;
mod startup;
mod opening;
mod release;
mod controller;
pub(crate) use controller::Controller as Herdr;
pub(crate) use command::launch;

/// Input intent stays typed until the authenticated native API encodes it.
pub(crate) enum Input<'a> { Paste(&'a str), Key(term::Key) }

/// Authenticate/register the server before releasing its native frontend; rendering remains the frontend's.
pub(crate) fn prepare(program:&std::path::Path,args:&[String],signals:&std::os::fd::OwnedFd)->std::io::Result<()> {
    use std::{io,os::fd::AsRawFd,time::Instant};
    use crate::launch::report;
    let Some(explicit)=discovery::session(args)else{return Ok(())};
    let tape=crate::tape::Tape::default();let startup=crate::native::Startup::new(tape.clone());
    let context=startup.context().map_err(|e|report("Herdr launch context",e))?;let home=context.home.as_ref().ok_or(io::ErrorKind::NotFound)?;
    let config=config::Config::inherited(program.into(),context.cwd.clone(),home,&tape,"native/herdr",explicit).map_err(|e|report("Herdr launch configuration",e))?;
    let storage=crate::parts::storage().map_err(|e|report("Herdr launch storage",e))?;
    // A typed launch's shell has the app's and the shell integration in its own environment: what Native::herdr gives a
    // helper's own Herdr shells, read here from that shell's (the Herdr context strips every DISPATCH_ name).
    let env=|name:&str|std::env::var_os(name);
    let shells=crate::native::startup::INTEGRATION.iter().filter_map(|name|Some((name.to_string(),std::env::var(name).ok()?))).chain(crate::startup::reentry(&env,home)).collect();
    let mut opening=opening::Opening::new(config.clone(),storage.clone(),tape.clone(),"native/herdr/prepare/open".into(),0,None,shells).map_err(|e|report("Herdr startup admission",e))?;
    let mut registration=None;let mut outcome=None;let started=Instant::now();
    loop {
        let now=started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
        let closing=outcome.is_some();
        if let Some(result)=opening.step(now).map_err(|e|report("Herdr startup progress",e))?&&outcome.is_none(){
            match result{
                Ok(endpoint)=>{let uid=crate::process::observed::Observed::new(tape.clone(),"native/herdr/prepare".into()).uid().map_err(|e|report("Herdr registration owner",e))?;
                    registration=Some(startup::Registration::save(storage.clone(),config.clone(),endpoint,uid,tape.clone(),"native/herdr/prepare/registration".into()).map_err(|e|report("Herdr registration start",e))?);},
                Err(error)=>outcome=Some(Err(report("Could not start the remote herdr server",error))),
            }
        }
        if let Some(job)=&mut registration&&let Some(result)=job.step().map_err(|e|report("Herdr registration progress",e))?&&outcome.is_none(){
            outcome=Some(result.map(|_|()).map_err(|error|report("Could not register the remote herdr server",error)));
        }
        if outcome.is_some(){opening.close().map_err(|e|report("Herdr startup close",e))?;if let Some(job)=&mut registration{job.close();}}
        if outcome.is_some()&&opening.finished()&&registration.as_ref().is_none_or(startup::Registration::finished){return outcome.expect("finished Herdr preparation")}
        // A newly requested close must drain its owned work before sleeping on its descriptor set.
        if outcome.is_some()&&!closing{continue}
        let mut fds=opening.descriptors().into_iter().chain(registration.iter().flat_map(startup::Registration::descriptors)).map(|(fd,write)|fd.host().map(|fd|(fd,write))).collect::<io::Result<Vec<_>>>()?;
        if outcome.is_none(){fds.push((signals.as_raw_fd(),false));}
        let ready=crate::io::wait(&fds,opening.deadline().map(|at|at.saturating_sub(now)));
        // Keep the caught signal queued: launch::run returns its original status without executing a frontend.
        if outcome.is_none()&&ready.last().is_some_and(|r|r.0){outcome=Some(Ok(()));opening.close().map_err(|e|report("Herdr startup close",e))?;if let Some(job)=&mut registration{job.close();}}
    }
}
