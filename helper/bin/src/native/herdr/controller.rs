//! Physical Herdr ownership around the retained driver and Native's one shared model.
use super::{availability::Availability,control::{Control,Event},discovery::{Client,Discovery},endpoint::{self,Endpoint},source::Source,command,release::Release};
use crate::{channel::{Channel,Event as Io,socket::Address},native::{Native,Pane},tape::Tape};
use messages::api;
use mux::{Adapter,Body,Model};
use std::{collections::{BTreeMap,BTreeSet},io,os::fd::RawFd,path::PathBuf};
use super::{config::Config,opening::Opening,startup::Registration};

/// A command's failure as the app hears it: one on a pane that ended meanwhile (Herdr's "expired") names nothing, the
/// app's "expired", which it does not show (mux.rs: a command on an ended node is gone); any other names Herdr.
fn failure(error:&mux::control::Failure)->String{
    if error.code=="expired"{format!("expired: {}",error.message)}else{format!("Herdr: {error:?}")}
}

struct Probe {chains:BTreeMap<u16,Vec<crate::process::Snapshot>>,origins:BTreeMap<u16,(api::SshProcess,api::SshProcess)>,path:PathBuf,client:Client,channel:Option<Channel>,registration:Option<Registration>,key:Option<String>,socket:(u64,u64,u32),owner:Option<Endpoint>,error:Option<String>}
struct Creator {pane:u16,owner:api::SshProcess,parent:api::SshProcess,token:Vec<u8>}
struct Binding {creator:Option<Creator>,origins:BTreeMap<u16,(api::SshProcess,api::SshProcess)>,sample:u64,
    /// Inspection rounds so far: a pane whose shell is known is inspected again every REINSPECT rounds, not every sample.
    rounds:u64,backend:u16,config:Config,key:Option<String>,source:Source,controls:BTreeMap<u16,Control>,retry:BTreeMap<u16,Retry>}
/// When a pane's next attach may start, whether its control is down (herdr ended it, or another client has the terminal:
/// the pane keeps saying so), whether it is another client's turn (herdr ended the attach itself), and how many queued
/// input bytes the last attempt held. An attach never takes the terminal from another client: it is refused and retried
/// (upstream 2dc162c9 attaches with takeover false, events.rs:56).
#[derive(Clone,Copy)]
struct Retry {at:u64,down:bool,turn:bool,held:usize}
impl Retry {
    /// What `queued` input bytes of a pane with no attach mean at `now`: how many are dropped, and whether an attempt
    /// starts. Input during another client's turn is dropped whenever it comes (an attempt holding it could attach after
    /// the turn and replay it); other input is held, and input past what the last attempt held starts one at once.
    fn input(&self,queued:usize,now:u64)->(usize,bool){if self.turn{(queued,self.at<=now)}else{(0,self.at<=now||queued>self.held)}}
    /// The retry of an attach herdr ended (its terminal.closed frame or its exit), from `at`, `held` input bytes kept: another
    /// client's turn only when herdr ended it itself, not when this side ended it (`ours`: its control was closing; herdr
    /// answers that close with the same frame) nor when it failed.
    fn ended(at:u64,held:usize,ours:bool,failed:bool)->Retry{Retry{at,down:true,turn:!ours&&!failed,held}}
}
/// Inspection rounds (samples) between two inspections of a pane whose shell is known.
const REINSPECT:u64=10;
struct Finding {job:Option<Opening>,registration:Option<Registration>,key:String,binding:Option<u64>,create:Option<u64>,created:bool,result:Option<Result<u16,String>>,waiters:Vec<(u64,u64)>}
struct Resize {pane:u16,cols:u16,rows:u16}
/// The size a pane's attach starts at: its view's (`viewports`: opened at, or resized to since), else herdr's own (`own`).
fn size(viewports:&BTreeMap<u16,(u16,u16)>,pane:u16,own:(u16,u16))->(u16,u16){viewports.get(&pane).copied().unwrap_or(own)}
struct Write {pane:u16,raw:Option<usize>,length:usize,written:usize}
struct Paste {pane:u16,raw:usize,source:u64,call:u64}
impl Paste {
    /// A paste can span raw input calls. Confirm its whole prefix once, not a following input after teardown.
    fn confirm(&self,pane:&mut Pane)->io::Result<()> {
        if pane.queue.len()>=self.raw&&pane.tags.front().is_some_and(|&(_,source,call,_)|source==self.source&&call==self.call){pane.consume(self.raw)?;}
        Ok(())
    }
}
/// The Herdr frontend accepts bracketed paste, but its rendered frames do not carry the inner program's modes.
/// Keep a complete paste separate from adjacent keys; Herdr's pane.send_input applies the actual program's mode.
fn input(bytes:&[u8])->io::Result<(usize,Option<&str>)>{
    let start=b"\x1b[200~";let end=b"\x1b[201~";
    if bytes.starts_with(start){
        let Some(at)=bytes[start.len()..].windows(end.len()).position(|b|b==end)else{return Ok((0,None))};
        let at=at+start.len();let text=std::str::from_utf8(&bytes[start.len()..at]).map_err(|_|io::ErrorKind::InvalidData)?;
        Ok((at+end.len(),Some(text)))
    }else{let limit=bytes.len().min(262_144);let scan=&bytes[..bytes.len().min(limit+start.len()-1)];Ok((scan.windows(start.len()).position(|b|b==start).unwrap_or(limit).min(limit),None))}
}
fn failed_paste(pane:&mut Pane,source:u64,call:u64,error:&mux::control::Failure,receipts:&mut Vec<(u64,u64,Result<(),mux::control::Failure>)>)->io::Result<()> {
    for (_,owner,next,_) in &pane.tags{if *owner!=0&&(*owner,*next)!=(source,call){receipts.push((*owner,*next,Err(error.clone())));}}
    let queued=pane.queue.len();pane.discard(queued)
}
/// A lost attach's notice on its pane's screen, as upstream 2dc162c9 controller.rs `interrupt` shows it. Each retry that
/// fails (one a second while another client holds the terminal) shows it again; the same notice on a screen unchanged
/// since (`notices`: its reason and the version it left) is not written again, so the terminal does not change.
fn disconnected(notices:&mut BTreeMap<u16,(String,u64)>,id:u16,pane:&mut Pane,reason:String){
    if notices.get(&id).is_some_and(|(shown,version)|*shown==reason&&*version==pane.term.version()){return}
    let _=pane.term.feed(format!("\x1b[0m\x1b[?25h\x1b[H\x1b[2JHerdr disconnected: {reason}\r\nReconnecting…").as_bytes());
    notices.insert(id,(reason,pane.term.version()));
}
/// A pane holds herdr's one controller of its terminal while a view leases it and a client views this helper, or while
/// input waits for it. A helper nobody views (its app gone: an orphaned UDP helper) holds none, so another client attaches
/// (an orphan kept the iPad's Claude pane "disconnected" until it was killed).
fn demands(pane:&Pane,attended:bool)->bool{pane.leases!=0&&attended||!pane.queue.is_empty()}
struct Releasing {origin:u16, suppress_replies:bool, client:api::SshProcess,waiters:Vec<(u64,u64)>,job:Release}
pub(crate) struct Controller {
    availability:Availability,discovery:Discovery,tape:Tape,startup:std::rc::Rc<crate::native::Startup>,storage:PathBuf,serial:u64,
    probes:BTreeMap<u64,Probe>,bindings:BTreeMap<u64,Binding>,claims:BTreeMap<u64,(bool,bool)>,
    releasing:BTreeMap<u64,Releasing>,released:Vec<api::SshProcess>,
    typed:BTreeSet<u64>,receipts:Vec<(u64,u64,Result<(),mux::control::Failure>)>,pastes:BTreeMap<u64,Paste>,
    home:PathBuf,finders:Vec<(u64,u64,String)>,finding:Option<Finding>,
    inspecting:BTreeMap<u64,command::Inspection>,dismissed:BTreeMap<u64,api::MuxDismissed>,
    detaching:BTreeMap<u64,Vec<u16>>,pending:BTreeMap<u64,(u64,u64)>,resizes:BTreeMap<u64,Resize>,writes:BTreeMap<u64,Write>,completed:Vec<(u64,u64,Result<Vec<u8>,String>)>,ending:bool,requested:bool,
    /// The size the app last asked for a pane (mux.resize): every attach starts at it, as upstream's at its decoder grid.
    viewports:BTreeMap<u16,(u16,u16)>,
    /// The disconnection notice each pane shows (`disconnected`).
    notices:BTreeMap<u16,(String,u64)>,
}
impl Controller {
    pub fn new(startup:std::rc::Rc<crate::native::Startup>,home:PathBuf,tape:Tape,storage:PathBuf)->Self{
        Self{availability:Availability::new(startup.clone(),tape.clone()),discovery:Discovery::new(tape.clone(),home.clone()),tape,startup,storage,serial:0,
            typed:BTreeSet::new(),receipts:Vec::new(),pastes:BTreeMap::new(),home,finders:Vec::new(),finding:None,
            probes:BTreeMap::new(),bindings:BTreeMap::new(),claims:BTreeMap::new(),releasing:BTreeMap::new(),released:Vec::new(),inspecting:BTreeMap::new(),dismissed:BTreeMap::new(),detaching:BTreeMap::new(),pending:BTreeMap::new(),resizes:BTreeMap::new(),writes:BTreeMap::new(),completed:Vec::new(),ending:false,requested:false,viewports:BTreeMap::new(),notices:BTreeMap::new()}
    }
    fn serial(&mut self)->u64{self.serial=self.serial.checked_add(1).expect("Herdr owner identity exhausted");self.serial}
    pub fn request(&mut self){self.requested=true;}
    /// The cells a view of `pane` shows (mux.resize's size, pty.open's grid): the size its next attach starts at. The one
    /// setter and its one check: a size herdr cannot draw is refused and changes nothing.
    /// A pane herdr has not drawn yet (no frame) shows the size its attach starts at, its view's, as upstream's decoder
    /// starts at its attach's (Controller::new); from herdr's first frame its frames say (another client may hold it
    /// smaller). The resize is the helper's copy only: herdr sizes the program itself, so the copy's answer goes nowhere.
    pub fn show(&self,panes:&mut BTreeMap<u16,crate::native::Pane>){
        for (pane,&(cols,rows)) in &self.viewports{
            // This mode is for our frontend protocol, not the program: `input` routes the framed paste to Herdr.
            if let Some(p)=panes.get_mut(pane)&&!p.term.frame().display.modes.bracketed_paste{let _=p.term.feed(b"\x1b[?2004h");}
            if self.bindings.values().any(|binding|binding.source.adapter().attached(*pane)){continue}
            if let Some(p)=panes.get_mut(pane)&&(p.term.frame().display.cols,p.term.frame().display.rows)!=(cols,rows){let _answer=p.reflow.resize(&mut p.term,cols,rows);}
        }
    }
    pub fn viewport(&mut self,pane:u16,cols:u16,rows:u16)->Result<(),String>{
        if !(1..=4096).contains(&cols)||!(1..=4096).contains(&rows){return Err("Invalid herdr terminal size.".into())}
        self.viewports.insert(pane,(cols,rows));Ok(())
    }

    /// A Herdr whose control ended holds nothing back: native.rs goes on without it, so the catalog goes out (without it).
    pub fn catalog_ready(&self)->bool{self.ending||self.availability.ready()}
    pub fn advertised(&self)->Option<api::MuxMultiplexer>{self.availability.program()?;Some(api::MuxMultiplexer{kind:api::MuxKind::HERDR,external:true,version:self.availability.version().map(str::to_owned),program:self.availability.program().map(|path|path.to_string_lossy().into_owned()),..Default::default()})}
    pub fn claim(&mut self,owner:u64,enabled:bool,close:bool){if enabled{self.request()}self.claims.insert(owner,(enabled,close));}
    pub fn release(&mut self,owner:u64){self.claims.remove(&owner);}
    /// As tmux's: a launch is prepared unless the claims turned herdr off (none yet claims: on, upstream claimed by default).
    pub fn taking(&self)->bool{self.claims.is_empty()||self.claims.values().any(|&(enabled,_)|enabled)}
    pub fn process(&self,pane:u16)->Option<(api::SshProcess,crate::process::Snapshot)>{self.bindings.values().find_map(|binding|binding.source.process(pane).map(|shell|(binding.source.endpoint().server.clone(),shell.clone())))}
    pub fn client(&self,origin:u16)->Option<api::MuxClient>{self.bindings.values().find(|b|b.origins.get(&origin).is_some_and(|(_,client)|!self.released.contains(client))&&b.source.ready()).map(|b|api::MuxClient{backend:b.backend,kind:api::MuxKind::HERDR})}
    pub fn hook(&self,pane:u16,owner:&api::SshProcess,token:&[u8])->bool{!self.ending&&self.bindings.values().any(|binding|binding.source.active()&&binding.creator.as_ref().is_some_and(|creator|creator.pane==pane&&creator.owner==*owner&&creator.token==token&&Some(creator.parent.pid)==binding.source.endpoint().parent
            &&(creator.parent.seconds,creator.parent.microseconds)<=(binding.source.endpoint().server.seconds,binding.source.endpoint().server.microseconds)))}
    /// Only a verified live owner of the same socket retires a lost server's view.
    pub fn replaced(&self,backend:u16)->bool {
        self.offline(backend)==Some(true)&&self.bindings.values().filter(|b|b.backend==backend).any(|old|self.bindings.values().any(|new|new.source.active()&&new.config.socket==old.config.socket))
    }
    /// As tmux's: None while a source of the backend runs; otherwise whether they ended cleanly (an orderly end) rather
    /// than lost their server (its last tree is kept, nothing more is known).
    pub fn offline(&self,backend:u16)->Option<bool>{let sources=||self.bindings.values().filter(move|b|b.backend==backend).map(|b|&b.source);(sources().next().is_some()&&!sources().any(Source::active)).then(||!sources().any(Source::lost))}
    pub fn relocating(&self,backend:u16)->bool{self.bindings.values().any(|binding|binding.backend==backend&&binding.source.relocating())}
    pub fn key(&self,node:u16)->Option<String>{self.bindings.values().find_map(|b|if b.backend==node{b.key.clone()}else{b.source.adapter().key(node).map(str::to_owned)})}
    pub fn find(&mut self,owner:u64,call:u64,key:&str,_now:u64)->Result<(),String>{
        if self.ending{return Err("Herdr is closing".into())}
        if !["","herdr"].contains(&key)&&!key.strip_prefix("herdr/").is_some_and(|token|token.len()==64&&token.bytes().all(|byte|byte.is_ascii_digit()||(b'a'..=b'f').contains(&byte))){return Err("This Herdr registration is not available.".into())}
        self.request();
        if let Some(finding)=&mut self.finding&&finding.key==key{finding.waiters.push((owner,call));}else{self.finders.push((owner,call,key.into()));}
        Ok(())
    }
    pub fn backend(&self,node:u16,model:&Model)->Option<u16>{
        let mut at=Some(node);loop{let id=at?;if self.bindings.values().any(|b|b.backend==id){return Some(id)}at=model.node(id)?.parent;}
    }
    pub fn take(&mut self,owner:u64)->Vec<(u64,Result<Vec<u8>,String>)>{
        let mut rest=Vec::new();let mut output=Vec::new();for (source,call,result) in self.completed.drain(..){if source==owner{output.push((call,result))}else{rest.push((source,call,result))}}self.completed=rest;output
    }
    pub fn input(&mut self,owner:u64,call:u64,pane:u16,agent:&api::SshProcess,input:super::Input<'_>)->io::Result<bool> {
        if self.ending{return Err(io::ErrorKind::BrokenPipe.into())}
        let Some(binding)=self.bindings.iter().find_map(|(&id,binding)|binding.source.adapter().key(pane).is_some().then_some(id))else{return Ok(false)};
        let token=self.serial();self.bindings.get_mut(&binding).expect("selected Herdr input owner").source.input(token,pane,agent,input)?;
        self.pending.insert(token,(owner,call));self.typed.insert(token);Ok(true)
    }
    pub fn inputs(&mut self,owner:u64)->Vec<(u64,Result<(),mux::control::Failure>)> {
        let mut rest=Vec::new();let mut output=Vec::new();for (source,call,result) in self.receipts.drain(..){if source==owner{output.push((call,result))}else{rest.push((source,call,result))}}self.receipts=rest;output
    }
    pub fn forget_inputs(&mut self,owner:u64){self.receipts.retain(|(source,_,_)|*source!=owner);for paste in self.pastes.values_mut(){if paste.source==owner{paste.source=0;paste.call=0;}}}
    pub fn pasting(&self,owner:u64,call:u64)->bool{self.pastes.values().any(|paste|paste.source==owner&&paste.call==call)}
    pub fn closing(&self,owner:u64)->bool{self.pending.values().any(|(source,_)|*source==owner)||self.releasing.values().any(|job|job.waiters.iter().any(|(source,_)|*source==owner))||self.finders.iter().any(|(source,_,_)|*source==owner)||self.finding.as_ref().is_some_and(|finding|finding.waiters.iter().any(|(source,_)|*source==owner))}
    /// A cancelled call needs no answer: it leaves every waiter (so it cannot hold its owner's close); accepted physical work still drains.
    pub fn cancel(&mut self,owner:u64,call:u64)->bool{
        let mut found=false;let mut keep=|waiter:(u64,u64)|{let hit=waiter==(owner,call);found|=hit;!hit};
        self.pending.retain(|_,waiter|keep(*waiter));self.finders.retain(|(owner,call,_)|keep((*owner,*call)));self.completed.retain(|(owner,call,_)|keep((*owner,*call)));
        for waiters in self.releasing.values_mut().map(|job|&mut job.waiters).chain(self.finding.iter_mut().map(|finding|&mut finding.waiters)){waiters.retain(|waiter|keep(*waiter));}
        found
    }
    /// A departing fullscreen client must not leave terminal responses for its shell to read.
    pub fn releasing_replies(&self,origin:u16)->bool{
        self.releasing.values().any(|job|job.origin==origin&&job.suppress_replies)
    }
    pub fn release_launcher(&mut self,owner:u64,call:u64,origin:u16)->Result<(),String>{
        if self.ending{return Err("Herdr is closing".into())}
        if !self.claims.get(&owner).is_some_and(|&(enabled,_)|enabled){return Err("Herdr claiming is not enabled for this client".into())}
        let binding=self.bindings.values().find(|binding|binding.origins.contains_key(&origin)&&binding.source.ready()).ok_or("No Herdr launcher was found in this terminal.")?;
        let (shell,client)=binding.origins[&origin].clone();
        if self.released.contains(&client){self.completed.push((owner,call,Ok(Vec::new())));return Ok(())}
        if let Some(job)=self.releasing.values_mut().find(|job|job.client==client){job.waiters.push((owner,call));return Ok(())}
        let server=binding.source.endpoint().server.clone();let id=self.serial();
        // Older captures wrote these replies; retain their exact recorded stream on replay.
        let section=format!("native/herdr/release/{id}/reply-ownership");
        let suppress_replies=!self.tape.replaying()||self.tape.holds(&section);
        if suppress_replies{
            let flag=self.tape.call(&section,"suppress",client.encoded(),||Ok(Vec::new())).map_err(|error|error.to_string())?;
            if !flag.is_empty(){return Err("invalid Herdr release reply ownership".into())}
        }
        let job=Release::new(self.tape.clone(),format!("native/herdr/release/{id}"),shell,client.clone(),server);
        self.releasing.insert(id,Releasing{origin,suppress_replies,client,waiters:vec![(owner,call)],job});Ok(())
    }
    /// Seal new work first. Accepted mutations and terminal input retain their physical owners until drained.
    pub fn close(&mut self)->io::Result<()> {self.ending=true;self.discovery.close();for probe in self.probes.values_mut(){if let Some(channel)=&mut probe.channel{channel.begin_close()?;}if let Some(registration)=&mut probe.registration{registration.close();}}if let Some(finding)=&mut self.finding{finding.result=Some(Err("Herdr is closing".into()));if let Some(job)=&mut finding.job{job.close()?;}if let Some(registration)=&mut finding.registration{registration.close();}}self.availability.close()}
    pub fn finished(&mut self)->io::Result<bool>{
        Ok(self.ending&&self.probes.is_empty()&&self.pending.is_empty()&&self.writes.is_empty()&&self.pastes.is_empty()&&self.releasing.is_empty()&&self.finders.is_empty()&&self.finding.is_none()
            &&self.availability.finished()&&self.discovery.finished()?
            &&self.bindings.values().all(|b|b.source.finished()&&b.controls.values().all(Control::finished)))
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{
        self.availability.descriptors().into_iter().chain(self.discovery.descriptors()).chain(self.finding.iter().flat_map(|finding|finding.job.iter().flat_map(Opening::descriptors).chain(finding.registration.iter().flat_map(Registration::descriptors)))).chain(self.probes.values().flat_map(|p|p.channel.iter().flat_map(Channel::descriptors).chain(p.registration.iter().flat_map(Registration::descriptors)).collect::<Vec<_>>())).chain(self.releasing.values().flat_map(|job|job.job.descriptors()))
            .chain(self.bindings.values().flat_map(|b|b.source.descriptors().into_iter().chain(b.controls.values().flat_map(Control::descriptors)))).collect()
    }
    pub fn deadline(&self)->Option<u64>{self.availability.deadline().into_iter().chain(self.finding.iter().filter_map(|finding|finding.job.as_ref().and_then(Opening::deadline))).chain((!self.finders.is_empty()&&self.availability.ready()).then_some(0)).chain(self.bindings.values().flat_map(|b|b.source.deadline().into_iter().chain(b.controls.values().filter_map(Control::deadline)).chain(b.retry.iter().filter(|(pane,_)|b.source.ready()&&!b.controls.contains_key(pane)).map(|(_,retry)|retry.at)))).min()}
    pub fn submit(&mut self,owner:u64,call:u64,request:&api::command::Mux,node:u16,model:&mut Model,environment:&[(String,String)],shell:Option<&(Vec<String>,Vec<(String,String)>)>)->Result<(),String>{
        if self.ending{return Err("Herdr is closing".into())}
        let backend=self.backend(node,model).ok_or("The Herdr backend is not known")?;let token=self.serial();
        if let api::command::Mux::Resize(p)=request{
            if !model.node(p.node).is_some_and(|node|matches!(node.body,Body::Pane(_))){return Err("A Herdr viewport belongs to a pane.".into())}
            self.viewport(p.node,p.cols,p.rows)?;
            self.pending.insert(token,(owner,call));self.resizes.insert(token,Resize{pane:p.node,cols:p.cols,rows:p.rows});return Ok(())
        }
        let binding=self.bindings.values_mut().find(|b|b.backend==backend).expect("known backend");
        if let api::command::Mux::Detach(params)=request {
            // A shown pane moved out of its split goes back into it (upstream Place::Restore: the app's restore); a detached one is only shown.
            if !params.detached&&binding.source.restorable(params.node)&&model.node(params.node).is_some_and(|node|matches!(&node.body,Body::Pane(pane)if !pane.detached)){binding.source.submit(token,mux::herdr::drive::Plan::Restore(params.node),model);self.pending.insert(token,(owner,call));return Ok(())}
            binding.source.adapter_mut().detach(model,params.node,params.detached).map_err(|e|format!("Herdr: {e:?}"))?;
            let panes=model.nodes().iter().filter_map(|(&id,node)|(params.detached&&matches!(&node.body,Body::Pane(pane)if pane.detached)).then_some(id)).filter(|id|binding.source.adapter().key(*id).is_some()).collect();
            self.pending.insert(token,(owner,call));self.detaching.insert(token,panes);return Ok(())
        }
        if let api::command::Mux::Dismiss(params)=request{
            if params.force&&!params.check{
                binding.source.submit(token,mux::herdr::drive::Plan::Kill(params.node),model);
                self.dismissed.insert(token,api::MuxDismissed{closed:true,confirmation:false,detached:false});
            }else{self.inspecting.insert(token,command::Inspection::new(backend,params.clone(),model,&mut binding.source,token)?);}
            self.pending.insert(token,(owner,call));return Ok(())
        }
        let plan=command::plan(request,model,binding.source.adapter(),&binding.config,environment,shell).map_err(|e|e.to_string())?;
        binding.source.submit(token,plan,model);self.pending.insert(token,(owner,call));Ok(())
    }
    fn probe(&mut self,client:Client)->io::Result<()> {
        let origin=(client.owner.clone(),client.process.clone());
        if self.bindings.values().any(|binding|!binding.source.finished()&&binding.origins.get(&client.pane)==Some(&origin))||self.probes.values().any(|probe|probe.origins.get(&client.pane)==Some(&origin)){return Ok(())}
        let id=self.serial();let section=format!("native/herdr/adopt/{id}");
        // Canonical identity deduplicates aliases; connect using the observed address, which can
        // be shorter than its resolved path and therefore fit the Unix socket address limit.
        let path=client.config.socket.clone();
        let bytes=self.tape.call(&section,"canonical",crate::value::bytes(path.as_os_str().as_encoded_bytes()).encoded(),||Ok(crate::value::bytes(std::fs::canonicalize(&path)?.as_os_str().as_encoded_bytes()).encoded()))?;
        let row=crate::value::read(&bytes)?;let path=crate::value::view(&row).bytes().ok_or(io::ErrorKind::InvalidData)?;
        use std::os::unix::ffi::OsStringExt;
        let path=PathBuf::from(std::ffi::OsString::from_vec(path.into()));if !path.is_absolute(){return Err(io::ErrorKind::InvalidData.into())}
        if let Some(probe)=self.probes.values_mut().find(|probe|probe.path==path){probe.origins.insert(client.pane,origin);probe.chains.insert(client.pane,client.chain);return Ok(())}
        let socket=endpoint::socket(&self.tape,&section,&client.config.socket)?;
        let channel=Channel::connect(Address::Unix(client.config.socket.clone()),self.tape.clone(),section)?;
        self.probes.insert(id,Probe{chains:BTreeMap::from([(client.pane,client.chain.clone())]),origins:BTreeMap::from([(client.pane,origin)]),path,client,channel:Some(channel),registration:None,key:None,socket,owner:None,error:None});Ok(())
    }
    fn probes(&mut self,now:u64,native:&mut Native)->io::Result<()> {
        let mut done=Vec::new();
        for (&id,probe) in &mut self.probes {
            if let Some(channel)=&mut probe.channel{
                if probe.owner.is_none()&&probe.error.is_none(){match channel.step(){
                    Ok(Some(Io::Connected))=>{
                        let section=format!("native/herdr/adopt/{id}");
                        let verified=channel.peer().and_then(|peer|Endpoint::verify(&self.tape,&section,&probe.client.config.socket,&probe.client.config.program,&peer,probe.socket,None));
                        match verified{Ok(owner)=>probe.owner=Some(owner),Err(error)=>probe.error=Some(error.to_string())}
                    },Ok(None)=>{},Ok(Some(_))=>probe.error=Some("Herdr sent data before endpoint verification".into()),Err(error)=>probe.error=Some(error.to_string()),
                }}
                if self.ending||probe.owner.is_some()||probe.error.is_some(){channel.begin_close()?;if channel.finished()?{channel.end()?;probe.channel=None;}}
            }
            if probe.channel.is_some(){continue}
            if self.ending||probe.error.is_some(){
                if let Some(registration)=&mut probe.registration{registration.close();let _=registration.step()?;if !registration.finished(){continue}}
                done.push(id);continue
            }
            let Some(endpoint)=&probe.owner else{continue};
            if self.bindings.values().any(|binding|{let owner=binding.source.endpoint();owner.device==endpoint.device&&owner.inode==endpoint.inode&&owner.server==endpoint.server}){
                if let Some(registration)=&mut probe.registration{registration.close();let _=registration.step()?;if !registration.finished(){continue}}
                done.push(id);continue
            }
            if probe.registration.is_none(){probe.registration=Some(Registration::save(self.storage.clone(),probe.client.config.clone(),endpoint.clone(),probe.socket.2,self.tape.clone(),format!("native/herdr/adopt/{id}/registration"))?);}
            if let Some(result)=probe.registration.as_mut().expect("pending registration").step()?{
                match result{Ok((key,config,endpoint))=>{probe.key=Some(key);probe.client.config=config;probe.owner=Some(endpoint);},Err(error)=>probe.error=Some(error.to_string())}done.push(id);
            }
        }
        for id in done {
            let probe=self.probes.remove(&id).expect("released probe");
            if self.ending||probe.error.is_some(){continue}
            let Some(endpoint)=probe.owner else{continue};
            if let Some(binding)=self.bindings.values_mut().find(|binding|{let owner=binding.source.endpoint();owner.device==endpoint.device&&owner.inode==endpoint.inode&&owner.server==endpoint.server}){binding.origins.extend(probe.origins);continue}
            let key=probe.key.expect("an adopted endpoint has its private recovery registration");
            let backend=native.model.backend(&format!("herdr:{}:{}",endpoint.device,endpoint.inode),mux::Backend{kind:"herdr".into(),label:probe.client.config.session.clone(),external:true,..Default::default()});
            let mut candidates=probe.origins.iter().filter_map(|(&pane,(shell,_))|{
                let parent=probe.chains.get(&pane)?.iter().find(|parent|Some(parent.process.pid)==endpoint.parent&&parent.uid==probe.socket.2
                    &&(parent.process.seconds,parent.process.microseconds)<=(endpoint.server.seconds,endpoint.server.microseconds))?;
                // The pane's started process, whatever it has exec'd since (a Mac's own terminal: login(1)'s sh, then the
                // shell): the hook endpoint's owner is the one recorded at its start, the origin's the shell it is now.
                let (_,owner,token)=native.hooks.origins().find(|(id,owner,_)|*id==pane&&crate::hooks::same(owner,shell))?;
                Some(Creator{pane,owner:owner.clone(),parent:parent.process.clone(),token:token.to_vec()})
            });
            let creator=candidates.next();let creator=if candidates.next().is_none(){creator}else{None};
            let source=Source::new(id,backend,probe.client.config.clone(),endpoint,self.tape.clone(),&mut native.model,now);
            self.bindings.insert(id,Binding{creator,origins:probe.origins,sample:0,rounds:0,backend,config:probe.client.config,key:Some(key),source,controls:BTreeMap::new(),retry:BTreeMap::new()});
        }
        Ok(())
    }
    fn finding(&mut self,now:u64,native:&mut Native)->io::Result<()> {
        if self.finding.is_none()&&!self.finders.is_empty()&&(self.ending||self.availability.ready()){
            let key=self.finders[0].2.clone();let mut waiters=Vec::new();
            self.finders.retain(|(owner,call,wanted)|if *wanted==key{waiters.push((*owner,*call));false}else{true});
            let opened=(||->io::Result<Finding>{
                if self.ending{return Err(io::ErrorKind::Interrupted.into())}
                let program=self.availability.program().ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"Herdr is not installed."))?.to_owned();
                let id=self.serial();let section=format!("native/herdr/open/{id}");
                let mut config=Config::inherited(program,self.startup.get()?.cwd.clone(),&self.home,&self.tape,&section,None)?;
                if let Some(path)=self.startup.search_path(){config.environment.insert("PATH".into(),path.to_string_lossy().into_owned());}
                let (job,registration)=if key.is_empty()||key=="herdr"{let job=Opening::new(config,self.storage.clone(),self.tape.clone(),section,now,None,native.herdr()?)?;(Some(if key.is_empty(){job.existing()}else{job}),None)}else{
                    let uid=crate::process::observed::Observed::new(self.tape.clone(),section.clone()).uid()?;
                    (None,Some(Registration::read(self.storage.clone(),key.clone(),config,uid,self.tape.clone(),format!("{section}/registration"))?))
                };
                Ok(Finding{job,registration,key:key.clone(),binding:None,create:None,created:false,result:None,waiters:Vec::new()})
            })();
            match opened{Ok(mut finding)=>{finding.waiters=waiters;self.finding=Some(finding)},Err(error)=>for (owner,call) in waiters{self.completed.push((owner,call,Err(error.to_string())));}}
        }
        let Some(mut finding)=self.finding.take()else{return Ok(())};
        if let Some(registration)=&mut finding.registration{
            if let Some(result)=registration.step()?{
                match result{Ok((key,config,endpoint))=>{
                    finding.key=key;let id=self.serial();
                    match Opening::new(config,self.storage.clone(),self.tape.clone(),format!("native/herdr/restore/{id}"),now,Some(endpoint),native.herdr()?){Ok(job)=>finding.job=Some(job),Err(error)=>finding.result=Some(Err(error.to_string()))}
                },Err(error)=>finding.result=Some(Err(error.to_string()))}
            }
        }
        if let Some(job)=&mut finding.job{match job.step(now){
            Ok(Some(Ok(endpoint))) if finding.result.is_none()&&!self.ending=>{
                let existing=self.bindings.iter().find(|(_,binding)|{let owner=binding.source.endpoint();owner.device==endpoint.device&&owner.inode==endpoint.inode&&owner.server==endpoint.server}).map(|(&id,_)|id);
                let id=if let Some(id)=existing{id}else{
                    let id=self.serial();let config=job.config.clone();
                    let backend=native.model.backend(&format!("herdr:{}:{}",endpoint.device,endpoint.inode),mux::Backend{kind:"herdr".into(),label:config.session.clone(),external:true,..Default::default()});
                    let source=Source::new(id,backend,config.clone(),endpoint,self.tape.clone(),&mut native.model,now);
                    self.bindings.insert(id,Binding{creator:None,origins:BTreeMap::new(),sample:0,rounds:0,backend,config,key:Some(if finding.key.is_empty(){"herdr".into()}else{finding.key.clone()}),source,controls:BTreeMap::new(),retry:BTreeMap::new()});id
                };finding.binding=Some(id);
            },Ok(Some(Ok(_)))=>{},Ok(Some(Err(error)))|Err(error)=>finding.result=Some(Err(error.to_string())),Ok(None)=>{},
        }}
        if finding.result.is_none()&&let Some(id)=finding.binding{
            let binding=self.bindings.get_mut(&id).expect("opened Herdr source");
            if let Some(error)=&binding.source.error{finding.result=Some(Err(error.clone()));}
            else if binding.source.ready()&&finding.create.is_none(){
                let empty=matches!(native.model.node(binding.backend).map(|node|&node.body),Some(Body::Backend(backend))if backend.sessions.is_empty());
                if empty&&!finding.created&&!finding.key.is_empty(){
                    self.serial=self.serial.checked_add(1).expect("Herdr initial workspace identity exhausted");let token=self.serial;
                    binding.source.submit(token,mux::herdr::drive::Plan::Create{parent:binding.backend,axis:mux::Axis::Columns,cwd:Some(binding.config.directory.to_string_lossy().into_owned()),command:None,env:binding.config.pane(&native.herdr()?)},&mut native.model);
                    finding.create=Some(token);finding.created=true;
                }else if empty&&!finding.key.is_empty(){finding.result=Some(Err("Herdr did not publish its initial workspace.".into()));}
                else{if binding.key.is_none(){binding.key=Some(finding.key.clone())}finding.result=Some(Ok(binding.backend));}
            }
        }
        if finding.result.is_some(){if let Some(job)=&mut finding.job{if let Err(error)=job.close(){finding.result=Some(Err(error.to_string()));}}if let Some(registration)=&mut finding.registration{registration.close();let _=registration.step()?;}}
        if finding.result.is_some()&&finding.job.as_ref().is_none_or(Opening::finished)&&finding.registration.as_ref().is_none_or(Registration::finished){
            let result=finding.result.expect("finished Herdr open result");for (owner,call) in finding.waiters{self.completed.push((owner,call,result.clone().map(|id|api::MuxFound{id}.encoded())));}
        }else{self.finding=Some(finding);}
        Ok(())
    }
    pub fn step(&mut self,now:u64,native:&mut Native)->io::Result<()> {
        // Which stage ended Herdr's control (native.rs notes the error): the error keeps its kind, its text names the stage.
        let at=|stage:&'static str|move|error:io::Error|io::Error::new(error.kind(),format!("{stage}: {error}"));
        if !self.ending&&self.requested{self.availability.start(now).map_err(at("availability"))?;}
        self.availability.step(now).map_err(at("availability"))?;
        if self.ending||self.claims.values().any(|&(enabled,_)|enabled){
            if let Some(clients)=self.discovery.step(native).map_err(at("discovery"))?{if !self.ending{for client in clients{let _unavailable=self.probe(client);}}}
        }
        self.probes(now,native).map_err(at("probes"))?;
        self.finding(now,native).map_err(at("finding"))?;
        let mut completed=Vec::new();
        for (&id,job) in &mut self.releasing{if let Some(result)=job.job.step().map_err(at("release"))?{completed.push((id,result));}}
        for (id,result) in completed{let job=self.releasing.remove(&id).expect("completed launcher release");if result.is_ok(){self.released.push(job.client)}for (owner,call) in job.waiters{self.completed.push((owner,call,result.clone().map(|()|Vec::new())));}}
        self.viewports.retain(|pane,_|native.model.node(*pane).is_some());self.notices.retain(|pane,_|native.panes.contains_key(pane));self.show(&mut native.panes);
        for token in self.resizes.iter().filter_map(|(&token,resize)|native.model.node(resize.pane).is_none().then_some(token)).collect::<Vec<_>>(){
            self.resizes.remove(&token);if let Some((owner,call))=self.pending.remove(&token){self.completed.push((owner,call,Err("This Herdr terminal is no longer available.".into())));}
        }
        // Once the session ends, an absent controller cannot own or deliver accepted input.
        // Keep tag lengths for failed/uncertain receipts; never confirm discarded bytes as written.
        if self.ending {
            for binding in self.bindings.values() {
                for (&id,pane) in &mut native.panes {
                    if binding.source.adapter().key(id).is_none()||binding.controls.contains_key(&id){continue}
                    pane.eof=true;pane.queue.clear();
                    for token in self.resizes.iter().filter_map(|(&token,resize)|(resize.pane==id).then_some(token)).collect::<Vec<_>>(){
                        self.resizes.remove(&token);
                        if let Some((owner,call))=self.pending.remove(&token){self.completed.push((owner,call,Err("Herdr terminal disconnected before its resize was written.".into())));}
                    }
                }
            }
        }
        let queued=self.bindings.values().any(|binding|native.panes.iter().any(|(&id,pane)|binding.source.adapter().key(id).is_some()&&!pane.queue.is_empty()&&pane.ended.is_none()));
        let drain=self.ending&&self.pending.is_empty()&&self.writes.is_empty()&&self.pastes.is_empty()&&self.finding.is_none()&&!queued;
        // A lost server's space stays until another server owns its socket, as when its reconnect finds the socket changed.
        let owned=self.bindings.values().filter(|binding|binding.source.active()).map(|binding|binding.config.socket.clone()).collect::<BTreeSet<_>>();
        for binding in self.bindings.values_mut(){
            if drain||binding.source.lost()&&owned.contains(&binding.config.socket){binding.source.end();}
            binding.source.step(now,&mut native.model).map_err(at("source"))?;
            let inspections=self.inspecting.iter().filter_map(|(&token,inspection)|(inspection.backend==binding.backend).then_some(token)).collect::<Vec<_>>();
            for token in inspections{
                let result=(||->Result<Option<bool>,String>{
                    let idle=native.idle.as_mut().ok_or("The native idle inspector is unavailable.")?;
                    self.inspecting.get_mut(&token).expect("admitted Herdr close").step(&mut binding.source,idle,token)
                })();
                let result=match result{Ok(None)=>continue,Ok(Some(idle))=>Ok(idle),Err(error)=>Err(error)};
                let inspection=self.inspecting.remove(&token).expect("completed Herdr close inspection");let params=inspection.params;
                let completed=match result{
                    Err(error)=>Some(Err(error)),
                    Ok(idle)if params.check=>Some(Ok(api::MuxDismissed{closed:idle,confirmation:!idle,detached:false}.encoded())),
                    Ok(idle)=>{
                        let reply=api::MuxDismissed{closed:true,confirmation:false,detached:!idle};
                        if idle{binding.source.submit(token,mux::herdr::drive::Plan::Kill(params.node),&mut native.model);self.dismissed.insert(token,reply);None}
                        else{match binding.source.adapter_mut().detach(&mut native.model,params.node,true){
                            Err(error)=>Some(Err(format!("Herdr: {error:?}"))),
                            Ok(())=>{let panes=native.model.nodes().iter().filter_map(|(&id,node)|matches!(&node.body,Body::Pane(pane)if pane.detached).then_some(id)).filter(|id|binding.source.adapter().key(*id).is_some()).collect();self.detaching.insert(token,panes);self.dismissed.insert(token,reply);None},
                        }}
                    },
                };
                if let Some(result)=completed&&let Some((owner,call))=self.pending.remove(&token){self.completed.push((owner,call,result));}
            }
            // A topology entry is not a rendered terminal. Only view leases (while a client views this helper: herdr has one
            // controller a terminal) and accepted work own a controller.
            let demanded=native.panes.iter().filter_map(|(&id,pane)|demands(pane,native.attended).then_some(id))
                .chain(self.writes.values().map(|write|write.pane)).chain(self.resizes.values().map(|resize|resize.pane)).collect::<BTreeSet<_>>();
            binding.retry.retain(|pane,_|native.model.node(*pane).is_some()&&(demanded.contains(pane)||binding.controls.contains_key(pane)));
            for (token,result) in binding.source.take(){
                if let Some(paste)=self.pastes.remove(&token){
                    if let Some(pane)=native.panes.get_mut(&paste.pane){
                        if let Err(error)=&result{
                            // Never replay a paste whose reply was lost, or submit its following Enter without it.
                            failed_paste(pane,paste.source,paste.call,error,&mut self.receipts)?;
                        }else{paste.confirm(pane)?;}
                    }
                    if paste.source!=0{self.receipts.push((paste.source,paste.call,result.map(|_|())));}
                }
                else if let Some(finding)=&mut self.finding&&finding.create==Some(token){finding.create=None;if let Err(error)=result{finding.result=Some(Err(format!("Herdr: {error:?}")));}}
                else{let dismissed=self.dismissed.remove(&token);if let Some((owner,call))=self.pending.remove(&token){
                    if self.typed.remove(&token){self.receipts.push((owner,call,result.map(|_|())));}
                    else{self.completed.push((owner,call,result.map(|value|dismissed.map_or_else(||command::outcome(value),|reply|reply.encoded())).map_err(|e|failure(&e))));}
                }}
            }
            let panes=native.model.nodes().iter().filter_map(|(&id,node)|{
                let Body::Pane(pane)=&node.body else{return None};binding.source.adapter().key(id).map(|key|(id,key.to_owned(),pane.clone()))
            }).collect::<Vec<_>>();
            let sample=native.observation();let inspect=!self.ending&&sample!=binding.sample&&binding.source.ready();
            if inspect{binding.sample=sample;binding.rounds=binding.rounds.wrapping_add(1);}
            // A new pane (its shell not known yet) is inspected at once; a known one only now and then (upstream identifies
            // a pane once): every pane every sample kept herdr busy answering for all of a large session's panes.
            let refresh=binding.rounds%REINSPECT==0;
            for (id,target,metadata) in panes {
                if inspect&&(refresh||binding.source.process(id).is_none()&&!binding.source.unknown(id)){binding.source.inspect(id);}
                native.panes.entry(id).or_insert_with(||{let mut pane=Pane::external(metadata.tty.clone(),metadata.cols,metadata.rows);let _=pane.term.feed(b"\x1b[?2004h");pane});
                // herdr renders the pane (its frames are herdr's screen): herdr keeps its history and scrolls it.
                if let Some(pane)=native.panes.get_mut(&id){
                    // A retained lost server has no live process authority. Its tty may already
                    // be gone, so physical discovery will no longer visit it to clear this cache.
                    if !binding.source.active(){pane.unobserve();}
                    pane.tty=metadata.tty.clone();let scrolls=pane.scrolls.get_or_insert_default();if let Some(at)=binding.source.adapter().history(id){scrolls.at=at;}
                }
                if (metadata.detached||self.detaching.values().any(|panes|panes.contains(&id)))&&native.panes.get(&id).is_none_or(|pane|pane.queue.is_empty())&&!self.resizes.values().any(|resize|resize.pane==id){binding.retry.remove(&id);continue}
                if self.ending&&native.panes.get(&id).is_none_or(|p|p.queue.is_empty())&&!self.resizes.values().any(|resize|resize.pane==id){continue}
                let queued=native.panes.get(&id).map_or(0,|pane|pane.queue.len());
                let (dropped,due)=binding.retry.get(&id).map_or((0,true),|retry|retry.input(queued,now));
                if dropped>0&&!self.writes.values().any(|write|write.pane==id)&&let Some(pane)=native.panes.get_mut(&id){pane.discard(dropped)?;}
                if !self.ending&&demanded.contains(&id)&&!binding.controls.contains_key(&id)&&!binding.source.adapter().ended(id)&&due&&binding.source.ready(){
                    let endpoint=binding.source.endpoint();
                    let endpoint=endpoint.clone();
                    let (cols,rows)=size(&self.viewports,id,(metadata.cols,metadata.rows));
                    let opened=binding.source.terminal(mux::Command::Attach{pane:id,cols,rows},&mut native.model).map_err(at("attach"))?;
                    if !matches!(opened.as_slice(),[mux::Out::Open{pane,..}]if *pane==id){return Err(io::ErrorKind::InvalidData.into())}
                    let section=format!("native/herdr/control/{id}");
                    // An attach that does not start is that terminal's failure, retried as a failed attach is; never all of
                    // herdr's control (upstream 2dc162c9 controller.rs `controller`: its error answers that attach).
                    match Control::start(&binding.config,endpoint,&target,cols,rows,&self.startup.get()?.path,self.tape.clone(),section,now){
                        Ok(control)=>{binding.controls.insert(id,control);binding.retry.entry(id).or_insert(Retry{at:now,down:false,turn:false,held:0}).held=queued;},
                        Err(error)=>{
                            binding.retry.insert(id,Retry::ended(now.saturating_add(1000),queued,false,true));
                            let reason=error.to_string().chars().filter(|c|!c.is_control()).collect::<String>();
                            if let Some(pane)=native.panes.get_mut(&id){disconnected(&mut self.notices,id,pane,reason);}
                        },
                    }
                }
            }
            let mut retired=Vec::new();
            for (&pane,control) in &mut binding.controls {
                let detached=matches!(native.model.node(pane).map(|node|&node.body),Some(Body::Pane(pane))if pane.detached);
                let accepted=native.panes.get(&pane).is_some_and(|pane|!pane.queue.is_empty())||self.writes.values().any(|write|write.pane==pane)||self.resizes.values().any(|resize|resize.pane==pane);
                if !demanded.contains(&pane)&&!accepted { binding.retry.entry(pane).or_insert(Retry{at:now,down:false,turn:false,held:0}); }
                if native.model.node(pane).is_none()||drain||((!demanded.contains(&pane)||detached||self.detaching.values().any(|panes|panes.contains(&pane)))&&!accepted){control.close(now)?;}
                for event in control.step(now).map_err(at("control"))?{match event{
                    Event::Frame(bytes)=>{let attached=binding.source.adapter().attached(pane);match binding.source.frame(pane,&bytes,&mut native.model){Err(error)=>control.fail(error),Ok(())=>{if binding.source.adapter().attached(pane){binding.retry.remove(&pane);}else if attached{binding.retry.insert(pane,Retry::ended(now,0,control.ending,false));}}}},
                    Event::Written{tag,count,complete}=>if let Some(write)=self.writes.get_mut(&tag){
                        if write.pane!=pane||count>write.length.saturating_sub(write.written){return Err(io::ErrorKind::InvalidData.into())}
                        write.written+=count;if complete{let write=self.writes.remove(&tag).expect("completed input");if write.written!=write.length{return Err(io::ErrorKind::InvalidData.into())}
                            if let Some(raw)=write.raw{if let Some(pane)=native.panes.get_mut(&pane){pane.consume(raw)?;}}
                            else if let Some((owner,call))=self.pending.remove(&tag){self.completed.push((owner,call,Ok(Vec::new())));}}
                    },
                    Event::Closed{error,revoked}=>{
                        if revoked{binding.source.end();}
                        retired.push(pane);
                        for tag in self.writes.iter().filter_map(|(&tag,write)|(write.pane==pane).then_some(tag)).collect::<Vec<_>>(){
                            if let Some(write)=self.writes.remove(&tag)&&write.raw.is_none(){if let Some((owner,call))=self.pending.remove(&tag){self.completed.push((owner,call,Err("Herdr terminal disconnected before its resize was written.".into())));}}
                        }
                        if self.ending{if let Some(pane)=native.panes.get_mut(&pane){pane.eof=true;pane.queue.clear();}}
                        else if native.model.node(pane).is_none(){if let Some(pane)=native.panes.get_mut(&pane){pane.ended=Some(None);}}
                        // A terminal herdr said ended (its program exited) is not a lost attach: no reconnect; the next
                        // tree has it gone (upstream 2dc162c9 controller.rs interrupt, "closed").
                        else if demanded.contains(&pane)&&!drain&&!detached&&!binding.source.adapter().ended(pane)&&(error.is_some()||!control.ending){
                            // Herdr closing an attach itself means another client has the terminal: its turn (Retry::input).
                            let held=binding.retry.get(&pane).map_or(0,|retry|retry.held);
                            binding.retry.insert(pane,Retry::ended(now.saturating_add(1000),held,control.ending,error.is_some()));
                            let reason=error.unwrap_or_else(||"Herdr terminal disconnected.".into());
                            let reason=reason.chars().filter(|c|!c.is_control()).collect::<String>();
                            if let Some(terminal)=native.panes.get_mut(&pane){disconnected(&mut self.notices,pane,terminal,reason);}
                        }
                    },
                }}
                if !retired.contains(&pane)&&!control.ending{
                    for token in self.resizes.iter().filter_map(|(&token,resize)|(resize.pane==pane).then_some(token)).collect::<Vec<_>>(){
                        let resize=&self.resizes[&token];
                        let output=binding.source.terminal(mux::Command::Resize{id:pane,cols:resize.cols,rows:resize.rows},&mut native.model);
                        let sent=(||->io::Result<usize>{
                            let mut line=Vec::new();for out in output?{match out{mux::Out::Write(mux::Channel::Pane(id),bytes)if id==pane=>line.extend(bytes),_=>return Err(io::ErrorKind::InvalidData.into())}}
                            if line.is_empty(){return Err(io::ErrorKind::InvalidData.into())}if line.last()!=Some(&b'\n'){line.push(b'\n')}
                            let length=line.len();control.send(token,line)?;Ok(length)
                        })();
                        self.resizes.remove(&token);
                        match sent{Ok(length)=>{self.writes.insert(token,Write{pane,raw:None,length,written:0});},Err(error)=>{if let Some((owner,call))=self.pending.remove(&token){self.completed.push((owner,call,Err(error.to_string())));}}}
                    }
                }
                // An attach this side is ending takes no input (its send refuses it): the input waits for the next attach.
                if !retired.contains(&pane)&&!control.ending&&binding.retry.get(&pane).is_none_or(|retry|!retry.turn)&&!self.writes.values().any(|write|write.pane==pane)&&!self.pastes.values().any(|paste|paste.pane==pane)&&let Some(terminal)=native.panes.get_mut(&pane).filter(|p|(!p.queue.is_empty()||p.scrolls.as_ref().is_some_and(|s|!s.steps.is_empty()))&&p.ended.is_none()) {
                    // Retain the raw queue and tags until the complete native JSON line was physically written.
                    let (raw,paste)=input(terminal.queue.make_contiguous())?;
                    if let Some(text)=paste{
                        let text=text.to_owned();terminal.tag();
                        let (_,source,call,_)=*terminal.tags.front().expect("queued paste has an input tag");
                        self.serial=self.serial.checked_add(1).expect("Herdr paste identity exhausted");let token=self.serial;
                        match binding.source.paste(token,pane,&text){
                            Ok(())=>{self.pastes.insert(token,Paste{pane,raw,source,call});},
                            Err(error)=>{let error=mux::control::Failure{code:"herdr".into(),message:error.to_string()};failed_paste(terminal,source,call,&error,&mut self.receipts)?;if source!=0{self.receipts.push((source,call,Err(error)));}},
                        }
                        continue
                    }
                    if raw==0&&!terminal.queue.is_empty(){continue}
                    let bytes=terminal.queue.iter().take(raw).copied().collect::<Vec<_>>();
                    // A scroll step goes once what was typed before it was written (herdr ends its scroll on input): a
                    // wheel or page step on the attach stream, a place as herdr's pane.scroll (nobody waits for it).
                    let command=match raw{0=>match terminal.scrolls.as_mut().and_then(|s|s.steps.pop_front()).expect("a waiting scroll step"){
                        crate::native::Step::By(scroll)=>mux::Command::Scroll{pane,scroll},
                        crate::native::Step::To(offset)=>{self.serial=self.serial.checked_add(1).expect("Herdr owner identity exhausted");binding.source.seek(self.serial,pane,offset,&mut native.model);continue},
                    },_=>mux::Command::Input{pane,bytes:&bytes}};
                    let outgoing=match binding.source.terminal(command,&mut native.model){
                        Ok(out)=>out,Err(error)if matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::Unsupported)=>continue,Err(error)=>return Err(error),
                    };
                    let mut line=Vec::new();
                    for out in outgoing{match out{mux::Out::Write(mux::Channel::Pane(id),bytes)if id==pane=>line.extend(bytes),_=>return Err(io::ErrorKind::InvalidData.into())}}
                    if !line.is_empty(){
                        if line.last()!=Some(&b'\n'){line.push(b'\n')}
                        self.serial=self.serial.checked_add(1).expect("Herdr physical input identity exhausted");let tag=self.serial;let length=line.len();
                        control.send(tag,line)?;self.writes.insert(tag,Write{pane,raw:(raw!=0).then_some(raw),length,written:0});
                    }
                }
            }
            for pane in retired{binding.controls.remove(&pane);}
        }
        let detached=self.detaching.iter().filter_map(|(&token,panes)|panes.iter().all(|pane|self.bindings.values().all(|binding|!binding.controls.contains_key(pane))).then_some(token)).collect::<Vec<_>>();
        for token in detached{self.detaching.remove(&token);let dismissed=self.dismissed.remove(&token);if let Some((owner,call))=self.pending.remove(&token){self.completed.push((owner,call,Ok(dismissed.map_or_else(Vec::new,|reply|reply.encoded()))));}}
        self.finding(now,native)?;
        // This drains only events generated after Native's other adapters completed their pass.
        // A pane whose control is down keeps saying so: only its control's next frame repaints it, never a read.
        let down=self.bindings.values().flat_map(|b|b.retry.iter().filter(|(_,retry)|retry.down).map(|(&pane,_)|pane)).collect::<BTreeSet<_>>();
        for event in native.model.events(){if let mux::Event::Output(id,bytes)=event&&!down.contains(&id){
            let grid=native.model.node(id).and_then(|node|if let Body::Pane(pane)=&node.body{Some((pane.cols,pane.rows))}else{None});
            if let Some(pane)=native.panes.get_mut(&id){
                if let Some((cols,rows))=grid.map(|(cols,rows)|crate::parts::pty::grid(cols,rows))&& (pane.term.frame().display.cols,pane.term.frame().display.rows)!=(cols,rows){pane.queue.extend(pane.reflow.resize(&mut pane.term,cols,rows));}
                let _=pane.term.feed(&bytes);
                if !pane.term.frame().display.modes.bracketed_paste{let _=pane.term.feed(b"\x1b[?2004h");}
            }
        }}
        Ok(())
    }
}
#[cfg(test)]
#[path="controller.test.rs"]
mod tests;
