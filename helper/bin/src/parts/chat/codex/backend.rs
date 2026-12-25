//! Physical Codex ownership shared by Chat clients; dropping a subscription does not stop accepted agent work.
use super::{connection::{Connection,Direct},native::menu};
fn encoded(value:api::ChatOutcome)->Vec<u8>{let mut bytes=Vec::new();value.write(&mut bytes);bytes}
pub(in crate::parts::chat) struct Input {pub call:u64,pub chat:u32,pub value:menu::Input}
enum Operation {Model(api::ChatModelParams),Command(menu::Reading)}
/// `menu`: a model Codex refused over its App Server, chosen in its own menu instead.
struct State {operation:Operation,walk:menu::Walk,menu:bool}
type Control=super::super::backend::Control<State>;

fn selected(text:&str)->Vec<String>{text.lines().map(str::trim).filter(|line|line.starts_with('›')).map(str::to_owned).collect()}
use crate::{chat::{Binding,Event},parts::{helper::Helper,permission},tape::Tape};
use messages::api::{self,command::Chat};
use std::{cell::RefCell,collections::BTreeMap,io,os::fd::RawFd,rc::Rc,sync::{Arc,RwLock}};

pub struct Codex {
    tape:Tape,
    native:Rc<RefCell<crate::native::Native>>,
    policy:permission::Grants,
    access:Arc<RwLock<()>>,
    connections:BTreeMap<u32,Connection>,
    catalogs:BTreeMap<u32,Connection>,
    events:Vec<Event>,
    discovery:super::discovery::Discovery,
    ending:bool,
    controls:BTreeMap<u32,Control>,
    /// The session a finished /status reported for an unidentified chat (Codex 0.178's panel closes once read): the
    /// chat backend binds from it, once (`take_reported`).
    reported:BTreeMap<u32,String>,
    inputs:Vec<Input>,
    answers:BTreeMap<u64,(Binding,String)>,
    /// Main-conversation messages and Stops Codex refused over its App Server, typed instead.
    typed:std::collections::BTreeSet<u64>,
    /// `DISPATCH_CODEX_INPUT=terminal` in the helper's environment: input is always typed.
    terminal:bool,
    storage:std::path::PathBuf,
}
impl Codex {
    fn context(&self,chat:u32)->Option<&Connection>{self.connections.get(&chat).or_else(||self.catalogs.get(&chat))}
    fn context_mut(&mut self,chat:u32)->Option<&mut Connection>{self.connections.get_mut(&chat).or_else(||self.catalogs.get_mut(&chat))}
    pub fn new(helper:Helper)->Self {
        let native=helper.native();
        Self {tape:helper.tape(),native,policy:helper.policy(),access:helper.access(),connections:BTreeMap::new(),catalogs:BTreeMap::new(),events:Vec::new(),discovery:super::discovery::Discovery::new(helper.tape()),ending:false,controls:BTreeMap::new(),reported:BTreeMap::new(),inputs:Vec::new(),answers:BTreeMap::new(),typed:Default::default(),terminal:helper.codex_terminal(),storage:helper.storage().join("agents")}
    }
    pub(in crate::parts::chat) fn grants(&self)->Vec<crate::hooks::Grant>{
        self.connections.values().filter(|connection|!connection.closed&&connection.ready&&!connection.owned()&&connection.binding.session.is_some()).map(|connection|crate::hooks::Grant{harness:"codex".into(),binding:connection.binding.clone(),sources:std::iter::once(connection.binding.process.clone()).chain(connection.peer.clone()).collect()}).collect()
    }
    pub(in crate::parts::chat) fn owned(&self,chat:u32)->bool{self.connections.get(&chat).is_some_and(Connection::owned)}
    /// Sends the main conversation's message (`text`) or Stop (None) over its App Server; false when it has to be typed.
    pub(in crate::parts::chat) fn tell(&mut self,call:u64,chat:u32,text:Option<(&str,&[api::ChatAttachment],api::ChatMode)>,now:u64)->io::Result<bool> {
        if self.terminal||self.controls.contains_key(&chat){return Ok(false)}
        let Some(connection)=self.connections.get_mut(&chat).filter(|connection|connection.direct())else{return Ok(false)};
        // Codex printed another model in its own menu only just now; its conversation has it a moment later (within 0.4 s in
        // 0.179, although `thread/read` says the old one for up to 20 s). Typed, the TUI names the model itself.
        if text.is_some()&&connection.switching(now){return Ok(false)}
        let direct=match text{Some((text,attachments,mode))=>Direct::Message{text:text.into(),attachments:attachments.to_vec(),steer:mode==api::ChatMode::STEER},None=>Direct::Stop};
        if matches!(direct,Direct::Stop)&&!connection.value.busy {
            // Nothing runs: nothing to stop. Typed, Ctrl-C would be the first half of quitting Codex.
            self.events.push(Event::Reply{call,outcome:api::Outcome::Ok(api::ChatSent{written:true,uncertain:false,reason:None}.encoded())});return Ok(true)
        }
        match connection.tell(call,direct,now){Ok(())=>Ok(true),Err(error) if matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::NotConnected)=>Ok(false),Err(error)=>Err(error)}
    }
    pub(in crate::parts::chat) fn side(&mut self,call:u64,parent:Binding,chat:u32,value:api::ChatValue,question:String,read_only:bool,standalone:bool,now:u64)->io::Result<()> {
        if self.ending||!permission::permits(&self.policy,permission::required("chat.send"))||!permission::permits(&self.policy,api::permission_capability_names::AGENT_SIDE){return Err(io::ErrorKind::PermissionDenied.into())}
        let parent=if standalone {self.verify(&parent)?;parent}else{
        let current=self.connections.get(&parent.chat).filter(|connection|!connection.closed&&connection.ready
            &&connection.binding.process==parent.process&&connection.binding.terminal==parent.terminal
            &&parent.session.as_ref().is_none_or(|session|connection.binding.session.as_ref()==Some(session)))
            .ok_or_else(||io::Error::other("destination_changed: The parent agent conversation changed."))?;
        current.binding.clone()};
        let connection=Connection::side(call,parent,chat,value,question,read_only,self.storage.clone(),self.tape.clone(),self.access.clone(),now)?;
        self.connections.insert(chat,connection);Ok(())
    }
    pub fn bind(&mut self,mut binding:Binding,value:api::ChatValue,now:u64)->io::Result<()> {
        if self.catalogs.get(&binding.chat).is_some_and(|catalog|catalog.binding!=binding){self.cancel(binding.chat);self.catalogs.get_mut(&binding.chat).unwrap().begin_close()?;}
        if let Some(connection)=self.connections.get_mut(&binding.chat) {
            if connection.closed&&connection.binding.process==binding.process&&connection.binding.terminal==binding.terminal {
                binding.session=connection.binding.session.clone();
            }
            if connection.binding!=binding{return Err(io::ErrorKind::AlreadyExists.into())}
            if !connection.closed{return Ok(())}
            if !connection.finished()?{return Err(io::ErrorKind::WouldBlock.into())}
            self.events.extend(connection.end()?);
            self.connections.remove(&binding.chat);
        }
        let chat=binding.chat;let connection=Connection::bind(binding,value,self.tape.clone(),self.access.clone(),now)?;
        self.connections.insert(chat,connection);Ok(())
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.connections.values().chain(self.catalogs.values()).flat_map(Connection::descriptors).chain(self.discovery.descriptors()).collect()}
    pub(in crate::parts::chat) fn scanned(&self,pane:u16,owner:u32,generation:u64)->bool{self.discovery.scanned(pane,owner,generation)}
    pub(in crate::parts::chat) fn discover(&mut self,allowed:bool,known:&[api::SshProcess],now:u64)->io::Result<Option<(Vec<super::discovery::Found>,Vec<api::SshProcess>)>> {
        if !allowed||self.ending {self.discovery.close()}
        let native=&self.native;
        let result=self.discovery.step(||super::discovery::panes(&native.borrow()),known,now)?;
        if allowed&&!self.ending&&self.discovery.closed()&&self.discovery.resume()? {
            return self.discovery.step(||super::discovery::panes(&native.borrow()),known,now)
        }
        Ok(result)
    }
    /// The session a chat's own replacing command (/fork, /clear, /new) left its process in: see discovery::Selected.
    pub(in crate::parts::chat) fn select(&mut self,process:&api::SshProcess,session:Option<(String,bool)>){self.discovery.select(process,session.map(|(session,held)|super::discovery::Selected{session,held}))}
    pub(in crate::parts::chat) fn verify(&self,binding:&Binding)->io::Result<()> {
        let (session,path)=self.current(binding)?;
        if match session {Some(session)=>binding.session.as_ref().is_none_or(|expected|*expected==session),None=>binding.session.is_none()}
            &&match path {Some(path)=>binding.transcript.as_ref().is_none_or(|expected|*expected==path),None=>binding.transcript.is_none()}{Ok(())}
        else{Err(io::Error::other("destination_changed: The agent conversation changed."))}
    }
    /// The session and rollout the binding's process is in now.
    pub(in crate::parts::chat) fn current(&self,binding:&Binding)->io::Result<(Option<String>,Option<std::path::PathBuf>)> {
        use std::os::unix::ffi::OsStrExt;
        let args=crate::value::map(vec![("process",crate::value::bytes(&binding.process.encoded())),("session",binding.session.as_deref().map_or_else(crate::value::null,crate::value::text)),("transcript",binding.transcript.as_ref().map_or_else(crate::value::null,|path|crate::value::bytes(path.as_os_str().as_bytes())))]).encoded();
        let bytes=self.tape.call(&format!("chat/codex/{}/input",binding.chat),"rollout",args,||super::discovery::observe(&binding.process))?;
        super::discovery::identity(&bytes,&binding.process,self.discovery.selected(&binding.process)).map(|(session,path,_)|(session,path))
    }
    /// A command or model change of this backend drives the chat's TUI (the menus it opens are its own).
    /// A walk of the chat's terminal runs and does not wait for the user.
    pub(in crate::parts::chat) fn walking(&self,chat:u32)->bool{self.controls.get(&chat).is_some_and(|control|!control.asked)}
    pub(in crate::parts::chat) fn controlling(&self,chat:u32)->bool{self.controls.contains_key(&chat)}
    pub(in crate::parts::chat) fn take_reported(&mut self,chat:u32)->Option<String>{self.reported.remove(&chat)}
    pub(in crate::parts::chat) fn unidentified(&self)->Vec<Binding>{self.connections.values().filter(|connection|connection.unidentified()).map(|connection|connection.binding.clone()).collect()}
    pub(in crate::parts::chat) fn confirm(&mut self,binding:&Binding,session:Option<String>,now:u64)->io::Result<()>{if let Some(connection)=self.connections.get_mut(&binding.chat).filter(|connection|connection.unidentified()&&connection.binding==*binding)&&connection.confirmed!=session{connection.confirmed=session;if connection.confirmed.is_some(){connection.identify(now)?;}}Ok(())}
    pub(in crate::parts::chat) fn connected(&mut self,chat:u32,now:u64)->io::Result<bool> {
        let Some(connection)=self.connections.get_mut(&chat).filter(|connection|!connection.closed) else{return Ok(false)};
        connection.identify(now)?;Ok(true)
    }
    pub fn catalog_open(&mut self,binding:Binding,value:api::ChatValue,standalone:bool,now:u64)->io::Result<()> {
        if self.ending||!permission::permits(&self.policy,permission::required("chat.open")){return Err(io::ErrorKind::PermissionDenied.into())}
        let chat=binding.chat;
        if let Some(connection)=self.connections.get_mut(&chat){if connection.binding!=binding{return Err(io::Error::other("destination_changed: The agent conversation changed."))}return connection.catalog_open(now)}
        if !standalone{return Err(io::ErrorKind::NotConnected.into())}
        self.verify(&binding)?;
        if let Some(connection)=self.catalogs.get_mut(&chat){
            if connection.binding!=binding||connection.closed{connection.begin_close()?;if !connection.finished()?{return Err(io::ErrorKind::WouldBlock.into())}connection.end()?;self.catalogs.remove(&chat);}
        }
        if !self.catalogs.contains_key(&chat){let connection=Connection::models(binding,value.clone(),self.storage.clone(),self.tape.clone(),self.access.clone(),now)?;self.catalogs.insert(chat,connection);}
        let connection=self.catalogs.get_mut(&chat).unwrap();connection.value=value;connection.catalog_open(now)
    }
    pub fn catalog(&self,chat:u32,model:Option<&str>)->Option<api::ChatCatalog> {
        self.context(chat)?.catalog(model)
    }
    pub fn deadline(&self)->Option<u64>{self.connections.values().chain(self.catalogs.values()).filter_map(Connection::deadline).chain(self.controls.values().filter(|c|!c.waiting).map(|c|c.next)).chain(self.discovery.deadline()).min()}
    /// Commands preserve the TUI's scope decisions. A model goes over the App Server where a message does (`controls`), for
    /// this conversation only: the TUI's menu, the fallback, also saves it as every new chat's default.
    pub fn call(&mut self,call:u64,command:&Chat,attachments:&[api::ChatAttachment],now:u64)->io::Result<bool>{
        if !permission::permits(&self.policy,permission::required("chat.send"))&&!matches!(command,Chat::Get(_)|Chat::Limits(_)){return Err(io::ErrorKind::PermissionDenied.into())}
        let queue=match command {Chat::QueueAdd(p)=>Some(p.chat),Chat::QueueEdit(p)=>Some(p.chat),Chat::QueueOrder(p)=>Some(p.chat),Chat::QueueSend(p)=>Some(p.chat),Chat::QueueHold(p)=>Some(p.chat),Chat::QueueEditing(p)=>Some(p.chat),Chat::QueueResume(p)=>Some(p.chat),_=>None};
        if let Some(chat)=queue {
            if !permission::permits(&self.policy,api::permission_capability_names::AGENT_QUEUE){return Err(io::ErrorKind::PermissionDenied.into())}
            let connection=self.connections.get_mut(&chat).filter(|c|!c.closed&&c.ready).ok_or(io::ErrorKind::NotConnected)?;
            connection.queue_allowed=true;
            if matches!(command,Chat::QueueHold(_)|Chat::QueueEditing(_)|Chat::QueueResume(_)){self.events.push(Event::Reply{call,outcome:api::Outcome::Unsupported});}
            else{connection.queue(call,command,attachments,now)?;}
            return Ok(true)
        }
        let side_allowed=permission::permits(&self.policy,api::permission_capability_names::AGENT_SIDE);
        let (chat,operation)=match command {
            Chat::Get(p)=>{
                if !permission::permits(&self.policy,permission::required("chat.open")){return Err(io::ErrorKind::PermissionDenied.into())}
                self.connections.get_mut(&p.chat).filter(|connection|!connection.closed).ok_or_else(||io::Error::other("unavailable: No verified harness is bound to this terminal"))?.get(call,now)?;return Ok(true)
            }
            Chat::Limits(p)=>{
                if !permission::permits(&self.policy,permission::required("chat.open")){return Err(io::ErrorKind::PermissionDenied.into())}
                let Some(connection)=self.connections.get_mut(&p.chat) else {return Ok(false)};
                if let Some(event)=connection.limits(call,now)?{self.events.push(event);}return Ok(true)
            }
            Chat::SideClose(p)=>{
                if !side_allowed{return Err(io::ErrorKind::PermissionDenied.into())}
                self.connections.get_mut(&p.chat).filter(|connection|connection.owned()).ok_or(io::ErrorKind::NotFound)?.close(call)?;return Ok(true)
            }
            Chat::Send(p) if self.owned(p.chat)=>{
                if !side_allowed{return Err(io::ErrorKind::PermissionDenied.into())}
                self.connections.get_mut(&p.chat).unwrap().send(call,p.text.clone(),attachments,now)?;return Ok(true)
            }
            Chat::Stop(p) if self.owned(p.chat)=>{
                if !side_allowed{return Err(io::ErrorKind::PermissionDenied.into())}
                self.connections.get_mut(&p.chat).unwrap().stop(call,now)?;return Ok(true)
            }
            Chat::Model(p)=>{
                if self.owned(p.chat)&&!side_allowed{return Err(io::ErrorKind::PermissionDenied.into())}
                (p.chat,Operation::Model(p.clone()))
            }
            Chat::Command(p)=>{
                if self.owned(p.chat){return Err(io::Error::other("commands: Owned side commands cannot drive the parent terminal."))}
                let text=p.text.trim();
                if text.split_once(char::is_whitespace).is_some_and(|(name,_)|["/fast","/compact","/init","/stop","/copy","/model","/status"].contains(&name)) {
                    self.events.push(Event::Reply{call,outcome:api::Outcome::Ok(encoded(api::ChatOutcome::Result(api::ChatOutcomeResult{title:"Command arguments".into(),text:"This command does not accept those arguments. Use its listed form.".into(),rejected:true})))});return Ok(true)
                }
                if self.connections.get(&p.chat).is_none_or(|connection|connection.closed||!connection.ready){return Ok(false)}
                let Some(reading)=menu::Reading::new(text)else{return Ok(false)};
                (p.chat,Operation::Command(reading))
            }
            Chat::Answer(p) if self.connections.get(&p.chat).is_some_and(|connection|connection.question(&p.interaction))=>{
                if self.owned(p.chat)&&!side_allowed{return Err(io::ErrorKind::PermissionDenied.into())}
                if self.answers.values().any(|(binding,id)|binding.chat==p.chat&&id==&p.interaction){return Err(io::ErrorKind::AlreadyExists.into())}
                let connection=self.connections.get_mut(&p.chat).unwrap();
                if let Some(text)=connection.submission(p)? {
                    let binding=connection.binding.clone();
                    if connection.owned(){connection.send(call,text,&[],now)?;}else{self.inputs.push(Input{call,chat:p.chat,value:menu::Input::Submit(text,false)});}
                    self.answers.insert(call,(binding,p.interaction.clone()));
                }else{connection.answer(call,p)?;}
                return Ok(true)
            }
            Chat::Answer(p)=>{
                let control=self.controls.get_mut(&p.chat).ok_or(io::ErrorKind::NotFound)?;
                if !control.asked{return Err(io::Error::other("question: The native question changed."))}
                let answers=p.answers.iter().map(|answer|Ok((answer.question.clone(),match &answer.reply {
                    api::ChatReply::Text(v)=>menu::Answer::Text(v.text.clone()),
                    api::ChatReply::Options(v)=>menu::Answer::Options(v.indices.iter().map(|i|usize::from(*i)).collect()),
                    _=>return Err(io::ErrorKind::InvalidInput),
                }))).collect::<Result<Vec<_>,_>>()?;
                let result=if let Operation::Command(reading)=&mut control.state.operation {
                    if p.interaction!=format!("command:{}",control.binding.session.as_deref().unwrap_or_default()){return Err(io::Error::other("question: The command changed."))}
                    reading.answer(&answers)
                }else{control.state.walk.answer(&p.interaction,&answers)};
                result?;
                control.screen=None;control.at=now;control.next=now;control.waiting=false;control.asked=false;control.answers.push(call);
                return Ok(true)
            }
            _=>return Ok(false),
        };
        if self.controls.contains_key(&chat){return Err(io::ErrorKind::WouldBlock.into())}
        let connection=self.context_mut(chat).filter(|c|!c.closed).ok_or(io::ErrorKind::NotFound)?;
        if !connection.ready{return Err(io::ErrorKind::WouldBlock.into())}
        if matches!(operation,Operation::Model(_)){connection.catalog_open(now)?;}
        let binding=connection.binding.clone();self.controls.insert(chat,Control::new(call,binding,State{operation,walk:Default::default(),menu:false},now));Ok(true)
    }
    /// Whether `call` is a message its App Server refused (`refused`).
    pub(in crate::parts::chat) fn typing(&self,call:u64)->bool{self.typed.contains(&call)}
    pub(in crate::parts::chat) fn inputs(&mut self)->Vec<Input>{std::mem::take(&mut self.inputs)}
    pub(in crate::parts::chat) fn written(&mut self,call:u64,result:api::ChatSent)->bool {
        if let Some((binding,id))=self.answers.remove(&call) {
            if result.written&&let Some(connection)=self.connections.get_mut(&binding.chat).filter(|connection|connection.binding==binding) {
                connection.resolved(&id);self.events.push(Event::Value{chat:binding.chat,value:connection.value.clone()});
            }
            self.events.push(Event::Reply{call,outcome:api::Outcome::Ok(result.encoded())});return true
        }
        if self.typed.remove(&call){self.events.push(Event::Reply{call,outcome:api::Outcome::Ok(result.encoded())});return true}
        let Some((&chat,control))=self.controls.iter_mut().find(|(_,control)|control.call==call)else{return false};
        control.waiting=false;
        if !result.written {
            let control=self.controls.remove(&chat).unwrap();
            if let Some(connection)=self.connections.get_mut(&chat){control.clear(&mut connection.value);let event=Event::Value{chat,value:connection.value.clone()};self.events.push(event);}
            self.events.extend(control.answered(&result));
            let outcome=match control.state.operation{Operation::Command(..)=>encoded(api::ChatOutcome::Sent(result)),Operation::Model(_)=>result.encoded()};
            self.events.push(Event::Reply{call,outcome:api::Outcome::Ok(outcome)});
        }
        true
    }
    fn replies(&mut self,events:Vec<Event>)->Vec<Event>{
        let mut received=Vec::new();
        for event in events {
            match event {
                Event::Reply{call,outcome} if self.answers.contains_key(&call)=>match outcome {
                    api::Outcome::Ok(bytes)=>match api::ChatSent::decode(&bytes) {
                        Some(sent)=>{self.written(call,sent);},
                        None=>{self.answers.remove(&call);received.push(Event::Reply{call,outcome:api::Outcome::Error("Invalid native answer receipt.".into())});}
                    },
                    outcome=>{self.answers.remove(&call);received.push(Event::Reply{call,outcome});}
                },
                event=>received.push(event),
            }
        }
        received.extend(std::mem::take(&mut self.events));received
    }
    fn controls(&mut self,now:u64)->io::Result<()> {
        let controls=std::mem::take(&mut self.controls);
        for (chat,mut control) in controls {
            if !permission::permits(&self.policy,permission::required("chat.send")) {
                self.rejected(chat,control,"permission_denied: This SSH feature is disabled".into());continue
            }
            // In Plan mode Codex's menu asks whether an effort is for that mode only: the user's to say, so the menu it is.
            // To and from Ultra as well: chosen there it holds in Plan mode too, which otherwise has an effort of its own, and
            // left over the App Server it would stay on there.
            let ultra=|effort:Option<&str>|effort==Some("ultra");
            let direct=!self.terminal&&!control.state.menu&&!matches!(&control.state.operation,Operation::Model(params) if ultra(params.effort.as_deref()))
                &&self.connections.get(&chat).is_some_and(|connection|connection.direct()&&connection.value.mode.as_deref()!=Some("plan")&&!ultra(connection.value.effort.as_deref()));
            if (self.owned(chat)||direct)&&matches!(control.state.operation,Operation::Model(_)) {
                control.next=now.saturating_add(40);
                let result=(||->io::Result<bool>{
                    let connection=self.context_mut(chat).filter(|c|!c.closed&&c.ready&&c.binding==control.binding).ok_or_else(||io::Error::other("destination_changed: The agent conversation changed."))?;
                    let Operation::Model(params)=&control.state.operation else{unreachable!()};
                    let Some((model,effort,_))=connection.selection(&params.model,params.effort.as_deref())? else{return Ok(false)};
                    connection.model(control.call,model,effort,now)?;Ok(true)
                })();
                match result{Ok(true)=>{},Ok(false)=>{self.controls.insert(chat,control);},Err(error)=>self.rejected(chat,control,error.to_string())}
                continue
            }
            let stable=!matches!(&control.state.operation,Operation::Command(reading) if reading.replaces());
            let valid=permission::permits(&self.policy,permission::required("chat.send"))&&self.context(chat).is_some_and(|c|!c.closed&&c.binding.process==control.binding.process&&c.binding.terminal==control.binding.terminal&&(!stable||c.binding==control.binding));
            let progress=control.progress(&self.native.borrow(),valid,true,now,selected);
            let screen=match progress {
                Ok(super::super::backend::Progress::Wait)=>{self.controls.insert(chat,control);continue},
                Ok(super::super::backend::Progress::Input(value))=>{self.inputs.push(Input{call:control.call,chat,value});self.controls.insert(chat,control);continue},
                Ok(super::super::backend::Progress::Screen(screen))=>screen,
                Err(error)=>{self.rejected(chat,control,error.to_string());continue},
            };
            let result=(||->io::Result<menu::Step>{
                if !permission::permits(&self.policy,permission::required("chat.send")){return Err(io::ErrorKind::PermissionDenied.into())}
                let connection=self.context_mut(chat).filter(|c|!c.closed&&c.binding.process==control.binding.process&&c.binding.terminal==control.binding.terminal).ok_or(io::ErrorKind::NotConnected)?;
                if stable&&connection.binding!=control.binding{return Err(io::Error::other("destination_changed: The agent conversation changed."))}
                let screen=menu::Screen{text:screen.text};let binding=menu::Binding{session:control.binding.session.clone().unwrap_or_default()};
                Ok(match &mut control.state.operation {
                    Operation::Model(params)=>{
                        if control.state.walk.labels.is_empty(){
                            let Some(selection)=connection.selection(&params.model,params.effort.as_deref())? else{return Ok(menu::Step::Wait)};
                            params.model=selection.0;params.effort=Some(selection.1);control.state.walk.labels=selection.2;control.state.walk.opening=true;
                        }
                        menu::step(&binding,&menu::Selection{model:params.model.clone(),effort:params.effort.clone()},&screen,&mut control.state.walk)
                    }
                    Operation::Command(reading)=>reading.step(&binding,&screen,connection.value.goal.as_ref(),connection.binding.session.as_deref()),
                })
            })();
            let step=match result{Ok(step)=>step,Err(error)=>menu::Step::Fail(error)};
            match step {
                menu::Step::Keys(keys)|menu::Step::Submit(keys)=>{
                    control.keys(keys,now,selected);
                }
                menu::Step::Done(menu)=>{
                    let mut stash=None;
                    if let Some(connection)=self.context_mut(chat){
                        if let Some(fast)=menu.fast{connection.value.fast=fast;}
                        if let Operation::Model(params)=&control.state.operation{connection.selected(&params.model,params.effort.as_deref(),now);}
                        if matches!(&control.state.operation,Operation::Command(reading) if reading.clears()){connection.value.goal=None;}
                        let reported=match &control.state.operation{Operation::Command(reading)=>reading.reported().cloned(),_=>None};
                        if let Some(status)=&reported&&connection.unidentified(){stash=Some(status.session.clone());}
                        if let Some(status)=reported.or_else(||control.screen.as_deref().and_then(menu::status)){if connection.binding.session.as_deref()==Some(status.session.as_str()){connection.value.title=status.name;connection.value.mode=status.mode;}}
                        control.clear(&mut connection.value);let event=Event::Value{chat,value:connection.value.clone()};self.events.push(event);
                    }
                    if let Some(session)=stash{self.reported.insert(chat,session);}
                    let sent=api::ChatSent{written:true,uncertain:false,reason:None};
                    self.events.extend(control.answered(&sent));
                    let outcome=match control.state.operation {
                        Operation::Model(_)=>sent.encoded(),
                        Operation::Command(..)=>match menu.result {Some((title,text))=>encoded(api::ChatOutcome::Result(api::ChatOutcomeResult{title,text,rejected:false})),None=>encoded(api::ChatOutcome::Sent(sent))},
                    };
                    self.events.push(Event::Reply{call:control.call,outcome:api::Outcome::Ok(outcome)});continue
                }
                menu::Step::Ask(interaction)=>{
                    control.steps+=1;control.waiting=true;control.asked=true;control.forms.insert(interaction.id.clone());
                    if let Some(connection)=self.context_mut(chat){connection.value.interactions.retain(|old|old.id!=interaction.id);connection.value.interactions.push(interaction);let event=Event::Value{chat,value:connection.value.clone()};self.events.push(event);}
                }
                menu::Step::Fail(error)=>{self.rejected(chat,control,error.to_string());continue}
                menu::Step::Wait=>control.wait(now),
            }
            if !control.keys.is_empty()&&(!permission::permits(&self.policy,permission::required("chat.send"))||self.context(chat).is_none_or(|c|c.closed||c.binding!=control.binding)) {
                self.rejected(chat,control,"destination_changed: The agent conversation changed.".into());continue
            }
            if let Some(value)=control.keys.pop_front(){control.waiting=true;self.inputs.push(Input{call:control.call,chat,value});}
            self.controls.insert(chat,control);
        }
        Ok(())
    }
    fn rejected(&mut self,chat:u32,control:Control,reason:String) {
        if let Some(connection)=self.context_mut(chat){control.clear(&mut connection.value);let event=Event::Value{chat,value:connection.value.clone()};self.events.push(event);}
        self.events.extend(control.failed(reason));
    }
    fn cancel(&mut self,chat:u32){
        if let Some(control)=self.controls.remove(&chat){self.rejected(chat,control,"The native command lost its conversation.".into());}
        for call in self.inputs.iter().filter(|input|input.chat==chat).map(|input|input.call).collect::<Vec<_>>() {
            if self.answers.contains_key(&call){self.written(call,api::ChatSent{written:false,uncertain:false,reason:Some("The conversation closed before its answer was submitted.".into())});}
        }
        self.inputs.retain(|input|input.chat!=chat);
    }
    pub(in crate::parts::chat) fn retire(&mut self,chat:u32)->io::Result<()> {
        self.cancel(chat);
        if let Some(connection)=self.connections.get_mut(&chat){connection.begin_close()?;}if let Some(connection)=self.catalogs.get_mut(&chat){connection.begin_close()?;}Ok(())
    }
    /// A failed chat's connections are dropped, not closed: everything pending on them is answered once.
    pub(in crate::parts::chat) fn abandon(&mut self,chat:u32)->Vec<Event>{
        self.cancel(chat);
        let events=[self.connections.remove(&chat),self.catalogs.remove(&chat)].into_iter().flatten().flat_map(|mut connection|connection.abandon()).collect();
        self.replies(events)
    }
    pub fn step(&mut self,now:u64)->io::Result<Vec<Event>>{
        let mut events=std::mem::take(&mut self.events);
        let mut ended=Vec::new();
        let allowed=!self.ending&&permission::permits(&self.policy,permission::required("chat.open"));
        let sending=!self.ending&&permission::permits(&self.policy,permission::required("chat.send"));
        let queue_allowed=sending&&permission::permits(&self.policy,api::permission_capability_names::AGENT_QUEUE);
        for (catalog,connections) in [(false,&mut self.connections),(true,&mut self.catalogs)] {
            for (&chat,connection) in connections {
                connection.queue_allowed=queue_allowed&&!catalog;
                // Closing or ending one connection fails only its chat.
                let lifecycle=(||->io::Result<()>{
                    if catalog&&!allowed{connection.begin_close()?;}
                    if connection.closed {if connection.finished()?{events.extend(connection.end()?);if !catalog{ended.push(chat);}}return Ok(())}
                    if let Err(error)=connection.step(now).map(|came|events.extend(came)){
                        let ended=if !catalog&&!connection.owned(){
                            let observed=crate::process::observed::Observed::new(self.tape.clone(),format!("chat/codex/{chat}/lifecycle"));
                            match observed.sample(connection.binding.process.pid) {Ok(current)=>current.process!=connection.binding.process,Err(error)=>error.kind()==io::ErrorKind::NotFound}
                        }else{false};
                        connection.fail_open(error.to_string());
                        connection.begin_close()?;connection.catalog=Some(Err(error.to_string()));
                        if !catalog&&!ended{connection.value.attention=Some(error.to_string());events.push(Event::Value{chat:connection.binding.chat,value:connection.value.clone()});}
                    }
                    Ok(())
                })();
                if let Err(error)=lifecycle{events.push(Event::Failed{chat,reason:error.to_string()});}
            }
        }
        for (&chat,connection) in &mut self.connections {
            for (call,direct) in std::mem::take(&mut connection.refused) {
                self.typed.insert(call);
                self.inputs.push(Input{call,chat,value:match direct{
                    Direct::Stop=>menu::Input::Submit(String::new(),true),
                    Direct::Message{text,attachments,..}=>if attachments.is_empty(){menu::Input::Submit(text,false)}else{menu::Input::Attached(text,attachments)},
                }});
            }
        }
        for (&chat,connection) in &mut self.connections {
            for (call,model,effort) in std::mem::take(&mut connection.unset) {
                if self.controls.contains_key(&chat){self.events.push(Event::Reply{call,outcome:api::Outcome::Error("busy: Another choice is being made in Codex.".into())});continue}
                let operation=Operation::Model(api::ChatModelParams{chat,model,effort:Some(effort)});
                self.controls.insert(chat,Control::new(call,connection.binding.clone(),State{operation,walk:Default::default(),menu:true},now));
            }
        }
        for chat in ended{self.connections.remove(&chat);}
        self.controls(now)?;events.extend(std::mem::take(&mut self.events));
        Ok(self.replies(events))
    }
    #[cfg(test)]
    pub(in crate::parts::chat) fn __closing(&mut self,binding:Binding,channel:crate::channel::Channel,call:u64){self.connections.insert(binding.chat,Connection::__closing(binding,channel,call));}
    pub fn seal_discovery(&mut self) {self.ending=true;self.discovery.close()}
    pub fn begin_close(&mut self)->io::Result<()> {self.seal_discovery();self.pause()}
    pub(in crate::parts::chat) fn close_sides(&mut self)->io::Result<()> {
        for connection in self.connections.values_mut().filter(|c|c.owned()) {connection.begin_close()?;}
        Ok(())
    }
    pub(in crate::parts::chat) fn sides_finished(&mut self)->io::Result<bool> {
        let mut finished=true;
        for connection in self.connections.values_mut().filter(|c|c.owned()) {finished&=connection.finished()?;}
        Ok(finished)
    }
    pub(in crate::parts::chat) fn pause(&mut self)->io::Result<()> {self.discovery.close();for chat in self.controls.keys().copied().collect::<Vec<_>>(){self.cancel(chat);}for connection in self.connections.values_mut().chain(self.catalogs.values_mut()){connection.begin_close()?}Ok(())}
    pub fn finished(&mut self)->io::Result<bool> {
        let mut finished=self.discovery.finished()?;for connection in self.connections.values_mut().chain(self.catalogs.values_mut()){finished&=connection.finished()?}Ok(finished)
    }
    /// Revoke external control channels; accepted PTY input remains owned by the shared Native process.
    pub fn end(&mut self)->io::Result<Vec<Event>>{
        for chat in self.controls.keys().copied().collect::<Vec<_>>(){self.cancel(chat);}
        let mut events=std::mem::take(&mut self.events);for connection in self.connections.values_mut().chain(self.catalogs.values_mut()){events.extend(connection.end()?)}
        let mut events=self.replies(events);
        for (call,_) in std::mem::take(&mut self.answers){events.push(Event::Reply{call,outcome:api::Outcome::Ok(api::ChatSent{written:false,uncertain:true,reason:Some("The conversation closed before its answer receipt arrived.".into())}.encoded())});}
        Ok(events)
    }
}
