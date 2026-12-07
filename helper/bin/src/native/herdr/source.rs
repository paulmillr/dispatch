//! The existing pure driver borrows Native's model; this owner supplies verified, captured physical IO.
use super::{config::Config,endpoint::{self,Endpoint},transport::{Transport,Event as Io}};
use crate::{tape::Tape,process::{self,observed::Observed}};
use mux::{Model,control::{Context,Effect,Failure},herdr::{drive,watch}};
use std::{collections::{BTreeMap,BTreeSet,VecDeque},io,os::fd::RawFd};

enum Host {Api(drive::Host),Watch(watch::Host)}
impl From<drive::Host> for Host{fn from(value:drive::Host)->Self{Self::Api(value)}}
impl From<watch::Host> for Host{fn from(value:watch::Host)->Self{Self::Watch(value)}}
type Result=std::result::Result<drive::Mutation,Failure>;
struct Frame<'a>{model:&'a mut Model,serial:&'a mut u64,effects:&'a mut Vec<Effect<Host>>,completed:&'a mut Vec<(u64,Result)>}
impl Context<Result,Host> for Frame<'_>{
    fn model(&mut self)->&mut Model{self.model}
    fn emit(&mut self,value:Host)->u64{
        *self.serial=self.serial.checked_add(1).expect("Herdr physical identity exhausted");
        let token=*self.serial;self.effects.push(Effect{token,value});token
    }
    fn finish(&mut self,call:u64,value:Result){self.completed.push((call,value));}
}
enum Job {
    /// An api connection (a snapshot or the events.subscribe); `replied`: its first line came.
    Api{replied:bool},
    Query{call:u64,reply:Option<Vec<u8>>},
    Input{call:u64,checked:Option<(u16,messages::api::SshProcess,messages::api::SshProcess)>,reply:Option<Vec<u8>>,written:usize},
    Process{pane:u16,reply:Option<Vec<u8>>},
    Read{watch:u64,reply:Option<Vec<u8>>},
    Stream{watch:u64,close:Option<u64>,connected:bool},
}
struct Write {watch:u64,resource:u64,length:usize,written:usize}
pub(super) struct Source {
    id:u64,config:Config,endpoint:Endpoint,tape:Tape,transport:Transport,
    driver:drive::Driver<Result>,serial:u64,effects:Vec<Effect<Host>>,completed:Vec<(u64,Result)>,
    jobs:BTreeMap<u64,Job>,sockets:BTreeMap<u64,(u64,u64,u32)>,pending:BTreeMap<u64,Vec<u8>>,failures:BTreeMap<u64,String>,writes:BTreeMap<u64,Write>,events:VecDeque<drive::Event>,
    processes:BTreeMap<u16,process::Snapshot>,queries:BTreeMap<u64,std::result::Result<Vec<u8>,String>>,
    wake:BTreeMap<Option<u64>,u64>,ending:bool,lost:bool,pub error:Option<String>,
    /// Every request's reply deadline: upstream Herdr rpc.rs bounds each request at three seconds, a held server included.
    now:u64,bounds:BTreeMap<u64,u64>,
    /// Panes whose process to inspect: a background request (upstream Order::Background), one at a time.
    inspections:BTreeSet<u16>,
    /// Panes whose last process inspection failed: tried again with the known ones' refresh (controller REINSPECT), not
    /// every round (each try is a verified connection of its own to herdr).
    unknown:BTreeSet<u16>,
    /// The pane inspected last: the next is the queued one after it (`due`).
    inspected:Option<u16>,
    /// Each job's stream (`name`) and how many each subject started.
    names:BTreeMap<u64,String>,counts:BTreeMap<String,u64>,
}
/// The queued pane to inspect now: upstream Herdr rpc.rs pump sends one request at a time and a background one only
/// when no other waits, so an inspection starts only while no request is open (an event stream is none, nor an api
/// connection that replied: upstream's events.subscribe leaves its pending request at its reply). In turn after `last`, as
/// upstream's queue keeps its order: every observation queues every pane again, and the lowest first would inspect only
/// the first few of a server with many panes, never a new one (no agent in it is ever found).
fn due(jobs:&BTreeMap<u64,Job>,queued:&BTreeSet<u16>,last:Option<u16>)->Option<u16>{
    if jobs.values().any(|job|!matches!(job,Job::Stream{..}|Job::Api{replied:true})){return None}
    use std::ops::Bound::{Excluded,Unbounded};
    last.and_then(|last|queued.range((Excluded(last),Unbounded)).next()).or_else(||queued.first()).copied()
}
impl Source {
    pub fn new(id:u64,backend:u16,config:Config,endpoint:Endpoint,tape:Tape,model:&mut Model,now:u64)->Self{
        let mut serial=0;let mut effects=Vec::new();let mut completed=Vec::new();
        let driver=drive::Driver::new(id,backend,now,&mut Frame{model,serial:&mut serial,effects:&mut effects,completed:&mut completed});
        Self{id,config,endpoint,transport:Transport::new(tape.clone(),format!("native/herdr/{id}/channel")),tape,driver,serial,effects,completed,jobs:BTreeMap::new(),sockets:BTreeMap::new(),pending:BTreeMap::new(),failures:BTreeMap::new(),writes:BTreeMap::new(),events:VecDeque::new(),processes:BTreeMap::new(),queries:BTreeMap::new(),wake:BTreeMap::new(),ending:false,lost:false,error:None,now,bounds:BTreeMap::new(),inspections:BTreeSet::new(),unknown:BTreeSet::new(),inspected:None,names:BTreeMap::new(),counts:BTreeMap::new()}
    }
    pub fn active(&self)->bool{!self.ending}
    pub fn ready(&self)->bool{self.active()&&self.driver.ready()}
    pub fn process(&self,pane:u16)->Option<&process::Snapshot>{self.processes.get(&pane).filter(|_|self.active()&&!self.driver.adapter().ended(pane))}
    /// Its last process inspection failed (`unknown`).
    pub fn unknown(&self,pane:u16)->bool{self.unknown.contains(&pane)}
    /// Retained pane.process_info is a read on the same authenticated API transport.
    pub fn inspect(&mut self,pane:u16){
        if self.ending||self.jobs.values().any(|job|matches!(job,Job::Process{pane:id,..} if *id==pane)){return}
        self.inspections.insert(pane);self.pump();
    }
    fn pump(&mut self){
        let Some(pane)=due(&self.jobs,&self.inspections,self.inspected).filter(|_|!self.ending)else{return};self.inspections.remove(&pane);self.inspected=Some(pane);
        let Some(key)=self.driver.adapter().name(pane)else{return self.pump()};
        let mut quoted=Vec::new();mux::json::string(&mut quoted,key.as_bytes());
        self.serial=self.serial.checked_add(1).expect("Herdr process request identity exhausted");let token=self.serial;
        let name=self.name(token,format!("process/{pane}"));
        let mut bytes=format!("{{\"id\":\"{name}\",\"method\":\"pane.process_info\",\"params\":{{\"pane_id\":").into_bytes();bytes.extend(quoted);bytes.extend(b"}}");
        self.pending.insert(token,bytes);self.connect(token,Job::Process{pane,reply:None},true);
    }

    pub fn input(&mut self,call:u64,pane:u16,agent:&messages::api::SshProcess,input:super::Input<'_>)->io::Result<()> {
        if self.ending{return Err(io::ErrorKind::BrokenPipe.into())}
        let owner=self.processes.get(&pane).ok_or(io::ErrorKind::NotFound)?.process.clone();
        self.send_input(call,pane,Some((pane,agent.clone(),owner)),input)
    }
    /// A view already owns the terminal: paste follows its current program, unlike an agent-addressed chat input.
    pub fn paste(&mut self,call:u64,pane:u16,text:&str)->io::Result<()> {
        self.send_input(call,pane,None,super::Input::Paste(text))
    }
    fn send_input(&mut self,call:u64,pane:u16,checked:Option<(u16,messages::api::SshProcess,messages::api::SshProcess)>,input:super::Input<'_>)->io::Result<()> {
        if self.ending{return Err(io::ErrorKind::BrokenPipe.into())}
        let pane_id=self.driver.adapter().name(pane).ok_or(io::ErrorKind::NotFound)?.to_owned();
        let (method,field,text)=match input {
            super::Input::Paste(text)=>("pane.send_input","text",text),
            super::Input::Key(key)=>("pane.send_keys","keys",match key {term::Key::Enter=>"Enter",term::Key::Escape=>"Escape",term::Key::Up=>"Up",term::Key::Down=>"Down",term::Key::Left=>"Left",term::Key::Right=>"Right",_=>return Err(io::ErrorKind::Unsupported.into())}),
        };
        self.serial=self.serial.checked_add(1).expect("Herdr input identity exhausted");let token=self.serial;
        let name=self.name(token,"input".into());
        let mut bytes=format!("{{\"id\":\"{name}\",\"method\":\"{method}\",\"params\":{{\"pane_id\":").into_bytes();
        mux::json::string(&mut bytes,pane_id.as_bytes());bytes.extend(format!(",\"{field}\":").bytes());
        if field=="keys"{bytes.push(b'[')}mux::json::string(&mut bytes,text.as_bytes());if field=="keys"{bytes.push(b']')}bytes.extend(b"}}");
        self.pending.insert(token,bytes);self.connect(token,Job::Input{call,checked,reply:None,written:0},true);Ok(())
    }

    /// An owned read uses the same authenticated endpoint and drains its original transport job.
    pub fn query(&mut self,call:u64,method:&str,params:&[u8])->io::Result<()> {
        if self.ending{return Err(io::ErrorKind::BrokenPipe.into())}
        if self.queries.contains_key(&call)||self.jobs.values().any(|job|matches!(job,Job::Query{call:id,..} if *id==call)){return Err(io::ErrorKind::AlreadyExists.into())}
        self.serial=self.serial.checked_add(1).expect("Herdr query identity exhausted");let token=self.serial;
        let name=self.name(token,"query".into());
        let mut bytes=format!("{{\"id\":\"{name}\",\"method\":\"{method}\",\"params\":{{").into_bytes();bytes.extend(params);bytes.extend(b"}}");
        self.pending.insert(token,bytes);self.connect(token,Job::Query{call,reply:None},true);Ok(())
    }
    pub fn queried(&mut self,call:u64)->Option<std::result::Result<Vec<u8>,String>>{self.queries.remove(&call)}
    pub fn identity(&self,pid:u32,section:&str)->io::Result<process::Snapshot>{
        Observed::new(self.tape.clone(),format!("native/herdr/{}/{section}",self.id)).member(&self.endpoint.server,pid)
    }
    pub fn endpoint(&self)->&Endpoint{&self.endpoint}
    pub fn earlier(&self,call:u64)->bool{self.driver.earlier(call)}
    pub fn relocating(&self)->bool{self.driver.relocating()}
    pub fn restorable(&self,pane:u16)->bool{self.driver.restorable(pane)}
    pub fn adapter(&self)->&mux::herdr::Herdr{self.driver.adapter()}
    pub fn adapter_mut(&mut self)->&mut mux::herdr::Herdr{self.driver.adapter_mut()}
    pub fn terminal(&mut self,command:mux::Command<'_>,model:&mut Model)->io::Result<Vec<mux::Out>>{
        use mux::Adapter;
        let mut output=Vec::new();self.driver.adapter_mut().command(model,command,&mut output).map_err(|e|io::Error::new(match e{mux::Error::Unknown=>io::ErrorKind::NotFound,mux::Error::Unsupported=>io::ErrorKind::Unsupported,mux::Error::Malformed=>io::ErrorKind::InvalidData},format!("Herdr terminal: {e:?}")))?;Ok(output)
    }
    pub fn frame(&mut self,pane:u16,bytes:&[u8],model:&mut Model)->io::Result<()>{
        use mux::Adapter;
        let mut output=Vec::new();self.driver.adapter_mut().receive(model,mux::Channel::Pane(pane),bytes,&mut output).map_err(|e|io::Error::new(io::ErrorKind::InvalidData,format!("Herdr frame: {e:?}")))?;
        if !output.is_empty(){return Err(io::ErrorKind::InvalidData.into())}
        let frame=mux::json::parse(bytes).map_err(|_|io::Error::from(io::ErrorKind::InvalidData))?;
        let frame=frame.root();
        // The server is gone, not one pane in a live tree. Keep the layout and
        // disconnected terminals until a verified replacement owns this socket.
        if frame.get("type").and_then(|v|v.str())==Some("terminal.closed")
            &&frame.get("reason").and_then(|v|v.str())==Some("server is shutting down"){self.stop(drive::Event::Lost);}
        Ok(())
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.transport.descriptors()}
    pub fn deadline(&self)->Option<u64>{self.wake.values().chain(self.bounds.iter().filter(|(token,_)|!self.failures.contains_key(token)).map(|(_,at)|at)).copied().min()}
    pub fn take(&mut self)->Vec<(u64,Result)>{std::mem::take(&mut self.completed)}
    pub fn end(&mut self){self.stop(drive::Event::End)}
    /// Whether the server itself went away (not an orderly end): its last tree is kept.
    pub fn lost(&self)->bool{self.lost}
    /// A lost source still ends (Controller: another server owns its socket); nothing else stops it twice.
    fn stop(&mut self,event:drive::Event){if !self.ending||self.lost&&event==drive::Event::End{self.ending=true;self.inspections.clear();self.lost=event==drive::Event::Lost;self.events.push_back(event);for (&token,job) in &self.jobs{if matches!(job,Job::Query{..}|Job::Process{..}|Job::Read{..}){if let Err(error)=self.transport.close(token){self.error=Some(error.to_string());}}}}}
    pub fn finished(&self)->bool{self.ending&&self.driver.settled()&&self.jobs.is_empty()}
    /// Scroll `pane`'s history to `offset` rows back from the bottom: the position is the asked one from now (Herdr::seek).
    pub fn seek(&mut self,call:u64,pane:u16,offset:u64,model:&mut Model){
        self.driver.adapter_mut().seek(pane,offset);
        self.submit(call,drive::Plan::Seek{pane,offset},model);
    }
    pub fn submit(&mut self,call:u64,plan:drive::Plan,model:&mut Model){
        self.driver.submit(call,plan,|result|result,&mut Frame{model,serial:&mut self.serial,effects:&mut self.effects,completed:&mut self.completed});
    }
    fn result(&mut self,watch:u64,token:u64,output:watch::Output){self.events.push_back(drive::Event::Observe{watch,event:watch::Event::Result{token,output}});}
    fn path(&self,token:u64)->io::Result<std::path::PathBuf>{if matches!(self.jobs.get(&token),Some(Job::Stream{..})){self.config.binary()}else{Ok(self.config.socket.clone())}}
    fn failed(&mut self,token:u64,error:io::Error,section:&str){
        self.finished_job(token,Some(error.to_string()));
        // A transport failure alone is recoverable; an exited or replaced owner is not.
        let observed=Observed::new(self.tape.clone(),format!("{section}/owner"));
        match observed.sample(self.endpoint.server.pid){
            Ok(server)if server.process!=self.endpoint.server||observed.uid().is_ok_and(|uid|server.uid!=uid)=>self.stop(drive::Event::Lost),
            Err(error)if error.kind()==io::ErrorKind::NotFound=>self.stop(drive::Event::Lost),
            _=>{},
        }
    }
    /// A job's stream, the same whatever order other jobs started in (spec: a capture is independent streams, ordered
    /// only within one): its subject (the kind of job; the pane or watch it serves), numbered within that subject. Its
    /// sections and its request's id are named by it, never by the token every effect of the driver draws from.
    fn name(&mut self,token:u64,subject:String)->String{
        let count=self.counts.entry(subject.clone()).or_default();*count+=1;
        let name=format!("{subject}/{count}");self.names.insert(token,name.clone());name
    }
    fn section(&self,token:u64,what:&str)->String{format!("native/herdr/{}/{what}/{}",self.id,self.names.get(&token).map_or("none",String::as_str))}
    fn connect(&mut self,token:u64,job:Job,lines:bool){
        if !matches!(job,Job::Stream{..}){self.bounds.insert(token,self.now.saturating_add(3000));}
        if !self.names.contains_key(&token){
            let subject=match &job{Job::Api{..}=>"api".into(),Job::Read{watch,..}=>format!("read/{watch}"),Job::Stream{watch,..}=>format!("stream/{watch}"),
                Job::Query{..}=>"query".into(),Job::Input{..}=>"input".into(),Job::Process{pane,..}=>format!("process/{pane}")};
            self.name(token,subject);
        }
        self.jobs.insert(token,job);
        if self.ending{self.finished_job(token,Some("Herdr source ended.".into()));return}
        let path=match self.path(token){Ok(path)=>path,Err(error)=>{self.finished_job(token,Some(error.to_string()));return}};
        let section=self.section(token,"auth");
        match super::endpoint::socket(&self.tape,&section,&path){
            Ok(socket)=>{
                if !matches!(self.jobs.get(&token),Some(Job::Stream{..}))&&(socket.0,socket.1)!=(self.endpoint.device,self.endpoint.inode){
                    self.finished_job(token,Some("Herdr socket changed.".into()));self.end();return
                }
                self.sockets.insert(token,socket);
            },
            Err(error)=>{if endpoint::revoked(&error){self.end();}self.failed(token,error,&section);return},
        }
        let name=self.names[&token].clone();
        if let Err(error)=self.transport.connect(token,&name,&path,lines.then_some(32*1024*1024)){
            self.failed(token,error,&section);
        }
    }
    fn finished_job(&mut self,token:u64,error:Option<String>){
        let Some(job)=self.jobs.remove(&token)else{return};
        let name=self.names.remove(&token).unwrap_or_default();
        self.pending.remove(&token);self.bounds.remove(&token);
        self.sockets.remove(&token);
        let error=error.or_else(||self.failures.remove(&token));
        match job{
            Job::Query{call,reply}=>{
                let result=(||->std::result::Result<Vec<u8>,String>{
                    if let Some(error)=error{return Err(error)}let bytes=reply.ok_or("Herdr query closed before its reply.")?;
                    let json=mux::json::parse(&bytes).map_err(|_|"Herdr query reply is invalid.")?;let row=json.root();
                    for name in ["id","result","error"]{if row.array().step_by(2).filter(|key|key.str()==Some(name)).count()>1{return Err("Duplicate Herdr query reply fields.".into())}}
                    if row.get("id").and_then(|v|v.str())!=Some(name.as_str())||row.get("error").is_some()||row.get("result").is_none(){return Err("Herdr query was not confirmed.".into())}
                    Ok(bytes)
                })();self.queries.insert(call,result);
            },
            Job::Api{..}=>self.events.push_back(drive::Event::Finished{token,error}),
            Job::Input{call,reply,written,..}=>{
                let result=(||->std::result::Result<drive::Mutation,Failure>{
                    let attempted=written>0||reply.is_some();
                    let failed=|message:String|Failure{code:if attempted{"uncertain"}else{"herdr"}.into(),message};
                    if let Some(error)=error{return Err(failed(error))}
                    let bytes=reply.ok_or_else(||failed("Herdr input closed before its reply.".into()))?;
                    let json=mux::json::parse(&bytes).map_err(|_|failed("Herdr input returned an invalid reply.".into()))?;let row=json.root();
                    if row.get("id").and_then(|value|value.str())!=Some(name.as_str()){return Err(failed("Herdr input reply belongs to another request.".into()))}
                    for name in ["id","result","error"] {if row.array().step_by(2).filter(|key|key.str()==Some(name)).count()>1{return Err(failed("Herdr input returned duplicate reply fields.".into()))}}
                    if row.get("error").is_some_and(|error|error.kind()==mux::json::Kind::Object){return Err(failed("Herdr rejected the checked input.".into()))}
                    if row.get("result").is_none(){return Err(failed("Herdr input did not confirm its result.".into()))}Ok(drive::Mutation::Done)
                })();self.completed.push((call,result));
            },

            Job::Process{pane,reply}=>{
                let parsed=(||->Option<process::Snapshot>{
                    if error.is_some(){return None}let bytes=reply?;let json=mux::json::parse(&bytes).ok()?;let row=json.root();
                    if row.get("id")?.str()!=Some(name.as_str())||row.get("error").is_some(){return None}
                    let result=row.get("result")?;if result.get("type")?.str()!=Some("pane_process_info"){return None}
                    let row=result.get("process_info")?;
                    if row.get("pane_id")?.str()!=self.driver.adapter().name(pane){return None}
                    let pid=u32::try_from(row.get("shell_pid")?.u64()?).ok()?;
                    // Upstream bindings::identify reads the controlling tty from the kernel, not Herdr's JSON.
                    self.identity(pid,&format!("process/{pane}")).ok()
                })();
                if let Some(process)=parsed{self.processes.insert(pane,process);self.unknown.remove(&pane);}else{self.processes.remove(&pane);self.unknown.insert(pane);}
            },
            Job::Read{watch,reply}=>self.result(watch,token,watch::Output::Read(error.map_or_else(||reply.ok_or("Herdr read closed before its reply".into()),Err))),
            Job::Stream{watch,connected:false,..}=>self.result(watch,token,watch::Output::Connected(Err(error.unwrap_or("Herdr observer closed before connection verification".into())))),
            Job::Stream{watch,close:Some(call),..}=>self.result(watch,call,watch::Output::Closed),
            Job::Stream{watch,close:None,..}=>{
                self.events.push_back(drive::Event::Observe{watch,event:watch::Event::Closed(token)});
            },
        }
        let writes=self.writes.iter().filter_map(|(&call,write)|(write.resource==token).then_some(call)).collect::<Vec<_>>();
        for call in writes{if let Some(write)=self.writes.remove(&call){self.result(write.watch,call,watch::Output::Written(watch::Progress::Failed("Herdr stream closed before its write completed".into())));}}
    }
    fn effects(&mut self){
        for effect in std::mem::take(&mut self.effects){match effect.value{
            Host::Api(host)=>{debug_assert_eq!(host.source,self.id);match host.request{
                drive::Request::Api(bytes)=>{
                    self.pending.insert(effect.token,bytes);
                    self.connect(effect.token,Job::Api{replied:false},true);
                },
                drive::Request::Cancel(token)=>{if let Err(error)=self.transport.close(token){self.error=Some(error.to_string());}},
                drive::Request::Wake(now)=>{self.wake.insert(None,now);},
                drive::Request::Unavailable(error)=>self.error=Some(error),
            }},
            Host::Watch(host)=>{debug_assert_eq!(host.source,self.id);match host.request{
                watch::Request::Connect(_)=>self.connect(effect.token,Job::Stream{watch:host.watch,close:None,connected:false},false),
                watch::Request::Write{resource,length}=>{
                    let bytes=self.driver.data(host.watch,effect.token).to_vec();
                    if bytes.len()!=length{self.result(host.watch,effect.token,watch::Output::Written(watch::Progress::Failed("Herdr write offer changed".into())));continue}
                    match self.transport.send(resource,effect.token,bytes){
                        Ok(())=>{self.writes.insert(effect.token,Write{watch:host.watch,resource,length,written:0});},
                        Err(error)=>self.result(host.watch,effect.token,watch::Output::Written(watch::Progress::Failed(error.to_string()))),
                    }
                },
                watch::Request::Read{bytes,..}=>{self.pending.insert(effect.token,bytes);self.connect(effect.token,Job::Read{watch:host.watch,reply:None},true);},
                watch::Request::Close(resource)=>{
                    if let Some(Job::Stream{close,..})=self.jobs.get_mut(&resource){*close=Some(effect.token);if let Err(error)=self.transport.close(resource){self.error=Some(error.to_string());}}
                    else{self.result(host.watch,effect.token,watch::Output::Closed);}
                },
                watch::Request::Wake(now)=>{self.wake.insert(Some(host.watch),now);},
                watch::Request::Fallback{..}=>{},
                watch::Request::Unavailable{error,..}=>self.error=Some(error),
            }},
        }}
    }
    fn connected(&mut self,token:u64,peer:messages::api::SshProcess)->io::Result<()> {
        let section=self.section(token,"auth");
        let expected=*self.sockets.get(&token).ok_or(io::ErrorKind::InvalidData)?;
        let binary=matches!(self.jobs.get(&token),Some(Job::Stream{..}));let path=self.path(token)?;
        // A request's connection (one each) whose peer is the server this endpoint verified in full, on the same socket
        // file as connected: its pid, executable and start come from the peer's credentials, so nothing about it is
        // read again (every request re-read the server's process and arguments: ~250 reads a second with many panes).
        let known=!binary&&peer==self.endpoint.server&&(expected.0,expected.1)==(self.endpoint.device,self.endpoint.inode)&&path==self.endpoint.path;
        let endpoint=if known{Ok(self.endpoint.clone())}else{Endpoint::verify(&self.tape,&section,&path,&self.config.program,&peer,expected,(!binary).then_some(&self.endpoint))};
        if endpoint.as_ref().is_err_and(endpoint::revoked){self.end();}let endpoint=endpoint?;
        if binary{
            if endpoint.server!=self.endpoint.server{self.end();return Err(io::ErrorKind::PermissionDenied.into())}
            let verified=Endpoint::verify(&self.tape,&section,&self.config.socket,&self.config.program,&peer,(self.endpoint.device,self.endpoint.inode,expected.2),Some(&self.endpoint));
            if verified.as_ref().is_err_and(endpoint::revoked){self.end();}verified?;
        }else{self.endpoint=endpoint;}
        self.transport.accept(token)?;
        if let Some(Job::Stream{watch,connected,..})=self.jobs.get_mut(&token){
            *connected=true;let watch=*watch;self.result(watch,token,watch::Output::Connected(Ok(token)));
        }else if let Some(mut bytes)=self.pending.remove(&token){
            if let Some(Job::Input{checked:Some((pane,agent,owner)),..})=self.jobs.get(&token){
                let observed=Observed::new(self.tape.clone(),self.section(token,"input"));
                let uid=observed.uid()?;let shell=observed.sample(owner.pid)?;let process=observed.sample(agent.pid)?;
                if self.processes.get(pane).is_none_or(|current|current.process!=*owner)||shell.process!=*owner||process.process!=*agent
                    ||shell.uid!=uid||process.uid!=uid||shell.tty==0||process.tty!=shell.tty||process.group!=shell.foreground||process.foreground!=shell.foreground
                    ||!process::descendant_with(agent,owner,uid,|pid|observed.sample(pid))?{return Err(io::ErrorKind::PermissionDenied.into())}
                if observed.sample(owner.pid)?!=shell||observed.sample(agent.pid)?!=process{return Err(io::ErrorKind::NotFound.into())}
            }
            if bytes.last()!=Some(&b'\n'){bytes.push(b'\n')}
            self.transport.send(token,0,bytes)?;
        }
        Ok(())
    }
    pub fn step(&mut self,now:u64,model:&mut Model)->io::Result<()> {
        self.now=now;
        let expired=self.bounds.iter().filter_map(|(&token,&at)|(at<=now&&!self.failures.contains_key(&token)).then_some(token)).collect::<Vec<_>>();
        for token in expired{self.failures.insert(token,"Herdr did not answer in time.".into());self.transport.close(token)?;}
        let due=self.wake.iter().filter_map(|(&watch,&at)|(at<=now).then_some(watch)).collect::<Vec<_>>();
        for watch in due{self.wake.remove(&watch);self.events.push_back(match watch{None=>drive::Event::Tick,Some(watch)=>drive::Event::Observe{watch,event:watch::Event::Tick}});}
        self.effects();
        loop {
        for event in self.transport.step()?{match event{
            Io::Connected{token,peer}=>if let Err(error)=self.connected(token,peer){self.failures.insert(token,error.to_string());self.transport.close(token)?;},
            Io::Bytes{token,bytes}=>{self.bounds.remove(&token);match self.jobs.get_mut(&token){
                Some(Job::Api{replied})=>{*replied=true;self.events.push_back(drive::Event::Line{token,bytes})},
                Some(Job::Query{reply,..})|Some(Job::Read{reply,..})|Some(Job::Process{reply,..})|Some(Job::Input{reply,..})=>{
                    if reply.is_some(){self.failures.insert(token,"Herdr read returned more than one reply".into());self.transport.close(token)?;}
                    else{*reply=Some(bytes);}
                    if matches!(self.jobs.get(&token),Some(Job::Query{..}|Job::Process{..}|Job::Input{..})){self.transport.close(token)?;}
                },
                Some(Job::Stream{watch,..})=>self.events.push_back(drive::Event::Observe{watch:*watch,event:watch::Event::Bytes{resource:token,bytes}}),
                None=>{},
            }},
            Io::Written{token,tag,count,complete}=>{
                if let Some(Job::Input{written,..})=self.jobs.get_mut(&token){*written=written.checked_add(count).ok_or(io::ErrorKind::InvalidData)?;}
                if let Some(write)=self.writes.get_mut(&tag){
                    if token!=write.resource||count>write.length.saturating_sub(write.written){return Err(io::ErrorKind::InvalidData.into())}
                    write.written+=count;
                    if complete{
                        let write=self.writes.remove(&tag).expect("the completed physical write");
                        if write.written!=write.length{return Err(io::ErrorKind::InvalidData.into())}
                        self.result(write.watch,tag,watch::Output::Written(watch::Progress::Written(write.written)));
                    }
                }
            },
            Io::Finished{token,error}=>self.finished_job(token,error),
        }}
            while let Some(event)=self.events.pop_front(){
                let ready=self.driver.ready();
                let result=self.driver.advance(now,event,&mut Frame{model,serial:&mut self.serial,effects:&mut self.effects,completed:&mut self.completed});
                if let Err(error)=result{self.error=Some(format!("Herdr: {error:?}"));}
                else if !ready&&self.driver.ready(){self.error=None;}
            }
            if self.effects.is_empty(){break}
            self.effects();
        }
        self.pump();
        Ok(())
    }
}

#[cfg(test)]
#[path="source.test.rs"]
mod tests;
