//! Foreground Herdr clients are endpoint candidates only after the shared physical identity checks.
use crate::{process::discovery::{self,worker::Worker},tape::Tape};
use messages::api;
use std::{io,path::{Path,PathBuf}};
use super::config::{Config,NAMES};

#[derive(Clone)]
pub(super) struct Client {
    pub pane:u16,pub owner:api::SshProcess,pub process:api::SshProcess,
    pub config:Config,pub chain:Vec<crate::process::Snapshot>,
}
pub(super) struct Discovery {worker:Worker,home:PathBuf}
fn name(name:&str)->bool{name=="herdr"||name.starts_with("herdr-")}

/// Local interactive invocations are observed; management and remote commands stay native.
pub(super) fn session(args:&[String])->Option<Option<String>> {
    if let [command,attach,name]=args
        &&command=="session"&&attach=="attach" {
        return (!["help","--help","-h"].contains(&name.as_str())).then(||Some(name.clone()));
    }
    let mut session=None;let mut remaining=Vec::new();let mut args=args.iter();
    loop {
        let Some(argument)=args.next()else{break};
        if argument=="--"{remaining.push(argument.as_str());remaining.extend(args.map(String::as_str));break}
        if argument=="--session" {
            let value=args.next()?;session=Some(value.clone());
        }else if let Some(value)=argument.strip_prefix("--session="){session=Some(value.into())}
        else{remaining.push(argument.as_str())}
    }
    if remaining.iter().any(|s|*s=="--remote"||s.starts_with("--remote=")){return None}
    (remaining.is_empty()||remaining.first()==Some(&"client")).then_some(session)
}

impl Discovery {
    pub fn new(tape:Tape,home:PathBuf)->Self {
        Self{worker:Worker::new(tape,"native/herdr/discovery".into(),NAMES.to_vec()),home}
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.worker.descriptors()}
    pub fn close(&mut self){self.worker.close()}
    pub fn finished(&mut self)->io::Result<bool>{self.worker.finished()}
    pub fn step(&mut self,native:&crate::native::Native)->io::Result<Option<Vec<Client>>> {
        let Some((input,bytes))=self.worker.step(||discovery::panes(native,|p|name(&p.name)))?else{return Ok(None)};
        let identify=|process:&api::SshProcess|Path::new(&process.executable).file_name().and_then(|n|n.to_str()).is_some_and(name);
        let facts=discovery::found(&bytes,&input,NAMES,identify,|args|args.first().is_some()&&session(&args[1..]).is_some())?;
        let mut clients=Vec::new();
        for fact in facts {
            if fact.environment.get("HERDR_ENV").is_some_and(|v|v=="1"){continue}
            let Some(explicit)=session(&fact.arguments[1..])else{continue};
            let Ok(config)=Config::new(PathBuf::from(&fact.process.executable),fact.directory,fact.environment,&self.home,explicit)else{continue};
            clients.push(Client{pane:fact.pane,owner:fact.owner,process:fact.process,config,chain:fact.chain});
        }
        Ok(Some(clients))
    }
}
