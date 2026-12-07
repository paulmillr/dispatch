//! Generated Mux commands enter the same pure Herdr driver and shared model as observation.
use messages::api;
use super::config::Config;
use mux::{Body,Model,herdr::{Herdr,drive::{Mutation,Plan}}};
use std::io;

/// A prepared command as a Herdr pane launch takes it (upstream launch.rs): its argv, what it removes first through `env -u`,
/// and what it sets.
pub(crate) fn launch(command:&std::process::Command)->(Vec<String>,Vec<(String,String)>) {
    let text=|value:&std::ffi::OsStr|value.to_string_lossy().into_owned();
    let mut argv=Vec::new();
    let removed:Vec<String>=command.get_envs().filter(|(_,value)|value.is_none()).map(|(name,_)|text(name)).collect();
    if !removed.is_empty(){argv.push("env".to_owned());for name in removed{argv.push("-u".to_owned());argv.push(name);}}
    argv.push(text(command.get_program()));argv.extend(command.get_args().map(text));
    (argv,command.get_envs().filter_map(|(name,value)|Some((text(name),text(value?)))).collect())
}

/// A pane created here gets the app's and the shell integration (`environment`, Native::herdr) beneath the Herdr context
/// (`config`), as every pane the helper creates in Herdr: Config::pane. An ordinary terminal (no command from the app)
/// starts `shell`, the helper's prepared login shell (`launch`), its environment over that (upstream api.rs create_shell:
/// a multiplexer without defaults of its own for new panes starts that command, whose environment carries Dispatch's
/// shell integration; Herdr has none): a program typed in it goes through the helper as in a native terminal.
pub(super) fn plan(request:&api::command::Mux,model:&Model,_adapter:&Herdr,config:&Config,environment:&[(String,String)],shell:Option<&(Vec<String>,Vec<(String,String)>)>)->io::Result<Plan> {
    use api::command::Mux as C;
    let active=|mut id|->io::Result<u16>{
        for _ in 0..4 {id=match model.node(id).map(|n|&n.body){
            Some(Body::Backend(b))=>b.active,Some(Body::Session(s))=>s.active,Some(Body::Window(w))=>w.active,Some(Body::Pane(_))=>return Ok(id),_=>None,
        }.ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"The Herdr target has no active pane."))?;}
        Err(io::Error::new(io::ErrorKind::InvalidData,"Invalid Herdr ancestry."))
    };
    let unsupported=|message|io::Error::new(io::ErrorKind::Unsupported,message);
    Ok(match request {
        C::Create(p)=>{
            if p.wait{return Err(unsupported("Herdr cannot defer an external command until pty.open; wait is supported by native terminals only."))}
            if p.detached||p.login==Some(true){return Err(unsupported("A login or private native terminal cannot be created on an external Herdr server."))}
            let axis=p.axis.map(|a|if a==api::MuxAxis::COLUMNS{mux::Axis::Columns}else{mux::Axis::Rows}).unwrap_or_else(||{
                active(p.parent).ok().and_then(|id|model.node(id)).and_then(|n|if let Body::Pane(p)=&n.body{Some(if p.cols>p.rows{mux::Axis::Columns}else{mux::Axis::Rows})}else{None}).unwrap_or(mux::Axis::Columns)
            });
            let cwd=p.directory.as_ref().map(|path|String::from_utf8(path.clone()).map_err(|_|io::Error::new(io::ErrorKind::InvalidInput,"The Herdr directory is not UTF-8."))).transpose()?;
            let mut env=config.pane(environment);
            let command=match &p.command {
                Some(command)=>Some(vec!["/bin/sh".into(),"-lc".into(),command.clone()]),
                None=>shell.map(|(argv,set)|{env.extend(set.iter().cloned());argv.clone()}),
            };
            Plan::Create{parent:p.parent,axis,cwd,command,env}
        },
        C::Rename(p)=>Plan::Rename{node:p.node,name:p.name.clone()},
        C::Kill(p)=>Plan::Kill(p.node),
        C::Focus(p)=>Plan::Focus(p.pane.ok_or_else(||unsupported("Herdr has no operation that clears server focus."))?),
        C::Move(p)=>Plan::Move{node:p.node,parent:p.parent,before:p.before,name:p.name.clone(),axis:mux::Axis::Columns},
        C::Zoom(p)=>Plan::Zoom{pane:active(p.pane.unwrap_or(p.window))?,enabled:p.pane.is_some()},
        C::ResizeSplit(p)=>Plan::Ratio{window:p.window,divider:p.divider,ratio:p.ratio},
        C::Command(_)=>return Err(unsupported("unsupported: herdr has no server commands")),
        _=>return Err(unsupported("This Mux request is not a Herdr topology mutation.")),
    })
}

pub(super) fn outcome(result:Mutation)->Vec<u8> {match result {Mutation::Done=>Vec::new(),Mutation::Created{node,pane}=>api::MuxCreated{node,pane}.encoded()}}

// Prompt-close observes the daemon before and after inspecting its exact native shell owners, once the commands asked
// before it on that server ended (Source::earlier): a close asked after a move sees the move done.
enum Phase { Queued, Before, Process(usize), Pane(usize,crate::process::Snapshot), Idle(usize,u64,crate::process::Snapshot), After }
#[derive(Clone,PartialEq,Eq,PartialOrd,Ord)]
struct Member {pane:String,terminal:String,tab:String,workspace:String}
pub(super) struct Inspection {pub backend:u16,pub params:api::MuxDismissParams,kind:&'static str,key:String,members:Vec<Member>,phase:Phase,idle:bool}
impl Inspection {
    pub fn new(backend:u16,params:api::MuxDismissParams,model:&Model,source:&mut super::source::Source,call:u64)->Result<Self,String>{
        use mux::Adapter;
        let kind=match model.node(params.node).map(|n|&n.body){Some(Body::Backend(_))=>"backend",Some(Body::Session(_))=>"workspace",Some(Body::Window(_))=>"tab",Some(Body::Pane(_))=>"terminal",_=>return Err("The Herdr target is no longer available.".into())};
        let key=if kind=="backend"{String::new()}else{source.adapter().key(params.node).ok_or("The Herdr target has no native identity.")?.into()};
        let mut inspection=Self{backend,params,kind,key,members:Vec::new(),phase:Phase::Queued,idle:true};inspection.start(source,call)?;Ok(inspection)
    }
    fn start(&mut self,source:&mut super::source::Source,call:u64)->Result<(),String>{
        if !source.earlier(call){source.query(call,"session.snapshot",&[]).map_err(|e|e.to_string())?;self.phase=Phase::Before;}Ok(())
    }
    fn members(&self,bytes:&[u8])->Result<Vec<Member>,String>{
        use mux::json::{self,Value,Kind};
        let parsed=json::parse(bytes).map_err(|_|"Invalid Herdr close snapshot.")?;
        let result=parsed.root().get("result").ok_or("Missing Herdr close snapshot.")?;
        if result.get("type").and_then(Value::str)!=Some("session_snapshot"){return Err("Invalid Herdr close snapshot type.".into())}
        let snapshot=result.get("snapshot").ok_or("Missing Herdr close snapshot.")?;
        for field in ["workspaces","tabs","panes","layouts"]{if snapshot.get(field).is_none_or(|v|v.kind()!=Kind::Array){return Err("Incomplete Herdr close snapshot.".into())}}
        let text=|row:Value,key|row.get(key).and_then(Value::str).map(str::to_owned).ok_or_else(||"Missing Herdr close identity.".to_owned());
        let mut members=Vec::new();
        for pane in snapshot.get("panes").expect("validated panes").array(){
            let member=Member{pane:text(pane,"pane_id")?,terminal:text(pane,"terminal_id")?,tab:text(pane,"tab_id")?,workspace:text(pane,"workspace_id")?};
            if match self.kind{"backend"=>true,"workspace"=>member.workspace==self.key,"tab"=>member.tab==self.key,_=>member.terminal==self.key}{members.push(member)}
        }
        members.sort();if members.iter().map(|p|&p.terminal).collect::<std::collections::BTreeSet<_>>().len()!=members.len(){return Err("Duplicate Herdr close identity.".into())}Ok(members)
    }
    fn process(&mut self,index:usize,source:&mut super::source::Source,call:u64)->Result<(),String>{
        let mut params=b"\"pane_id\":".to_vec();mux::json::string(&mut params,self.members[index].pane.as_bytes());
        source.query(call,"pane.process_info",&params).map_err(|e|e.to_string())?;self.phase=Phase::Process(index);Ok(())
    }
    pub fn step(&mut self,source:&mut super::source::Source,worker:&mut crate::process::idle::Worker,call:u64)->Result<Option<bool>,String>{
        use mux::json::{self,Value};
        if let Phase::Queued=self.phase{self.start(source,call)?;return Ok(None)}
        if let Phase::Idle(index,token,ref owner)=self.phase {
            let Some(result)=worker.take(token)else{return Ok(None)};let(sample,idle)=result.map_err(|e|e.to_string())?;
            self.idle&=idle&&sample.process==owner.process;
            if index+1<self.members.len(){self.process(index+1,source,call)?;}else{source.query(call,"session.snapshot",&[]).map_err(|e|e.to_string())?;self.phase=Phase::After;}
            return Ok(None)
        }
        let Some(bytes)=source.queried(call)else{return Ok(None)};let bytes=bytes?;
        match &self.phase {
            Phase::Before=>{self.members=self.members(&bytes)?;if self.members.is_empty(){return Ok(Some(false))}self.process(0,source,call)?;},
            Phase::After=>{
                use mux::Adapter;
                let same=self.kind=="backend"||source.adapter().key(self.params.node)==Some(self.key.as_str());
                return Ok(Some(same&&self.idle&&self.members==self.members(&bytes)?))
            },
            Phase::Process(index)=>{
                let index=*index;let parsed=json::parse(&bytes).map_err(|_|"Invalid Herdr process reply.")?;
                let result=parsed.root().get("result").ok_or("Missing Herdr process reply.")?;
                if result.get("type").and_then(Value::str)!=Some("pane_process_info"){return Err("Invalid Herdr process reply type.".into())}
                let row=result.get("process_info").ok_or("Missing Herdr process identity.")?;
                if row.get("pane_id").and_then(Value::str)!=Some(self.members[index].pane.as_str()){return Err("The Herdr process target changed.".into())}
                let pid=row.get("shell_pid").and_then(Value::u64).and_then(|v|v.try_into().ok()).ok_or("Missing Herdr shell identity.")?;
                let owner=source.identity(pid,&format!("dismiss/{call}")).map_err(|e|e.to_string())?;
                let mut params=b"\"pane_id\":".to_vec();json::string(&mut params,self.members[index].pane.as_bytes());
                source.query(call,"pane.get",&params).map_err(|e|e.to_string())?;self.phase=Phase::Pane(index,owner);
            },
            Phase::Pane(index,owner)=>{
                let parsed=json::parse(&bytes).map_err(|_|"Invalid Herdr pane reply.")?;
                let terminal=parsed.root().get("result").and_then(|v|v.get("pane")).and_then(|v|v.get("terminal_id")).and_then(Value::str);
                if terminal!=Some(self.members[*index].terminal.as_str()){return Err("The Herdr terminal changed during close inspection.".into())}
                let token=worker.id();worker.submit(token,owner.process.clone()).map_err(|e|e.to_string())?;self.phase=Phase::Idle(*index,token,owner.clone());
            },Phase::Queued|Phase::Idle(..)=>unreachable!(),
        }Ok(None)
    }
}

#[cfg(test)]
#[path="command.test.rs"]
mod tests;
