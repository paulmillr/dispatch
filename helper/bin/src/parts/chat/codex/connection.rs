//! Native Codex RPC over a verified borrowed socket or a separately owned stdio child.
use super::{APPROVAL,endpoint::Endpoint,native,side,rpc::{self,Incoming},websocket::{self,WebSocket}};
use crate::channel::{Channel,Event as Io};
use super::super::json;
use crate::{chat::{Binding,Event},tape::Tape,value};
use ::json::Json;
use messages::api::{ChatValue,Outcome};
use std::{path::PathBuf,process::Command,os::{fd::AsRawFd,unix::ffi::OsStringExt},collections::{BTreeMap,BTreeSet,VecDeque},io::{self,Read},sync::{Arc,RwLock}};

use super::side::{ENVIRONMENT,FEATURES};
struct Spawn {channel:Channel,process:messages::api::SshProcess,directory:PathBuf,scratch:Option<PathBuf>,declared:Vec<String>}
enum Job {Spawn(io::Result<Spawn>),Environment(io::Result<bool>),Clean(io::Result<()>)}
struct Opening {
    parent:Binding,storage:PathBuf,readonly:bool,tape:Tape,section:String,access:Arc<RwLock<()>>,
    worker:Option<crate::parts::work::Executor<Job>>,descriptor:Option<crate::io::Descriptor>,pending:bool,cleaning:bool,cleaned:bool,joined:bool,scratch:Option<PathBuf>,failure:Option<io::Error>,
    side:bool,names:Vec<String>,declared:Vec<String>,directory:Option<PathBuf>,preparing:bool,restarting:bool,generation:u64,next:u64,
}
struct Side {call:Option<u64>,close:Option<u64>,parent:String,question:String,readonly:bool,held:Vec<Event>,open:Opening,configuration:Option<Json>,pinned:Option<side::Pinned>,failure:Option<String>}
enum Role {Borrowed,Side(Side),Catalog(Opening)}
impl Role {
    fn side(&self)->Option<&Side>{if let Self::Side(side)=self{Some(side)}else{None}}
    fn side_mut(&mut self)->Option<&mut Side>{if let Self::Side(side)=self{Some(side)}else{None}}
    fn opening(&self)->Option<&Opening>{match self{Self::Borrowed=>None,Self::Side(side)=>Some(&side.open),Self::Catalog(open)=>Some(open)}}
    fn opening_mut(&mut self)->Option<&mut Opening>{match self{Self::Borrowed=>None,Self::Side(side)=>Some(&mut side.open),Self::Catalog(open)=>Some(open)}}
}
fn spawn(parent:&Binding,storage:&std::path::Path,readonly:bool,is_side:bool,names:&[String],working_directory:Option<PathBuf>,tape:&Tape,section:&str,access:&RwLock<()>)->io::Result<Spawn>{
    use std::os::unix::ffi::OsStrExt;
    let _access=access.read().map_err(|_|io::ErrorKind::Other)?;
    let bytes=tape.call(section,"directory",parent.process.encoded(),||{
        match crate::process::directory(&parent.process){
            Ok(path)=>Ok(value::bytes(path.as_os_str().as_bytes()).encoded()),
            Err(error)if error.kind()==io::ErrorKind::NotFound=>{
                if crate::process::snapshot(parent.process.pid)?.process!=parent.process{return Err(error)}
                Ok(value::bytes(&[]).encoded())
            },Err(error)=>Err(error),
        }
    })?;
    let bytes=value::read(&bytes)?;let directory=value::view(&bytes).bytes().ok_or(io::ErrorKind::InvalidData)?;
    let mut scratch=None;
    let directory=if let Some(directory)=working_directory{directory}else if directory.is_empty(){
        let bytes=tape.call(section,"scratch",value::bytes(storage.as_os_str().as_bytes()).encoded(),||{
            let mut nonce=[0u8;16];std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
            let name=nonce.iter().map(|byte|format!("{byte:02x}")).collect::<String>();
            let parent=crate::parts::chat::write::native::private(storage)?;
            crate::parts::chat::write::native::mkdir(&parent,std::ffi::OsStr::new(&name),0o700)?;
            Ok(value::bytes(storage.join(name).as_os_str().as_bytes()).encoded())
        })?;
        let path=PathBuf::from(std::ffi::OsString::from_vec(value::view(&value::read(&bytes)?).bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec()));scratch=Some(path.clone());path
    }else{PathBuf::from(std::ffi::OsString::from_vec(directory.into()))};
    let result=(||{
        let mut command=Command::new(&parent.process.executable);command.args(["app-server","--stdio"]).current_dir(&directory);
        let observed=crate::process::observed::Observed::new(tape.clone(),section.into());
        let mut inherit:Vec<_>=ENVIRONMENT.iter().copied().collect();
        let overrides=side::overrides(&observed.arguments(&parent.process)?);
        if is_side&&overrides.profile{return Err(io::Error::other("profile: Side conversations are unavailable for a Codex started with --profile: its side agent could not load that profile, so it could run on another provider. Start Codex with -c key=value overrides instead."))}
        command.args(overrides.arguments);
        let bytes=tape.call(section,"declared",parent.process.encoded(),||{
            let values=crate::process::variables(&parent.process,&[side::DECLARED])?;
            let names=values.get(side::DECLARED).map(|value|side::declared(value)).unwrap_or_default();
            Ok(value::list(names.iter().map(|name|value::text(name)).collect()).encoded())
        })?;
        let declared=value::view(&value::read(&bytes)?).array().ok_or(io::ErrorKind::InvalidData)?.map(|name|name.string().map(str::to_owned).ok_or(io::ErrorKind::InvalidData.into())).collect::<io::Result<_>>()?;
        inherit.extend(side::SIDE_ENVIRONMENT);inherit.extend(names.iter().map(String::as_str));
        if readonly{assert!(is_side,"only a side disables terminal tools");for feature in FEATURES{command.args(["--disable",feature]);}}
        let channel=Channel::inherit_selected(command,parent.process.clone(),&inherit,tape.clone(),format!("{section}/channel"),|mut environment|{environment.remove(side::DECLARED);Ok(environment)})?;
        let process=observed.sample(channel.pid.ok_or(io::ErrorKind::InvalidData)?)?;
        if process.uid!=observed.uid()?||process.process.executable!=parent.process.executable{return Err(io::ErrorKind::PermissionDenied.into())}
        Ok(Spawn{channel,process:process.process,directory,scratch:scratch.clone(),declared})
    })();
    if result.is_err()&&let Some(path)=scratch{tape.call(section,"remove",value::bytes(path.as_os_str().as_bytes()).encoded(),||{std::fs::remove_dir(path)?;Ok(Vec::new())})?;}result
}
impl Opening {
    fn new(parent:Binding,storage:PathBuf,readonly:bool,side:bool,tape:Tape,section:String,access:Arc<RwLock<()>>)->io::Result<Self>{
        let mut worker=None;
        tape.call(&section,"open",Vec::new(),||{
            let mut jobs=crate::parts::work::Executor::new(1,1)?;
            let (parent,storage,tape,section,access)=(parent.clone(),storage.clone(),tape.clone(),section.clone(),access.clone());
            jobs.submit(1,move||Job::Spawn(spawn(&parent,&storage,readonly,side,&[],None,&tape,&format!("{section}/spawn"),&access))).map_err(|_|io::ErrorKind::WouldBlock)?;
            worker=Some(jobs);Ok(Vec::new())
        })?;
        let descriptor=Some(tape.descriptor(&format!("{section}/resource"),"open",Vec::new(),||Ok(worker.as_ref().ok_or(io::ErrorKind::InvalidData)?.as_raw_fd()))?);
        Ok(Self{parent,storage,readonly,tape,section,access,worker,descriptor,pending:true,cleaning:false,cleaned:false,joined:false,scratch:None,failure:None,side,names:Vec::new(),declared:Vec::new(),directory:None,preparing:false,restarting:false,generation:0,next:2})
    }
    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.descriptor.iter().cloned().map(|fd|(fd,false)).collect()}
    fn step(&mut self)->io::Result<Option<Spawn>>{
        if !self.pending{return Ok(None)}let mut live=None;
        let Some((_,answer))=self.tape.ready(&self.section,"complete",||{
            let worker=self.worker.as_mut()?;let mut came=None;
            if let Err(error)=worker.drain_with(|row,_|if let Some(Job::Spawn(result))=row.value{came=Some(result.as_ref().map(|_|Vec::new()).map_err(|e|io::Error::new(e.kind(),e.to_string())));live=Some(result)}){return Some((Vec::new(),Err(error)))}
            if came.is_none()&&worker.failed(){worker.close();return Some((Vec::new(),Err(io::Error::new(io::ErrorKind::BrokenPipe,"The side spawn worker ended without a completion."))))}
            came.map(|result|(Vec::new(),result))
        })?else{return Ok(None)};
        self.pending=false;
        let section=if self.generation==0{format!("{}/spawn",self.section)}else{format!("{}/spawn.{}",self.section,self.generation)};
        let result=if self.tape.replaying(){spawn(&self.parent,&self.storage,self.readonly,self.side,&self.names,self.directory.clone(),&self.tape,&section,&self.access)}else{live.unwrap_or_else(||Err(answer.as_ref().err().map_or_else(||io::ErrorKind::InvalidData.into(),|error|io::Error::new(error.kind(),error.to_string()))))};
        answer?;let value=result?;if value.scratch.is_some(){self.scratch=value.scratch.clone();}self.directory=Some(value.directory.clone());self.declared=value.declared.clone();Ok(Some(value))
    }
    fn credentials(&mut self,names:Vec<String>)->io::Result<()> {
        assert!(!self.pending&&!self.preparing,"one owned launch job at a time");
        let params=value::map(vec![("process",value::bytes(&self.parent.process.encoded())),("names",value::list(names.iter().map(|name|value::text(name)).collect()))]).encoded();
        let job=self.next;self.next=self.next.checked_add(1).expect("owned launch job exhausted");
        self.tape.call(&self.section,"credentials",params,||{
            let (parent,names)=(self.parent.process.clone(),names.clone());
            self.worker.as_mut().ok_or(io::ErrorKind::NotConnected)?.submit(job,move||Job::Environment((||{
                Ok(!crate::process::variables(&parent,&names.iter().map(String::as_str).collect::<Vec<_>>())?.is_empty())
            })())).map_err(|_|io::ErrorKind::WouldBlock)?;Ok(Vec::new())
        })?;
        self.names.extend(names);self.preparing=true;Ok(())
    }
    fn prepared(&mut self)->io::Result<Option<bool>> {
        if !self.preparing{return Ok(None)}
        let Some((_,result))=self.tape.ready(&self.section,"credentials-ready",||{
            let mut came=None;
            let worker=self.worker.as_mut()?;
            if let Err(error)=worker.drain_with(|row,_|if let Some(Job::Environment(result))=row.value{came=Some(result.map(|present|value::boolean(present).encoded()))}){return Some((Vec::new(),Err(error)))}
            if came.is_none()&&worker.failed(){worker.close();return Some((Vec::new(),Err(io::Error::new(io::ErrorKind::BrokenPipe,"The credential worker ended without a completion."))))}
            came.map(|result|(Vec::new(),result))
        })?else{return Ok(None)};
        self.preparing=false;let bytes=result?;let owned=value::read(&bytes)?;
        Ok(Some(value::view(&owned).boolean().ok_or(io::ErrorKind::InvalidData)?))
    }
    fn restart(&mut self)->io::Result<()> {
        assert!(!self.pending&&!self.preparing,"the old owned launch finished preparing");
        self.generation=self.generation.checked_add(1).expect("owned launch generation exhausted");
        let job=self.next;self.next=self.next.checked_add(1).expect("owned launch job exhausted");
        self.tape.call(&self.section,"restart",value::unsigned(self.generation).encoded(),||{
            let (parent,storage,readonly,is_side,names,directory,tape,section,access)=(self.parent.clone(),self.storage.clone(),self.readonly,self.side,self.names.clone(),self.directory.clone(),self.tape.clone(),format!("{}/spawn.{}",self.section,self.generation),self.access.clone());
            self.worker.as_mut().ok_or(io::ErrorKind::NotConnected)?.submit(job,move||Job::Spawn(spawn(&parent,&storage,readonly,is_side,&names,directory,&tape,&section,&access))).map_err(|_|io::ErrorKind::WouldBlock)?;Ok(Vec::new())
        })?;
        self.pending=true;Ok(())
    }
    fn finish(&mut self)->io::Result<bool>{
        if self.preparing&&self.prepared()?.is_none(){return Ok(false)}
        if self.pending{return Ok(false)}
        if !self.cleaning{
            let path=self.scratch.clone();
            let job=self.next;self.next=self.next.checked_add(1).expect("owned launch job exhausted");
            self.tape.call(&self.section,"cleanup",Vec::new(),||{
                if path.is_none(){if let Some(worker)=&mut self.worker{worker.close()}return Ok(Vec::new())}
                let tape=self.tape.clone();let section=self.section.clone();
                self.worker.as_mut().ok_or(io::ErrorKind::InvalidData)?.submit(job,move||Job::Clean((||{
                    if let Some(path)=path{tape.call(&format!("{section}/cleanup"),"remove",value::bytes(path.as_os_str().as_encoded_bytes()).encoded(),||{std::fs::remove_dir(path)?;Ok(Vec::new())})?;}Ok(())
                })())).map_err(|_|io::ErrorKind::WouldBlock)?;Ok(Vec::new())
            })?;self.cleaning=true;self.cleaned=self.scratch.is_none();
        }
        if !self.cleaned&&let Some((_,result))=self.tape.ready(&self.section,"cleaned",||{
            let mut came=None;if let Err(error)=self.worker.as_mut()?.drain_with(|row,_|if let Some(Job::Clean(result))=row.value{came=Some(result.map(|_|Vec::new()))}){return Some((Vec::new(),Err(error)))}came.map(|result|(Vec::new(),result))
        })?{
            self.cleaned=true;
            if self.tape.replaying()&&let Some(path)=&self.scratch{self.tape.call(&format!("{}/cleanup",self.section),"remove",value::bytes(path.as_os_str().as_encoded_bytes()).encoded(),||unreachable!())?;}
            if let Some(worker)=&mut self.worker{worker.close()}if let Err(error)=result{self.failure=Some(error);}
        }
        if !self.joined&&let Some((_,result))=self.tape.ready(&self.section,"joined",||match self.worker.as_mut()?.finish(){Ok(false)=>None,Ok(true)=>Some((Vec::new(),Ok(Vec::new()))),Err(e)=>Some((Vec::new(),Err(e)))})?{self.joined=true;if let Err(error)=result{if self.failure.is_none(){self.failure=Some(error)}}}
        if self.joined&&let Some(descriptor)=&self.descriptor{self.tape.call(&format!("{}/resource",self.section),"close",value::signed(descriptor.id().into()).encoded(),||{self.worker.take();Ok(Vec::new())})?;self.descriptor=None;}
        if self.joined&&let Some(error)=self.failure.take(){return Err(error)}Ok(self.joined)
    }
}

enum QueueAction {Add(messages::api::ChatMode),Edit(String),Order(Vec<String>),Start(String),Take(native::queue::Row,String),Steered}
/// What `Connection::tell` asks of the main conversation.
#[derive(Clone)]
pub(super) enum Direct {Message{text:String,attachments:Vec<messages::api::ChatAttachment>,steer:bool},Stop}
/// The request went and its answer never came: Codex may have taken it.
fn unanswered(call:u64)->Event{Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatSent{written:false,uncertain:true,reason:Some("Codex did not answer. Check whether the message arrived before sending it again.".into())}.encoded())}}
enum Effect {QueueList(native::queue::Pages,u64),QueueChange(u64,QueueAction),Configuration,CatalogConfiguration,Parent,Fork,Send,Initialize,Loaded,Candidate(VecDeque<String>,Vec<Json>,Option<String>),Switch(String,String),Resume,Read,Get(u64),Limits(u64),User(u64,bool),Direct(u64,Direct),Model(u64,String,String),Catalog(Vec<native::Model>,Option<String>)}
pub struct Connection {
    pub binding:Binding,
    pub value:ChatValue,
    endpoint:Option<Endpoint>,
    pub(super) peer:Option<messages::api::SshProcess>,
    /// The peer is the private server of this TUI's typed launch (Endpoint::private).
    private:bool,
    /// Messages and Stops Codex refused (`tell`), to be typed.
    pub(super) refused:Vec<(u64,Direct)>,
    /// Models and efforts Codex refused for the main conversation (`model`), to be chosen in its menu.
    pub(super) unset:Vec<(u64,String,String)>,
    /// The conversation's own service tier, when it has one (`tier`), and messages waiting for the model list to say what
    /// the model's is.
    speed:Option<String>,
    untold:VecDeque<(u64,Direct)>,
    channel:Option<Channel>,
    socket:Option<WebSocket>,
    lines:json::Lines,
    role:Role,
    tape:Tape,
    section:String,
    rpc:rpc::Rpc,
    effects:BTreeMap<u64,(Option<String>,Effect)>,
    serial:u64,
    sent:u64,
    questions:native::Questions,
    answers:BTreeMap<u64,(u64,String,bool)>,
    pub ready:bool,
    pub(super) closed:bool,
    until:Option<u64>,
    /// A confirmed /model switch and until when it outranks the stored thread (`selected`).
    held:Option<(String,Option<String>,u64)>,
    snapshot:Option<Json>,
    /// A predecessor connection's attention, kept visible until a replacement resumes the thread.
    inherited_attention:Option<String>,
    live:super::records::Live,
    waiting:VecDeque<u64>,
    pub(super) catalog:Option<Result<Vec<native::Model>,String>>,
    catalog_pending:bool,
    initialized:bool,
    subscribed:bool,
    main:bool,
    pub(super) confirmed:Option<String>,
    statuses:BTreeMap<String,String>,
    checked:BTreeSet<String>,
    queue:native::queue::Queue,
    queue_pending:bool,
    queue_error:Option<String>,
    pub(super) queue_allowed:bool,
    /// When the TUI started (seconds since the epoch), read once for a shared server (`shown`).
    started:Option<f64>,
    /// A thread started on a shared server while an identification was asking: ask again once it answers.
    again:bool,
}

fn entropy<const N:usize>(tape:&Tape,section:&str)->io::Result<[u8;N]>{
    let bytes=tape.call(section,"entropy",value::unsigned(N as u64).encoded(),||{
        let mut bytes=[0;N];std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;Ok(value::bytes(&bytes).encoded())
    })?;
    let bytes=value::read(&bytes)?;value::view(&bytes).bytes().and_then(|v|v.try_into().ok()).ok_or_else(||io::ErrorKind::InvalidData.into())
}
fn object(fields:Vec<(&str,Json)>)->Json {Json::Object(fields.into_iter().map(|(k,v)|(k.into(),v)).collect())}
fn text(value:&str)->Json {Json::Text(value.into())}
/// Codex's answer for `thread` before its rollout holds anything: no rollout file yet, or the one it just created still
/// empty (0.164.0: "failed to read thread: ... failed to read session metadata <path>: rollout at <path> is empty").
fn unpersisted(message:&str,thread:&str)->bool {
    message.strip_prefix("no rollout found for thread id ")==Some(thread)
        ||message.strip_suffix(" is empty").and_then(|m|m.rsplit_once("rollout at ")).is_some_and(|(_,path)|path.ends_with(&format!("-{thread}.jsonl")))
}

/// Upstream Codex::commands (harnesses/codex harness.rs): Codex's terminal commands, whatever the binding.
pub fn commands()->Vec<String>{
    ["/btw","/side","/fast","/compact","/rename","/init","/review","/stop","/copy","/model","/plan","/goal","/clear","/new","/status","/terminal","/hooks","/permissions","/resume","/exit","/quit"].into_iter().map(str::to_owned).collect()
}

/// A snapshot's item still running, so later deltas extend it: `status` "inProgress", or, for Codex 0.178's
/// messages, which carry no `status`, a null `completedAtMs`.
fn running(item:&Json)->bool{
    match item.get("status").and_then(Json::text){Some(status)=>status=="inProgress",None=>matches!(item.get("completedAtMs"),Some(Json::Null))}
}

impl Connection {
    pub fn bind(binding:Binding,value:ChatValue,tape:Tape,access:Arc<RwLock<()>>,now:u64)->io::Result<Self>{
        let section=format!("chat/codex/{}",binding.chat);
        let endpoint=Endpoint::discover(&binding.process,binding.transcript.as_deref(),&tape,&section,&access)?;
        let nonce=entropy(&tape,&section)?;
        let channel=Channel::connect(endpoint.address.clone(),tape.clone(),format!("{section}/channel"))?;
        let main=binding.session.is_none();
        Ok(Self{endpoint:Some(endpoint),channel:Some(channel),socket:Some(WebSocket::new(nonce,4_194_304)),main,..Self::with(binding,value,Role::Borrowed,tape,section,now.saturating_add(8_000))})
    }
    pub fn side(call:u64,parent:Binding,chat:u32,value:ChatValue,question:String,read_only:bool,storage:PathBuf,tape:Tape,access:Arc<RwLock<()>>,now:u64)->io::Result<Self>{
        let session=parent.session.clone().ok_or(io::ErrorKind::NotFound)?;
        let section=format!("chat/codex/{chat}");
        let open=Opening::new(parent.clone(),storage,read_only,true,tape.clone(),format!("{section}/owned"),access)?;
        let mut binding=parent;binding.chat=chat;binding.terminal=0;binding.session=None;binding.transcript=None;
        let value=ChatValue{harness:value.harness,key:value.key,version:value.version,model:value.model,model_label:value.model_label,effort:value.effort,fast:value.fast,..Default::default()};
        Ok(Self::with(binding,value,Role::Side(Side{call:Some(call),close:None,parent:session,question,readonly:read_only,held:Vec::new(),open,configuration:None,pinned:None,failure:None}),tape,section,now.saturating_add(20_000)))
    }
    pub fn models(binding:Binding,value:ChatValue,storage:PathBuf,tape:Tape,access:Arc<RwLock<()>>,now:u64)->io::Result<Self>{
        let section=format!("chat/codex/{}/catalog",binding.chat);
        let open=Opening::new(binding.clone(),storage,false,false,tape.clone(),format!("{section}/owned"),access)?;
        Ok(Self::with(binding,value,Role::Catalog(open),tape,section,now.saturating_add(20_000)))
    }
    fn with(binding:Binding,mut value:ChatValue,role:Role,tape:Tape,section:String,until:u64)->Self{
        // Upstream Codex::commands: native terminal commands are available independently of model discovery.
        if matches!(role,Role::Borrowed) && value.key=="codex" {value.commands=commands();}
        let inherited_attention=if matches!(role,Role::Borrowed)&&value.dialog.is_none(){value.attention.clone()}else{None};
        Self{binding,value,endpoint:None,peer:None,private:false,refused:Vec::new(),unset:Vec::new(),speed:None,untold:VecDeque::new(),channel:None,socket:None,lines:json::Lines::strict(4_194_304),role,tape,section,rpc:Default::default(),effects:BTreeMap::new(),serial:0,sent:0,questions:Default::default(),answers:BTreeMap::new(),ready:false,closed:false,until:Some(until),snapshot:None,inherited_attention,live:Default::default(),waiting:VecDeque::new(),catalog:None,catalog_pending:false,initialized:false,subscribed:false,main:false,confirmed:None,statuses:BTreeMap::new(),checked:BTreeSet::new(),queue:Default::default(),queue_pending:false,queue_error:None,queue_allowed:false,held:None,started:None,again:false}
    }
    fn fork(&mut self,now:u64)->io::Result<()> {
        let side=self.role.side().ok_or(io::ErrorKind::InvalidData)?;
        let configuration=side.configuration.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        let pinned=side.pinned.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        let params=json::read(&super::side::fork(&side.parent,configuration,side.readonly,pinned)?)?;
        self.request("thread/fork",params,Effect::Fork,now)
    }
    fn after_credentials(&mut self,now:u64)->io::Result<()> {
        if self.owned(){return self.fork(now)}
        assert!(matches!(self.role,Role::Catalog(_)),"only an owned server prepares credentials");
        self.ready=true;self.until=None;
        if self.catalog_pending{self.catalog_read(Vec::new(),None,now)?;}Ok(())
    }
    fn prepare_owned(&mut self,now:u64)->io::Result<bool> {
        let prepared=self.role.opening_mut().map(Opening::prepared).transpose()?.flatten();
        if let Some(present)=prepared {
            if present {
                self.channel.as_mut().ok_or(io::ErrorKind::NotConnected)?.begin_close()?;
                self.role.opening_mut().expect("an owned credential job").restarting=true;
            }else{self.after_credentials(now)?;}
        }
        if self.role.opening().is_some_and(|open|open.restarting) {
            if !self.channel.as_mut().ok_or(io::ErrorKind::NotConnected)?.finished()?{return Ok(false)}
            self.channel.as_mut().expect("the retired native server").end()?;
            self.channel=None;self.rpc=Default::default();self.effects.clear();self.lines=json::Lines::strict(4_194_304);self.initialized=false;
            let open=self.role.opening_mut().expect("an owned replacement");open.restart()?;open.restarting=false;
        }
        Ok(true)
    }
    fn open(&mut self)->io::Result<bool>{
        let side=self.owned();
        let Some(open)=self.role.opening_mut() else{return Ok(true)};
        if self.channel.is_none(){if let Some(spawn)=open.step()?{
            if side {
                self.binding.process=spawn.process;self.binding.directory=spawn.directory;
                self.value.owner=self.binding.process.encoded();self.value.process=Some(messages::api::ChatProcess{pid:self.binding.process.pid,start:vec![self.binding.process.seconds,self.binding.process.microseconds],executable:self.binding.process.executable.clone()});
            }
            self.channel=Some(spawn.channel);
        }}Ok(self.channel.is_some())
    }
    pub fn send(&mut self,call:u64,text:String,attachments:&[messages::api::ChatAttachment],now:u64)->io::Result<()>{
        let session=self.binding.session.as_deref().ok_or(io::ErrorKind::NotConnected)?.to_owned();
        let mut fields=vec![("threadId",self::text(&session)),("input",Json::List(native::queue::input(&text,attachments)))];
        if self.role.side().is_some_and(|side|side.readonly){fields.extend([("environments",Json::List(Vec::new())),("sandboxPolicy",object(vec![("type",self::text("readOnly")),("networkAccess",Json::Bool(false))])),("approvalPolicy",self::text("never"))]);}
        self.request("turn/start",object(fields),Effect::User(call,true),now)
    }
    /// Whether the main conversation takes input over its App Server: a typed launch's private one, which serves only the
    /// TUI on this terminal. A shared daemon's threads are told apart by guesses good enough to read, not to write.
    pub(super) fn direct(&self)->bool{self.main&&self.private&&self.ready&&self.initialized&&!self.closed&&self.binding.session.is_some()&&self.value.conversation==self.binding.session}
    /// The user's message or Stop for the main conversation. Codex answers whether it took it: nothing is typed, so the
    /// TUI's own prompt and menus are out of the way, and a Stop names the turn it stops (typed, it was Ctrl-C, which quits
    /// an idle Codex). A refusal took nothing, and the backend types it instead (`Codex::written`).
    pub(super) fn tell(&mut self,call:u64,direct:Direct,now:u64)->io::Result<()>{
        // Known before a turn starts, else asked for first; a list that does not come leaves the message to be typed.
        if matches!(&direct,Direct::Message{steer,..} if !(*steer&&self.value.busy))&&self.speed.is_none() {
            match &self.catalog {
                None=>{if !self.catalog_pending{self.catalog_open(now)?;}self.untold.push_back((call,direct));return Ok(())}
                Some(Err(_))=>{self.refused.push((call,direct));return Ok(())}
                Some(Ok(_)) if self.value.model.is_none()=>{self.refused.push((call,direct));return Ok(())}
                Some(Ok(_))=>{}
            }
        }
        let session=self.binding.session.as_deref().ok_or(io::ErrorKind::NotConnected)?.to_owned();
        let turn=self.value.activity.clone().filter(|_|self.value.busy);
        let mut fields=vec![("threadId",self::text(&session))];
        let method=match (&direct,turn) {
            (Direct::Stop,Some(turn))=>{fields.push(("turnId",self::text(&turn)));"turn/interrupt"},
            (Direct::Stop,None)=>return Err(io::ErrorKind::NotFound.into()),
            (Direct::Message{text,attachments,steer},turn)=>{
                fields.push(("input",Json::List(native::queue::input(text,attachments))));
                // Into the turn it was meant for, or into a turn of its own: never by accident into another.
                match turn.filter(|_|*steer) {Some(turn)=>{fields.push(("expectedTurnId",self::text(&turn)));"turn/steer"},None=>{if let Some(tier)=self.tier(){fields.push(("serviceTier",self::text(&tier)));}"turn/start"}}
            }
        };
        self.request(method,object(fields),Effect::Direct(call,direct),now)
    }
    /// The service tier a turn typed now would name, as the TUI does: the conversation's, else its model's default, and none
    /// for a model without tiers. Left out, Codex 0.179 kept none for the conversation, and the TUI took the next model's own
    /// default, which for some is its fast (and dearer) one.
    fn tier(&self)->Option<String>{
        self.speed.clone().or_else(||{
            let models=self.catalog.as_ref()?.as_ref().ok()?;let named=self.value.model.as_deref()?;
            let model=models.iter().find(|model|model.native==named||model.model.choice.id==named)?;
            (!model.tiers.is_empty()).then(||model.tier.clone().unwrap_or_else(||"default".into()))
        })
    }
    pub fn stop(&mut self,call:u64,now:u64)->io::Result<()>{
        let session=self.binding.session.as_deref().ok_or(io::ErrorKind::NotConnected)?.to_owned();
        let turn=self.value.activity.as_deref().ok_or(io::ErrorKind::NotFound)?.to_owned();
        self.request("turn/interrupt",object(vec![("threadId",text(&session)),("turnId",text(&turn))]),Effect::User(call,true),now)
    }
    pub fn close(&mut self,call:u64)->io::Result<()>{
        if self.role.side().ok_or(io::ErrorKind::InvalidInput)?.close.is_some(){return Err(io::ErrorKind::WouldBlock.into())}
        self.begin_close()?;self.role.side_mut().unwrap().close=Some(call);Ok(())
    }
    pub fn question(&self,id:&str)->bool{self.questions.interactions().iter().any(|form|form.id==id)}
    pub fn submission(&self,params:&messages::api::ChatAnswerParams)->io::Result<Option<String>> {
        if self.closed||!self.ready||!self.question(&params.interaction){return Err(io::ErrorKind::NotConnected.into())}
        self.questions.submission(params,self.binding.session.as_deref().unwrap_or_default())
    }
    pub fn resolved(&mut self,id:&str){self.questions.resolved(id);self.value.interactions.retain(|form|form.id!=id);}
    fn forms(&mut self,previous:&[messages::api::ChatInteraction]){
        self.value.interactions.retain(|form|!previous.iter().any(|old|old.id==form.id));
        self.value.interactions.extend(self.questions.interactions());
    }
    pub fn answer(&mut self,call:u64,params:&messages::api::ChatAnswerParams)->io::Result<()> {
        if self.closed||!self.ready||!self.question(&params.interaction){return Err(io::ErrorKind::NotConnected.into())}
        if self.answers.values().any(|(_,id,_)|id==&params.interaction){return Err(io::ErrorKind::AlreadyExists.into())}
        let reply=self.questions.answer(params,self.binding.session.as_deref().unwrap_or_default())?;
        let tag=self.respond(reply.write().into_bytes())?;
        self.answers.insert(tag,(call,params.interaction.clone(),false));Ok(())
    }
    fn bound(&mut self,events:&mut Vec<Event>){
        self.ready=true;self.until=None;
        if let Some(call)=self.role.side_mut().and_then(|side|side.call.take()){
            events.push(Event::Bound{binding:self.binding.clone(),value:self.value.clone()});
            events.append(&mut self.role.side_mut().unwrap().held);
            events.push(Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatRef{chat:self.binding.chat}.encoded())});
        }
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{let open=match &self.role{Role::Borrowed=>None,Role::Side(side)=>Some(&side.open),Role::Catalog(open)=>Some(open)};self.channel.as_ref().map_or_else(Vec::new,Channel::descriptors).into_iter().chain(open.into_iter().flat_map(Opening::descriptors)).collect()}
    pub fn deadline(&self)->Option<u64>{if self.closed&&matches!(self.role,Role::Catalog(_)){return None}self.until.into_iter().chain(self.rpc.deadline()).min()}
    pub fn owned(&self)->bool{self.role.side().is_some()}
    fn write(&mut self,tag:u64,mut bytes:Vec<u8>)->io::Result<()>{
        if self.socket.is_none(){bytes.push(b'\n');}else{
            let mask=entropy(&self.tape,&self.section)?;
            bytes=websocket::frame(1,&bytes,mask,4_194_304).map_err(|_|io::ErrorKind::InvalidData)?;
        }
        self.channel.as_mut().ok_or(io::ErrorKind::NotConnected)?.send(tag,bytes)
    }
    fn respond(&mut self,bytes:Vec<u8>)->io::Result<u64>{
        // Native RPC request IDs occupy the nonnegative i64 range; replies use the other half.
        let next=self.sent.checked_add(1).filter(|next|*next<=i64::MAX as u64).ok_or(io::ErrorKind::InvalidData)?;
        let tag=(1u64<<63)|next;
        self.write(tag,bytes)?;self.sent=next;Ok(tag)
    }
    fn request(&mut self,method:&str,params:Json,effect:Effect,now:u64)->io::Result<()>{
        self.serial=self.serial.checked_add(1).ok_or(io::ErrorKind::InvalidInput)?;
        let token=self.serial;let deadline=self.until.unwrap_or_else(||now.saturating_add(20_000));
        let (id,bytes)=self.rpc.request(token,method,params,now,deadline)?;
        if let Err(error)=self.write(id as u64,bytes){self.rpc.cancel(id);return Err(error)}
        self.effects.insert(token,(self.binding.session.clone(),effect));Ok(())
    }
    fn subscribe(&mut self,now:u64)->io::Result<()>{
        let session=self.binding.session.as_deref().ok_or(io::ErrorKind::NotFound)?;
        self.request("thread/resume",object(vec![("threadId",text(session)),("excludeTurns",Json::Bool(true)),
            ("initialTurnsPage",object(vec![("limit",Json::Number(1)),("itemsView",text("full"))]))]),Effect::Resume,now)
    }
    fn read(&mut self,effect:Effect,now:u64)->io::Result<()>{
        let session=self.binding.session.as_deref().ok_or(io::ErrorKind::NotFound)?;
        self.request("thread/read",object(vec![("threadId",text(session)),("includeTurns",Json::Bool(false))]),effect,now)
    }
    /// The model and effort a /model walk saw Codex confirm ("Model changed to"): they hold for 30 s against its stored
    /// thread, which trails a switch by up to 20 s, or until the thread says them too.
    pub(super) fn selected(&mut self,model:&str,effort:Option<&str>,now:u64){
        self.value.model=Some(model.into());self.value.effort=effort.map(Into::into);
        self.held=Some((model.into(),effort.map(Into::into),now.saturating_add(30_000)));
    }
    /// Why a model change nobody answered failed. Nothing is lost by choosing again.
    fn unconfirmed(&self)->&'static str{if self.owned(){"The side agent did not confirm the model."}else{"Codex did not confirm the model. Check which one it shows, then choose again."}}
    /// A model was confirmed in the last 2 s (`selected` holds it 30).
    pub(super) fn switching(&self,now:u64)->bool{self.held.as_ref().is_some_and(|(..,until)|now.saturating_add(28_000)<*until)}
    fn state(&mut self,value:&Json,now:u64)->io::Result<()>{
        let thread=value.get("thread").unwrap_or(value);
        if let Some(id)=thread.get("id").and_then(Json::text){
            if self.binding.session.as_deref().is_some_and(|expected|expected!=id){return Err(io::ErrorKind::PermissionDenied.into())}
            self.binding.session=Some(id.into());
            // A typed launch's private server serves the conversation its user just started, persisted or not (upstream
            // attach.rs Discovery::Launcher). Any other main thread stays provisional until it resumes or a turn starts.
            self.value.conversation=(!self.main||self.private||self.confirmed.as_deref()==Some(id)||self.subscribed||self.value.conversation.as_deref()==Some(id)).then(||id.into());
            if let Some(path)=thread.get("path").and_then(Json::text).filter(|path|std::path::Path::new(path).is_absolute()&&path.ends_with(".jsonl")){self.binding.transcript=Some(path.into());}
            self.snapshot=Some(thread.clone());
        }
        if thread.get("name").is_some()||thread.get("threadName").is_some(){self.value.title=native::title(thread)}
        let model=thread.get("model").and_then(Json::text).map(str::to_owned);
        let effort=thread.get("reasoningEffort").and_then(Json::text).map(str::to_owned);
        if model.is_some()||effort.is_some(){
            let stale=self.held.as_ref().is_some_and(|(held,held_effort,until)|now<*until&&(model.as_ref()!=Some(held)||effort!=*held_effort));
            if stale{let (held,held_effort,_)=self.held.clone().unwrap();self.value.model=Some(held);self.value.effort=held_effort;}
            else{
                self.held=None;
                if let Some(model)=model{self.value.model=Some(model)}
                if let Some(effort)=effort{self.value.effort=Some(effort)}
            }
        }
        if let Some(version)=thread.get("cliVersion").and_then(Json::text){self.value.version=Some(version.into())}
        if let Some(settings)=value.get("settings"){native::settings(settings,&mut self.value)}
        if let Some(tier)=value.get("serviceTier"){self.speed=tier.text().map(str::to_owned);}
        Ok(())
    }
    fn queue_refresh(&mut self,now:u64)->io::Result<()> {
        if self.queue_pending||!self.ready||self.closed||matches!(self.role,Role::Catalog(_)){return Ok(())}
        let Some(session)=self.binding.session.as_deref()else{return Ok(())};
        self.request("thread/queue/list",object(vec![("threadId",text(session)),("limit",Json::Number(100))]),Effect::QueueList(Default::default(),self.queue.changes),now)?;
        self.queue_pending=true;Ok(())
    }
    fn queue_value(&mut self,events:&mut Vec<Event>){self.value.queue=self.queue.queued();self.value.queue_error=self.queue_error.clone();events.push(Event::Value{chat:self.binding.chat,value:self.value.clone()});}
    pub(super) fn queue(&mut self,call:u64,command:&messages::api::command::Chat,attachments:&[messages::api::ChatAttachment],now:u64)->io::Result<bool>{
        use messages::api::command::Chat;
        if !self.ready||self.closed||matches!(self.role,Role::Catalog(_)){return Err(io::ErrorKind::NotConnected.into())}
        if !self.queue_allowed{return Err(io::ErrorKind::PermissionDenied.into())}
        let session=self.binding.session.as_deref().ok_or(io::ErrorKind::NotConnected)?;
        let mut fields=vec![("threadId",text(session))];
        let (method,action)=match command {
            Chat::QueueAdd(p)=>{
                if p.command||(p.text.trim().is_empty()&&p.attachments.is_empty())||p.text.chars().any(|c|c<' '&&!matches!(c,'\n'|'\t')){return Err(io::ErrorKind::InvalidInput.into())}
                let mut nonce=entropy::<16>(&self.tape,&self.section)?;nonce[6]=(nonce[6]&15)|64;nonce[8]=(nonce[8]&63)|128;
                let client=nonce.iter().enumerate().map(|(n,b)|format!("{}{b:02x}",if [4,6,8,10].contains(&n){"-"}else{""})).collect::<String>();
                fields.push(("clientUserMessageId",text(&client)));fields.push(("input",Json::List(native::queue::input(&p.text,attachments))));
                ("add",QueueAction::Add(p.mode))
            },
            Chat::QueueEdit(p)=>{
                let row=self.queue.check(&p.item,p.revision)?;
                if p.text.is_some()&&!row.editable{return Err(io::Error::other("queue: This message contains attachments or mentions and cannot be edited as plain text."))}
                fields.push(("queuedSubmissionId",text(&p.item)));
                if let Some(body)=&p.text {
                    if p.command||body.trim().is_empty()||body.chars().any(|c|c<' '&&!matches!(c,'\n'|'\t')){return Err(io::ErrorKind::InvalidInput.into())}
                    fields.push(("input",Json::List(vec![object(vec![("type",text("text")),("text",text(body)),("text_elements",Json::List(Vec::new()))])])));
                }
                (if p.text.is_some(){"update"}else{"delete"},QueueAction::Edit(p.item.clone()))
            },
            Chat::QueueOrder(p)=>{
                if p.items.is_empty(){return Err(io::ErrorKind::InvalidInput.into())}
                fields.push(("queuedSubmissionIds",Json::List(p.items.iter().map(|id|text(id)).collect())));("reorder",QueueAction::Order(p.items.clone()))
            },
            Chat::QueueSend(p)=>{
                let row=self.queue.check(&p.item,p.revision)?.clone();fields.push(("queuedSubmissionId",text(&p.item)));
                if p.mode==messages::api::ChatMode::STEER {
                    if !row.editable&&!row.resendable(){return Err(io::Error::other("queue: Send this message with attachments or mentions from Terminal."))}
                    let turn=self.value.activity.clone().ok_or_else(||io::Error::other("turn: No active Codex turn."))?;
                    ("delete",QueueAction::Take(row,turn))
                }else{("start",QueueAction::Start(p.item.clone()))}
            },_=>return Ok(false),
        };
        self.queue.changes=self.queue.changes.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
        self.request(&format!("thread/queue/{method}"),object(fields),Effect::QueueChange(call,action),now)?;Ok(true)
    }
    fn queued(&mut self,effect:Effect,session:Option<String>,value:Result<Json,super::rpc::Failure>,now:u64,events:&mut Vec<Event>)->io::Result<()> {
        if session!=self.binding.session {
            if let Effect::QueueChange(call,_)=effect{events.push(Event::Reply{call,outcome:Outcome::Error("destination_changed: The agent conversation changed.".into())})}
            return Ok(())
        }
        match effect {
            Effect::QueueList(mut pages,change)=>{
                let cursor=match value.map_err(|e|io::Error::other(e.message)).and_then(|v|pages.feed(&v)){
                    Ok(cursor)=>cursor,Err(error)=>{self.queue_pending=false;self.queue_error=Some(error.to_string());self.queue_value(events);return Ok(())},
                };
                if change!=self.queue.changes{self.queue_pending=false;return self.queue_refresh(now)}
                if let Some(cursor)=cursor {
                    return self.request("thread/queue/list",object(vec![("threadId",text(self.binding.session.as_deref().unwrap())),("limit",Json::Number(100)),("cursor",text(&cursor))]),Effect::QueueList(pages,change),now)
                }
                self.queue_pending=false;self.queue_error=None;self.queue.set(pages.rows)?;self.queue_value(events);
            },
            Effect::QueueChange(call,action)=>{
                let value=match value {Ok(value)=>value,Err(error)=>{
                    let message=if matches!(action,QueueAction::Steered){format!("removed: The queued message was removed, but sending could not be confirmed. Check Terminal before retrying. {}",error.message)}else{error.message};
                    events.push(Event::Reply{call,outcome:if error.code==Some(-32601){Outcome::Unsupported}else{Outcome::Error(message)}});return Ok(())
                }};
                if !matches!(action,QueueAction::Steered){
                    let mut rows=self.queue.rows.clone();
                    if let Some(row)=value.get("queuedSubmission"){let row=native::queue::Row::read(row)?;match rows.iter_mut().find(|old|old.id==row.id){Some(old)=>*old=row,None=>rows.push(row)}}
                    else if let QueueAction::Order(ids)=&action{rows.sort_by_key(|row|ids.iter().position(|id|id==&row.id).unwrap_or(usize::MAX));}
                    else if !matches!(value.get("deleted"),Some(Json::Bool(false))){let id=match &action{QueueAction::Edit(id)|QueueAction::Start(id)=>Some(id),QueueAction::Take(row,_)=>Some(&row.id),_=>None};if let Some(id)=id{rows.retain(|row|&row.id!=id)}}
                    self.queue.set(rows)?;self.queue_value(events);
                }
                if let QueueAction::Take(row,turn)=action {
                    if !matches!(value.get("deleted"),Some(Json::Bool(true))){events.push(Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatSent{written:false,uncertain:false,reason:Some("Another client already took the queued message.".into())}.encoded())});}
                    else if !self.queue_allowed {events.push(Event::Reply{call,outcome:Outcome::Error("removed: The queued message was removed, but permission was revoked before sending.".into())});}
                    else {
                        let params=object(vec![("threadId",text(self.binding.session.as_deref().unwrap())),("expectedTurnId",text(&turn)),("clientUserMessageId",text(&row.client)),("input",row.input)]);
                        return self.request("turn/steer",params,Effect::QueueChange(call,QueueAction::Steered),now)
                    }
                }else{
                    let outcome=match action {
                        QueueAction::Add(mode)=>{let row=native::queue::Row::read(value.get("queuedSubmission").ok_or(io::ErrorKind::InvalidData)?)?;Outcome::Ok(row.queued(mode,self.queue.revision).encoded())},
                        QueueAction::Start(_)|QueueAction::Steered=>Outcome::Ok(messages::api::ChatSent{written:true,uncertain:false,reason:None}.encoded()),_=>Outcome::Ok(Vec::new()),
                    };events.push(Event::Reply{call,outcome});
                }
                self.queue_refresh(now)?;
            },_=>unreachable!(),
        }Ok(())
    }
    pub fn get(&mut self,call:u64,now:u64)->io::Result<()>{
        if self.closed{return Err(io::ErrorKind::NotConnected.into())}
        if self.ready{return self.read(Effect::Get(call),now)}
        if self.waiting.len()>=256{return Err(io::ErrorKind::WouldBlock.into())}
        self.waiting.push_back(call);Ok(())
    }
    /// chat.limits: the plan's windows from the App Server (`account/rateLimits/read`), else the rollout's (`limited`).
    /// Not ready: the rollout's answer at once.
    pub fn limits(&mut self,call:u64,now:u64)->io::Result<Option<Event>>{
        if self.closed||!self.ready{return Ok(Some(self.limited(call,Some("unavailable: The agent's App Server is not connected".into()))))}
        self.request("account/rateLimits/read",Json::Null,Effect::Limits(call),now)?;Ok(None)
    }
    fn limited(&self,call:u64,failure:Option<String>)->Event{
        Event::Reply{call,outcome:super::limits::answer(&self.tape,&self.section,self.binding.transcript.as_deref(),failure)}
    }
    pub(super) fn model(&mut self,call:u64,model:String,effort:String,now:u64)->io::Result<()> {
        if !(self.owned()||self.direct())||!self.ready||self.closed{return Err(io::ErrorKind::NotConnected.into())}
        let session=self.binding.session.as_deref().ok_or(io::ErrorKind::NotConnected)?;
        self.request("thread/settings/update",object(vec![("threadId",text(session)),("model",text(&model)),("effort",text(&effort))]),Effect::Model(call,model,effort),now)
    }
    fn rebind(&mut self,thread:&Json,now:u64,events:&mut Vec<Event>)->io::Result<()> {
        let Some((id,path))=native::main(thread)else{return Ok(())};
        if self.binding.session.as_deref()==Some(id){return Ok(())}
        let previous=self.questions.interactions();self.questions=Default::default();self.forms(&previous);
        if self.binding.session.is_some(){for call in self.waiting.drain(..){events.push(Event::Reply{call,outcome:Outcome::Error("destination_changed: The agent conversation changed.".into())});}}
        for (call,_) in self.untold.drain(..){events.push(Event::Reply{call,outcome:Outcome::Error("destination_changed: The agent conversation changed.".into())});}self.speed=None;
        self.queue=Default::default();self.queue_pending=false;self.queue_error=None;self.value.queue_error=None;self.value.queue.clear();self.binding.session=None;self.value.conversation=None;self.ready=false;self.subscribed=false;self.snapshot=None;self.live=Default::default();
        self.value.busy=false;self.value.activity=None;self.value.goal=None;self.value.usage=None;self.value.compacting=false;
        self.binding.transcript=path.map(Into::into);self.state(thread,now)?;
        events.push(Event::Bound{binding:self.binding.clone(),value:self.value.clone()});
        events.push(Event::Records{chat:self.binding.chat,items:Vec::new(),historical:false,earlier:false,reset:true});
        self.subscribe(now)
    }
    fn resumed(&mut self,method:&str,params:&Json,now:u64)->io::Result<()> {
        if !self.main||!self.private||!self.initialized||self.closed{return Ok(())}
        let Some(previous)=self.binding.session.clone()else{return Ok(())};
        let Some(thread)=params.get("threadId").and_then(Json::text)else{return Ok(())};
        let resumed=match method {
            "thread/status/changed"=>{
                let status=params.get("status").and_then(|status|status.get("type")).and_then(Json::text).unwrap_or_default();
                if self.statuses.len()>=4096{self.statuses.clear();}
                let before=self.statuses.insert(thread.into(),status.into());
                status=="idle"&&before.as_deref().is_none_or(|status|status=="notLoaded")
            },
            "thread/closed"=>{self.statuses.remove(thread);false},
            "thread/goal/cleared"=>self.statuses.get(thread).is_none_or(|status|status!="active"),
            _=>false,
        };
        if resumed&&thread!=previous&&self.checked.insert(thread.into()) {
            self.request("thread/read",object(vec![("threadId",text(thread)),("includeTurns",Json::Bool(false))]),Effect::Switch(previous,thread.into()),now)?;
        }
        Ok(())
    }
    /// A server this TUI shares with other clients: a verified Codex app-server peer that is not its typed launch's own.
    fn shared(&self)->bool{self.main&&!self.private&&!self.owned()&&self.peer.is_some()}
    /// Whether a main thread on a shared server is one this TUI can show without its /status: made in the TUI's
    /// folder since the TUI started. A conversation resumed from earlier, or begun in another folder (`-C`), is not.
    fn shown(&mut self,thread:&Json)->io::Result<bool>{
        let started=match self.started {Some(started)=>started,None=>{
            let process=self.binding.process.clone();
            let bytes=self.tape.call(&self.section,"started",process.encoded(),||crate::process::registration::observe(&process))?;
            let (_,_,_,epoch)=crate::process::registration::read(&bytes,&process)?;self.started=Some(epoch);epoch
        }};
        // A Codex thread id is a UUIDv7: its first 48 bits are when it was made, in milliseconds (`createdAt` has whole
        // seconds only, too coarse for two TUIs started in one second).
        let id=thread.get("id").and_then(Json::text).unwrap_or_default();
        let made=(id.len()==36&&id.as_bytes().get(14)==Some(&b'7')).then(||u64::from_str_radix(&id[..13].replace('-',""),16).ok()).flatten();
        let cwd=thread.get("cwd").and_then(Json::text);
        Ok(made.is_some_and(|made|made as f64>=(started*1000.0).floor())&&cwd.is_some_and(|cwd|std::path::Path::new(cwd)==self.binding.directory))
    }
    pub(super) fn unidentified(&self)->bool{self.main&&!self.closed&&!self.owned()&&self.peer.is_some()&&self.binding.session.is_none()}
    pub fn identify(&mut self,now:u64)->io::Result<()> {
        if self.main&&self.initialized&&!self.closed&&self.binding.session.is_none()
            &&!self.effects.values().any(|(_,effect)|matches!(effect,Effect::Loaded|Effect::Candidate(..))) {
                if let Some(selected)=self.confirmed.clone(){self.candidate(VecDeque::from([selected.clone()]),Vec::new(),Some(selected),now,&mut Vec::new())?;}
                // A private launch's server holds its TUI's threads alone. A shared one (the managed daemon a bare
                // `codex` uses) holds other clients' too: only a thread this TUI can show is taken (`shown`).
                else if self.private||self.shared(){self.request("thread/loaded/list",object(vec![("limit",Json::Number(100))]),Effect::Loaded,now)?;}
                else{self.until=None;}
        }else if self.main&&self.initialized&&!self.closed&&!self.subscribed&&self.binding.session.is_some()
            &&!self.effects.values().any(|(_,effect)|matches!(effect,Effect::Resume|Effect::Read)) {
            self.read(Effect::Read,now)?;
        }
        Ok(())
    }
    fn candidate(&mut self,mut remaining:VecDeque<String>,mut found:Vec<Json>,selected:Option<String>,now:u64,events:&mut Vec<Event>)->io::Result<()> {
        if selected!=self.confirmed||selected.is_none()&&!self.private&&!self.shared(){return Ok(())}
        if let Some(id)=remaining.pop_front() {
            self.request("thread/read",object(vec![("threadId",text(&id)),("includeTurns",Json::Bool(false))]),Effect::Candidate(remaining,found,selected),now)?;
        }else{
            if selected.is_none()&&!self.private {
                // A shared server: the thread must be this TUI's alone. Several (another TUI here started since, this
                // one's /new while the old thread lives) or none yet bind nothing; the next pass or a /status asks again.
                let mut shown=Vec::new();for thread in found{if self.shown(&thread)?{shown.push(thread)}}
                if shown.len()!=1{self.until=None;if std::mem::take(&mut self.again){self.identify(now)?;}return Ok(())}
                // As certain as a /status the TUI showed: its conversation even before its first turn persists.
                self.confirmed=native::main(&shown[0]).map(|(id,_)|id.to_owned());
                found=shown;
            }
            if found.len()>1{return Err(io::Error::new(io::ErrorKind::InvalidData,"Codex has no unambiguous main conversation"))}
            if let Some(thread)=found.pop() {
                let (id,path)=if selected.is_some(){native::location(&thread)}else{native::main(&thread)}.ok_or(io::ErrorKind::InvalidData)?;
                if selected.as_deref().is_some_and(|selected|selected!=id){return Err(io::ErrorKind::PermissionDenied.into())}
                self.binding.session=Some(id.into());self.binding.transcript=path.map(Into::into);
                self.state(&thread,now)?;events.push(Event::Bound{binding:self.binding.clone(),value:self.value.clone()});self.subscribe(now)?;
            }else{self.until=None;}
        }
        Ok(())
    }
    pub fn catalog_open(&mut self,now:u64)->io::Result<()> {
        if self.closed{return Err(io::ErrorKind::NotConnected.into())}
        self.catalog=None;self.catalog_pending=true;
        if self.initialized&&(!matches!(self.role,Role::Catalog(_))||self.ready)&&!self.effects.values().any(|(_,effect)|matches!(effect,Effect::Catalog(..))){self.catalog_read(Vec::new(),None,now)?}
        Ok(())
    }
    fn catalog_read(&mut self,models:Vec<native::Model>,cursor:Option<String>,now:u64)->io::Result<()> {
        let mut params=vec![("limit",Json::Number(100)),("includeHidden",Json::Bool(true))];
        if let Some(cursor)=&cursor {params.push(("cursor",text(cursor)))}
        self.request("model/list",object(params),Effect::Catalog(models,cursor),now)
    }
    pub fn catalog(&self,model:Option<&str>)->Option<messages::api::ChatCatalog> {
        let mut result=messages::api::ChatCatalog::default();
        match self.catalog.as_ref()? {
            Err(error)=>result.error=Some(error.clone()),
            Ok(models)=>match model {
                None=>{
                    result.models=models.iter().filter(|model|!model.hidden).map(|model|model.model.clone()).collect();
                    result.default=models.iter().find(|model|model.default&&!model.hidden).map(|model|model.model.choice.id.clone());
                    result.current=self.value.model.clone();
                }
                Some(id)=>match models.iter().find(|model|model.model.choice.id==id||model.native==id) {
                    Some(model)=>{result.efforts=model.model.efforts.clone();result.default=model.model.default.clone();result.current=self.value.effort.clone();}
                    None=>result.error=Some("The selected model is unavailable.".into()),
                },
            }
        }
        Some(result)
    }
    pub(super) fn selection(&self,model:&str,effort:Option<&str>)->io::Result<Option<(String,String,Vec<(String,String)>)>> {
        let Some(catalog)=&self.catalog else{return Ok(None)};
        let models=catalog.as_ref().map_err(|error|io::Error::other(error.clone()))?;
        let model=models.iter().find(|item|item.model.choice.id==model||item.native==model).ok_or_else(||io::Error::other("models: The selected model is unavailable."))?;
        let effort=effort.map(str::to_owned).or_else(||model.model.default.clone()).ok_or(io::ErrorKind::InvalidData)?;
        if !model.model.efforts.iter().any(|item|item.id==effort){return Err(io::Error::other("models: The selected reasoning effort is unavailable."))}
        let labels=std::iter::once((model.native.clone(),model.model.choice.label.clone())).chain(std::iter::once((model.model.choice.id.clone(),model.model.choice.label.clone()))).chain(model.model.efforts.iter().map(|item|(item.id.clone(),item.label.clone()))).collect();
        Ok(Some((model.native.clone(),effort,labels)))
    }
    fn incoming(&mut self,value:Json,now:u64,events:&mut Vec<Event>)->io::Result<()>{
        match self.rpc.receive(value)? {
            Some(Incoming::Reply(reply))=>{
                let Some((session,effect))=self.effects.remove(&reply.call)else{return Err(io::ErrorKind::InvalidData.into())};
                if matches!(effect,Effect::QueueList(..)|Effect::QueueChange(..)){return self.queued(effect,session,reply.value,now,events)}
                if matches!(effect,Effect::Resume|Effect::Read|Effect::Get(_))&&session!=self.binding.session {
                    if let Effect::Get(call)=effect{events.push(Event::Reply{call,outcome:Outcome::Error("destination_changed: The agent conversation changed.".into())});}
                    return Ok(())
                }
                if let Effect::Candidate(_,_,selected)=&effect&&(*selected!=self.confirmed||self.binding.session.is_some()){if self.binding.session.is_none()&&self.confirmed.is_some(){self.identify(now)?;}return Ok(())}
                if matches!(effect,Effect::Loaded)&&self.binding.session.is_none()&&self.confirmed.is_some(){self.identify(now)?;return Ok(())}
                let value=match reply.value {
                    Ok(value)=>value,Err(error)=>{
                        if matches!(effect,Effect::Catalog(..)){self.catalog=Some(Err(error.message));self.catalog_pending=false;return Ok(())}
                        if let Effect::Limits(call)=effect{events.push(self.limited(call,Some(error.message)));return Ok(())}
                        if let Effect::Switch(_,thread)=&effect{self.checked.remove(thread);return Ok(())}
                        // New native threads are loaded before their first persisted rollout.
                        // Keep only the same verified thread's actual endpoint snapshot.
                        if matches!(effect,Effect::Resume|Effect::Read|Effect::Get(_))
                            &&self.binding.session.as_deref().is_some_and(|thread|unpersisted(&error.message,thread))
                            &&let Some(snapshot)=self.snapshot.clone().filter(|v|v.get("id").and_then(Json::text)==self.binding.session.as_deref()) {
                            self.state(&snapshot,now)?;self.ready=true;self.until=None;
                            events.push(Event::Value{chat:self.binding.chat,value:self.value.clone()});
                            if let Effect::Get(call)=effect{events.push(Event::Reply{call,outcome:Outcome::Ok(Vec::new())});}
                            for call in self.waiting.drain(..){events.push(Event::Reply{call,outcome:Outcome::Ok(Vec::new())});}
                            return Ok(())
                        }
                        if let Effect::Direct(call,direct)=effect {
                            // The turn it steered had just ended: the message starts the next one.
                            if let Direct::Message{text,attachments,steer:true}=direct{return self.tell(call,Direct::Message{text,attachments,steer:false},now)}
                            self.refused.push((call,direct));return Ok(())
                        }
                        let effect=match effect{Effect::Model(call,model,effort) if !self.owned()=>{self.unset.push((call,model,effort));return Ok(())},effect=>effect};
                        let call=match effect {Effect::Get(call)|Effect::User(call,_)|Effect::Model(call,..)=>Some(call),_=>None};
                        if let Some(call)=call {events.push(Event::Reply{call,outcome:if error.code==Some(-32601){Outcome::Unsupported}else{Outcome::Error(error.message)}});return Ok(())}
                        return Err(io::Error::new(io::ErrorKind::InvalidData,error.message))
                    }
                };
                match effect {
                    Effect::QueueList(..)|Effect::QueueChange(..)=>unreachable!(),
                    Effect::Initialize=>{
                        self.write(0,object(vec![("method",text("initialized"))]).write().into_bytes())?;
                        self.initialized=true;
                        if self.role.side().is_some_and(|side|side.pinned.is_some()){return self.fork(now)}
                        if let Role::Catalog(open)=&self.role {
                            if open.generation!=0{return self.after_credentials(now)}
                            let cwd=open.directory.as_ref().unwrap_or(&self.binding.directory).to_string_lossy().into_owned();
                            return self.request("config/read",object(vec![("cwd",text(&cwd))]),Effect::CatalogConfiguration,now)
                        }
                        if self.owned(){let cwd=self.binding.directory.to_string_lossy().into_owned();return self.request("config/read",object(vec![("cwd",text(&cwd))]),Effect::Configuration,now)}
                        if self.catalog_pending {self.catalog_read(Vec::new(),None,now)?}
                        if self.binding.session.is_some(){self.read(Effect::Read,now)?}else{self.identify(now)?}
                    }
                    Effect::Configuration=>{
                        let side=self.role.side_mut().ok_or(io::ErrorKind::InvalidData)?;
                        side.configuration=Some(value.get("config").cloned().unwrap_or_else(||Json::Object(Vec::new())));
                        let parent=side.parent.clone();
                        self.request("thread/read",object(vec![("threadId",text(&parent)),("includeTurns",Json::Bool(false))]),Effect::Parent,now)?;
                    }
                    Effect::CatalogConfiguration=>{
                        let config=value.get("config");
                        let provider=config.and_then(|config|config.get("model_provider")).and_then(Json::text).unwrap_or("openai");
                        let open=self.role.opening_mut().ok_or(io::ErrorKind::InvalidData)?;
                        let names=config.map(|config|side::referenced(config,provider,true,&open.declared)).unwrap_or_default().into_iter()
                            .filter(|name|!ENVIRONMENT.contains(&name.as_str())&&!side::SIDE_ENVIRONMENT.contains(&name.as_str())&&!open.names.contains(name)).collect::<Vec<_>>();
                        if names.is_empty(){self.after_credentials(now)?;}else{open.credentials(names)?;}
                    }
                    Effect::Parent=>{
                        let pinned=side::pinned(&value)?;
                        let side=self.role.side_mut().ok_or(io::ErrorKind::InvalidData)?;
                        let names=super::side::referenced(side.configuration.as_ref().ok_or(io::ErrorKind::InvalidData)?,&pinned.provider,side.readonly,&side.open.declared).into_iter()
                            .filter(|name|!ENVIRONMENT.contains(&name.as_str())&&!super::side::SIDE_ENVIRONMENT.contains(&name.as_str())&&!side.open.names.contains(name)).collect::<Vec<_>>();
                        side.pinned=Some(pinned);
                        if names.is_empty(){self.fork(now)?;}else{side.open.credentials(names)?;}
                    }
                    Effect::Fork=>{
                        let side=self.role.side().ok_or(io::ErrorKind::InvalidData)?;
                        super::side::confirmed(&value,side.pinned.as_ref().ok_or(io::ErrorKind::InvalidData)?)?;
                        let thread=value.get("thread").ok_or(io::ErrorKind::InvalidData)?;
                        let id=thread.get("id").and_then(Json::text).filter(|id|*id!=side.parent).ok_or(io::ErrorKind::InvalidData)?.to_owned();
                        if !matches!(thread.get("ephemeral"),Some(Json::Bool(true)))
                            ||side.readonly&&(value.get("sandbox").and_then(|v|v.get("type")).and_then(Json::text)!=Some("readOnly")||value.get("approvalPolicy").and_then(Json::text)!=Some("never")){
                            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"The side conversation permissions were not confirmed."))
                        }
                        let question=side.question.trim().to_owned();let readonly=side.readonly;
                        self.state(&value,now)?;native::settings(&value,&mut self.value);
                        self.binding.session=Some(id.clone());self.value.conversation=Some(id.clone());self.snapshot=Some(thread.clone());
                        if question.is_empty()||question.len()>1_048_576{self.bound(events)}else{
                            let mut fields=vec![("threadId",text(&id)),("input",Json::List(vec![object(vec![("type",text("text")),("text",text(&question))])]))];
                            if readonly{fields.extend([("environments",Json::List(Vec::new())),("sandboxPolicy",object(vec![("type",text("readOnly")),("networkAccess",Json::Bool(false))])),("approvalPolicy",text("never"))]);}
                            self.request("turn/start",object(fields),Effect::Send,now)?;
                        }
                    }
                    Effect::Send=>self.bound(events),
                    Effect::Loaded=>{
                        if self.binding.session.is_some(){return Ok(())}
                        if value.get("nextCursor").is_some_and(|v|!matches!(v,Json::Null)){return Err(io::Error::new(io::ErrorKind::InvalidData,"Codex loaded conversations are ambiguous"))}
                        let rows=value.get("data").and_then(Json::list).ok_or(io::ErrorKind::InvalidData)?;
                        if rows.len()>100{return Err(io::ErrorKind::InvalidData.into())}
                        let sessions=rows.iter().map(|row|row.text().map(str::to_owned).ok_or(io::ErrorKind::InvalidData)).collect::<Result<VecDeque<_>,_>>()?;
                        self.candidate(sessions,Vec::new(),self.confirmed.clone(),now,events)?;
                    }
                    Effect::Candidate(remaining,mut found,selected)=>{
                        if let Some(thread)=value.get("thread")&&if let Some(selected)=selected.as_deref(){native::location(thread).is_some_and(|(id,_)|id==selected)}else{native::main(thread).is_some()}{found.push(thread.clone())}
                        self.candidate(remaining,found,selected,now,events)?;
                    }
                    Effect::Switch(previous,thread)=>{
                        if let Some(value)=value.get("thread").filter(|value|native::main(value).is_some_and(|(id,_)|id==thread)) {
                            self.checked.remove(&thread);
                            if self.main&&!self.closed&&self.binding.session.as_deref()==Some(previous.as_str()){self.rebind(value,now,events)?;}
                        }
                    }
                    Effect::Resume=>{
                        self.subscribed=true;
                        self.state(&value,now)?;
                        if let Some(inherited)=self.inherited_attention.take()&&self.value.attention.as_ref()==Some(&inherited) {
                            self.value.attention=None;
                        }
                        let thread=value.get("thread").unwrap_or(&value);
                        let turns=value.get("initialTurnsPage").and_then(|v|v.get("data")).or_else(||thread.get("turns")).and_then(Json::list);
                        let previous=self.questions.interactions();
                        self.questions.resumed(turns.unwrap_or_default(),self.binding.session.as_deref().unwrap_or_default());self.forms(&previous);
                        for turn in turns.into_iter().flatten() {
                            let Some(id)=turn.get("id").and_then(Json::text)else{continue};
                            let mut items=self.live.read("turn/started",&object(vec![("turn",turn.clone())]))?;
                            for item in turn.get("items").and_then(Json::list).into_iter().flatten(){items.extend(self.live.read(if running(item){"item/started"}else{"item/completed"},&object(vec![("turnId",text(id)),("item",item.clone())]))?);}
                            if turn.get("status").and_then(Json::text)!=Some("inProgress"){items.extend(self.live.read("turn/completed",&object(vec![("turn",turn.clone())]))?);}
                            if !items.is_empty(){events.push(Event::Records{chat:self.binding.chat,items,historical:true,earlier:false,reset:false});}
                        }
                        // Whether a turn runs is the snapshot's, as its turn notifications would say (upstream events.rs
                        // publishes the snapshot through them): a connection that took a chat over carries its predecessor's
                        // value, still busy with a turn that ended while nothing listened (the chat said "thinking" on).
                        let running=turns.into_iter().flatten().filter(|turn|turn.get("status").and_then(Json::text)==Some("inProgress"))
                            .filter_map(|turn|turn.get("id").and_then(Json::text)).last().map(str::to_owned);
                        self.value.busy=self.live.active.unwrap_or(running.is_some());self.value.activity=running;
                        events.push(Event::Value{chat:self.binding.chat,value:self.value.clone()});
                        self.read(Effect::Read,now)?;
                    }
                    Effect::Read=>{
                        self.state(&value,now)?;
                        if !self.subscribed{self.subscribe(now)?;}
                        self.ready=true;self.until=None;events.push(Event::Bound{binding:self.binding.clone(),value:self.value.clone()});
                        if self.catalog_pending&&!self.effects.values().any(|(_,effect)|matches!(effect,Effect::Catalog(..))) {self.catalog_read(Vec::new(),None,now)?}
                        for _ in 0..self.waiting.len(){let call=*self.waiting.front().unwrap();self.read(Effect::Get(call),now)?;self.waiting.pop_front();}self.queue_refresh(now)?;
                    }
                    Effect::Limits(call)=>events.push(Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatLimits{windows:super::limits::answered(&value)}.encoded())}),
                    Effect::Get(call)=>{self.state(&value,now)?;events.push(Event::Bound{binding:self.binding.clone(),value:self.value.clone()});events.push(Event::Reply{call,outcome:Outcome::Ok(Vec::new())});}
                    Effect::Model(call,model,effort)=>{
                        // The stored thread trails the main conversation's switch, as after its menu. Its next turn has the
                        // model already, so messages need not wait (`switching`).
                        if self.owned(){self.value.model=Some(model);self.value.effort=Some(effort);}
                        else{self.selected(&model,Some(&effort),now.saturating_sub(2000));}
                        events.push(Event::Value{chat:self.binding.chat,value:self.value.clone()});
                        events.push(Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatSent{written:true,uncertain:false,reason:None}.encoded())});
                    }
                    Effect::Direct(call,_)=>events.push(Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatSent{written:true,uncertain:false,reason:None}.encoded())}),
                    Effect::User(call,sent)=>events.push(Event::Reply{call,outcome:Outcome::Ok(if sent{messages::api::ChatSent{written:true,uncertain:false,reason:None}.encoded()}else{Vec::new()})}),
                    Effect::Catalog(mut models,previous)=>{
                        let result=native::catalog(value.write().as_bytes()).and_then(|page|{
                            models.extend(page.models);
                            if models.len()>16_384||previous.is_some()&&page.cursor==previous {return Err(io::Error::new(io::ErrorKind::InvalidData,"Invalid model catalog cursor."))}
                            Ok(page.cursor)
                        });
                        match result {
                            Ok(Some(cursor))=>self.catalog_read(models,Some(cursor),now)?,
                            result=>{self.catalog=Some(result.map(|_|models).map_err(|error|error.to_string()));self.catalog_pending=false;}
                        }
                    }
                }
            }
            Some(Incoming::Notice(value))=>{
                if matches!(self.role,Role::Catalog(_)){return Ok(())}
                let method=value.get("method").and_then(Json::text).unwrap_or("");let params=value.get("params").unwrap_or(&Json::Null);
                let side=self.owned();let previous=self.questions.interactions();
                for reply in self.questions.read(&value,self.binding.session.as_deref().unwrap_or_default(),side){self.respond(reply.write().into_bytes())?;}
                self.forms(&previous);
                if let Some(reason)=self.questions.notice.take(){self.inherited_attention=None;self.value.attention=Some(reason);}
                if self.main&&self.private&&method=="thread/started"&&let Some(thread)=params.get("thread"){self.rebind(thread,now,events)?;}
                // On a shared server another thread this TUI could show (its /new, /fork or /resume, or another TUI in the
                // same folder) makes the binding uncertain: the connection ends and the next pass identifies again.
                if self.main&&self.shared()&&method=="thread/started"&&let Some(thread)=params.get("thread")
                    &&self.binding.session.as_deref().is_some_and(|bound|native::main(thread).is_some_and(|(id,_)|id!=bound))&&self.shown(thread)? {
                    return Err(io::Error::other("The Codex conversation in this terminal changed."))
                }
                // Unidentified, the thread this TUI starts (often after the first ask) is asked for when it comes.
                if self.shared()&&self.initialized&&self.binding.session.is_none()&&method=="thread/started" {
                    if self.effects.values().any(|(_,effect)|matches!(effect,Effect::Loaded|Effect::Candidate(..))){self.again=true;}else{self.identify(now)?;}
                }
                self.resumed(method,params,now)?;
                let session=params.get("threadId").and_then(Json::text).or_else(||params.get("thread").and_then(|v|v.get("id")).and_then(Json::text));
                if session.is_none_or(|s|self.binding.session.as_deref()==Some(s)) {
                    match method {
                        "thread/queue/changed"=>{self.queue.changes=self.queue.changes.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;self.queue_refresh(now)?;},
                        "thread/name/updated"=>self.value.title=native::title(params),
                        "thread/tokenUsage/updated"=>{if let Some(usage)=native::usage(params){self.value.usage=Some(usage)}},
                        "thread/goal/updated"|"thread/goal/cleared"=>{let goal=params.get("goal").and_then(native::goal);if method=="thread/goal/cleared"||goal.is_some(){self.value.goal=goal;}},
                        "thread/settings/updated"=>{if let Some(settings)=params.get("threadSettings"){native::settings(settings,&mut self.value);self.speed=settings.get("serviceTier").and_then(Json::text).map(str::to_owned);}},
                        "turn/started"=>{if session.is_some()&&session==self.binding.session.as_deref(){self.value.conversation=self.binding.session.clone();}self.value.busy=true;self.value.activity=params.get("turn").and_then(|v|v.get("id")).and_then(Json::text).map(str::to_owned);},
                        // A turn's end clears what asked for the terminal (an RPC refusal this connection's predecessor ended with too).
                        // Its error is not asked: the rollout's notice says it in the transcript (records.rs, task_complete), as
                        // upstream 0.1.10's harness (events.rs).
                        "turn/completed"=>{self.value.busy=false;self.value.activity=None;self.value.attention=None;},
                        "thread/closed"=>{self.value.compacting=false;events.push(Event::ActivityEnded{chat:self.binding.chat});},_=>{},
                    }
                    let mut items=self.live.read(method,params)?;
                    if matches!(method,"item/started"|"item/completed")&&params.get("item").and_then(|item|item.get("type")).and_then(Json::text)==Some("contextCompaction") {
                        self.value.compacting=method=="item/started";if self.value.compacting{items.clear();}
                    }
                    if let Some(active)=self.live.active{self.value.busy=active;}
                    // An approval the TUI asks itself (its PermissionRequest hook off or untrusted): Chat cannot answer it,
                    // so it points to Terminal. A side conversation's approvals come to Dispatch instead.
                    if !side&&self.live.approval{self.value.dialog=Some("approval".into());self.value.attention=Some(APPROVAL.into());}
                    else if self.value.dialog.as_deref()==Some("approval"){self.value.dialog=None;if self.value.attention.as_deref()==Some(APPROVAL){self.value.attention=None;}}
                    events.push(Event::Value{chat:self.binding.chat,value:self.value.clone()});
                    if !items.is_empty(){events.push(Event::Records{chat:self.binding.chat,items,historical:false,earlier:false,reset:false});}
                }
            }
            None=>{},
        }Ok(())
    }
    pub fn step(&mut self,now:u64)->io::Result<Vec<Event>>{
        let mut events=Vec::new();if self.closed{return Ok(events)}
        if self.catalog.is_some(){for (call,direct) in std::mem::take(&mut self.untold){self.tell(call,direct,now)?;}}
        if self.until.is_some_and(|at|at<=now){return Err(io::ErrorKind::TimedOut.into())}
        if !self.prepare_owned(now)?{return Ok(events)}
        if !self.open()?{return Ok(events)}
        if self.socket.is_none()&&!self.initialized&&!self.effects.values().any(|(_,effect)|matches!(effect,Effect::Initialize)){
            self.request("initialize",rpc::initialize(if matches!(self.role,Role::Catalog(_)){"dispatch"}else{"dispatch_side"}),Effect::Initialize,now)?;
        }
        for pending in self.rpc.expired(now){if let Some((session,effect))=self.effects.remove(&pending.call){
            if matches!(effect,Effect::Resume|Effect::Read|Effect::Get(_))&&session!=self.binding.session {
                if let Effect::Get(call)=effect{events.push(Event::Reply{call,outcome:Outcome::Error("destination_changed: The agent conversation changed.".into())});}continue
            }
            if matches!(effect,Effect::QueueList(..)|Effect::QueueChange(..)){let message=if matches!(effect,Effect::QueueList(..)|Effect::QueueChange(_,QueueAction::Steered)){"The native queue did not respond in time."}else{"uncertain: Codex did not answer in time. Check its queue and the conversation before repeating this."};
                self.queued(effect,session,Err(rpc::Failure{code:None,message:message.into()}),now,&mut events)?;continue}
            match effect{Effect::Limits(call)=>events.push(self.limited(call,Some("The agent did not report its limits in time.".into()))),
                Effect::Direct(call,_)=>events.push(unanswered(call)),
                Effect::Model(call,..)=>events.push(Event::Reply{call,outcome:Outcome::Error(self.unconfirmed().into())}),
                Effect::Get(call)|Effect::User(call,_)=>events.push(Event::Reply{call,outcome:Outcome::Error("The side agent did not respond in time.".into())}),Effect::Catalog(..)=>{self.catalog=Some(Err("The native model catalog did not respond in time.".into()));self.catalog_pending=false;},_=>return Err(io::ErrorKind::TimedOut.into())}}}
        match self.channel.as_mut().ok_or(io::ErrorKind::NotConnected)?.step()? {
            Some(Io::Written{tag,count,complete})=>{
                if let Some((call,interaction,mut partial))=self.answers.remove(&tag){
                    partial|=count>0;
                    if complete {
                        self.resolved(&interaction);
                        events.push(Event::Value{chat:self.binding.chat,value:self.value.clone()});
                        events.push(Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatSent{written:true,uncertain:false,reason:None}.encoded())});
                    }else{self.answers.insert(tag,(call,interaction,partial));}
                }
            }
            Some(Io::Connected)=>{let endpoint=self.endpoint.as_ref().ok_or(io::ErrorKind::InvalidData)?;let channel=self.channel.as_mut().unwrap();self.peer=endpoint.verify(&self.binding.process,channel,&self.tape,&self.section)?;self.private=match &self.peer{Some(peer)=>endpoint.private(peer,&self.tape,&self.section)?,None=>false};let handshake=self.socket.as_ref().unwrap().handshake(&endpoint.host,&endpoint.target).map_err(|_|io::ErrorKind::InvalidData)?;channel.send(0,handshake)?;},
            Some(Io::Stdout(bytes))=>{
                if self.socket.is_none(){let mut values=Vec::new();self.lines.feed(&bytes,|_,value|values.push(value));self.lines.check()?;for value in values{self.incoming(value,now,&mut events)?;}if let Some(side)=self.role.side_mut()&&side.call.is_some(){side.held.append(&mut events);}return Ok(events)}
                enum Came{Ready,Message(Vec<u8>),Ping(Vec<u8>),Closed}
                let mut came=Vec::new();self.socket.as_mut().unwrap().feed(&bytes,|event|{came.push(match event{websocket::Event::Ready=>Came::Ready,websocket::Event::Message{bytes,..}=>Came::Message(bytes.into()),websocket::Event::Ping(bytes)=>Came::Ping(bytes.into()),websocket::Event::Pong(_)=>return Ok(()),websocket::Event::Close(_)=>Came::Closed});Ok(())}).map_err(|_|io::ErrorKind::InvalidData)?;
                for event in came {match event{
                    Came::Ready=>self.request("initialize",rpc::initialize("dispatch-diff-view"),Effect::Initialize,now)?,
                    Came::Message(bytes)=>self.incoming(json::read(&bytes)?,now,&mut events)?,
                    Came::Ping(bytes)=>{let mask=entropy(&self.tape,&self.section)?;self.channel.as_mut().unwrap().send(0,websocket::frame(10,&bytes,mask,4_194_304).map_err(|_|io::ErrorKind::InvalidData)?)?;},
                    Came::Closed=>return Err(io::ErrorKind::ConnectionAborted.into()),
                }}
            }
            Some(Io::Eof{stderr:false})|Some(Io::Exit{..})=>{if let Some(socket)=&self.socket{socket.finish().map_err(|_|io::ErrorKind::InvalidData)?;}else{self.lines.finish()?;}return Err(io::ErrorKind::ConnectionAborted.into())},_=>{},
        }Ok(events)
    }
    #[cfg(test)]
    pub(super) fn __closing(binding:Binding,channel:Channel,call:u64)->Self{
        let section=format!("chat/codex/{}",binding.chat);let mut connection=Self::with(binding,ChatValue::default(),Role::Borrowed,Tape::default(),section,0);
        connection.channel=Some(channel);connection.closed=true;connection.waiting.push_back(call);connection
    }
    pub(super) fn fail_open(&mut self,reason:String){if let Some(side)=self.role.side_mut().filter(|side|side.call.is_some()){side.failure=Some(reason);}}
    pub fn begin_close(&mut self)->io::Result<()> {
        if self.catalog_pending {self.catalog=Some(Err("The native model catalog disconnected.".into()));self.catalog_pending=false;}
        self.closed=true;self.ready=false;if let Some(channel)=&mut self.channel{channel.begin_close()?;}Ok(())
    }
    pub fn finished(&mut self)->io::Result<bool>{
        self.open()?;
        if let Some(channel)=&mut self.channel{if self.closed{channel.begin_close()?;}if !channel.finished()?{return Ok(false)}}
        if let Some(open)=self.role.opening_mut(){return open.finish()}Ok(true)
    }
    pub fn end(&mut self)->io::Result<Vec<Event>>{
        if self.socket.is_none()&&!self.finished()?{return Err(io::ErrorKind::WouldBlock.into())}
        if let Some(channel)=&mut self.channel{channel.end()?;}
        Ok(self.abandon())
    }
    /// Closed without its channel: every pending call is answered once; a channel still held is only dropped.
    pub fn abandon(&mut self)->Vec<Event>{
        if self.catalog_pending {self.catalog=Some(Err("The native model catalog disconnected.".into()));self.catalog_pending=false;}
        self.closed=true;self.ready=false;
        let mut events=Vec::new();if let Some(side)=self.role.side_mut(){
            if let Some(call)=side.call.take(){events.push(Event::Reply{call,outcome:Outcome::Error(side.failure.take().unwrap_or_else(||"The side agent disconnected before opening.".into()))});}
            if let Some(call)=side.close.take(){events.push(Event::Reply{call,outcome:Outcome::Ok(Vec::new())});}
        }for (call,_,partial) in std::mem::take(&mut self.answers).into_values(){events.push(Event::Reply{call,outcome:Outcome::Ok(messages::api::ChatSent{written:false,uncertain:partial,reason:Some("The native question reply was not completely written.".into())}.encoded())});}
        self.questions=Default::default();self.value.interactions.clear();
        for (call,_) in self.untold.drain(..){events.push(Event::Reply{call,outcome:Outcome::Error("not_ready: Codex's App Server ended before the message was sent.".into())});}
        let unavailable=if matches!(self.role,Role::Borrowed){"unavailable: No verified harness is bound to this terminal"}else{"The side agent disconnected."};
        for call in self.waiting.drain(..){events.push(Event::Reply{call,outcome:Outcome::Error(unavailable.into())})}
        for pending in self.rpc.close(){if let Some((_,effect))=self.effects.remove(&pending.call){
            if let Effect::Limits(call)=effect{events.push(self.limited(call,Some(unavailable.into())));continue}
            if let Effect::Direct(call,_)=effect{events.push(unanswered(call));continue}
            let (call,reason)=match effect{Effect::Get(call)=>(call,unavailable),Effect::Model(call,..)=>(call,self.unconfirmed()),Effect::User(call,_)=>(call,"The side agent disconnected."),Effect::QueueChange(call,QueueAction::Steered)=>(call,"removed: The native queue disconnected before sending could be confirmed."),Effect::QueueChange(call,_)=>(call,"uncertain: Codex disconnected before it answered. Check its queue and the conversation before repeating this."),_=>continue};
            events.push(Event::Reply{call,outcome:Outcome::Error(reason.into())});
        }}events
    }
}

#[cfg(test)]
#[path="connection.test.rs"]
mod tests;

#[cfg(test)]
#[path="connection.owned.test.rs"]
mod owned_tests;
