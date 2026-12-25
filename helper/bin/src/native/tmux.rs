//! A tmux control client borrowed from an owned native PTY. No remote PID or path is a local OS fact.
use super::{Pane,api};
use mux::{Adapter,Body,Channel,Command,Model,Out};
use std::collections::{BTreeMap,BTreeSet,VecDeque};
use mux::tmux::affinity::Affinity;
mod retained;
mod endpoint;
mod close;
mod request;
mod prefix;
mod find;
mod default;
mod stream;
mod version;
#[cfg(test)]
#[path="tmux/end.test.rs"]
mod end_test;
#[cfg(test)]
#[path="tmux/leave.test.rs"]
mod leave_test;
#[cfg(test)]
#[path="tmux/sessions.test.rs"]
mod sessions_test;
#[cfg(test)]
#[path="tmux/admission.test.rs"]
mod admission_test;

struct Controller {process:crate::process::Snapshot,members:Vec<crate::process::Snapshot>,watch:crate::process::observed::Exit}
enum Clipboard {Size(String),Read}
struct Creation {marker:String,affinity:Option<Affinity>,marked:bool,pane:Option<String>,directory:Option<String>,defaults:Option<(String,String)>,reading:bool,command:std::process::Command}
struct Opening {session:String,started:bool,ready:bool,error:Option<String>}
struct Finding {serial:u64,key:String,endpoint:endpoint::Endpoint,waiters:Vec<(u64,u64)>,
    /// A rescan of this backend after `%sessions-changed` (`rescan`): it attaches only sessions the backend never had.
    scan:Option<u16>,peer:Option<crate::channel::Channel>,query:Option<crate::channel::Channel>,bytes:Vec<u8>,backend:Option<u16>,sources:Vec<u64>,created:Vec<u64>,error:Option<String>,listed:bool,verified:bool}
struct Pending {owner:u64,call:u64,start:u64,request:api::command::Mux,before:Vec<u16>,line:u64,snapshot:bool,error:Option<String>,reply:Vec<Vec<u8>>,group:Option<String>,selection:Option<retained::Selection>,leaving:bool,creating:BTreeSet<(u64,u64)>,creation:Option<Creation>,inspection:Option<close::Inspection>,dismiss:Option<api::MuxDismissed>,
    /// Its owner cancelled it (and answered it already): its command keeps its place, its outcome reaches no one.
    cancelled:bool,
    /// A restore that has reopened its server once: an end of the client it opened is its answer, never another reopen.
    reopened:bool}
/// A call's answer reaches its owner unless the owner cancelled it (upstream client.rs cancel: answered there, at once).
fn answer(finished:&mut Vec<(u64,u64,api::Outcome)>,(owner,call,cancelled):(u64,u64,bool),outcome:api::Outcome){if !cancelled{finished.push((owner,call,outcome))}}
struct Source {
    /// Its client read `%sessions-changed` since the last step (`Tmux::rescan`).
    sessions_changed:bool,
    carrier:Option<u16>,adopting:bool,provisional:bool,identified:bool,identity:Option<String>,identifying:u64,socket:Option<String>,expired:bool,checked:Option<u64>,ended:bool,
    /// A write its transport refused (the client stopped reading as it left): nothing more is written, and the source
    /// ends with this failure only when its stream does, so the stream's own verdict (%exit: gone) answers first (upstream
    /// client.rs refuse).
    refused:Option<String>,
    /// A client seen gone (or no longer owning its carrier) ends one step later, once what it wrote before has been read.
    lost:Option<String>,held:Vec<Pending>,recovering:u64,recovered:Option<Vec<u8>>,started:bool,restart:Option<Vec<u8>>,clipboard:BTreeMap<u64,Clipboard>,copies:VecDeque<Vec<u8>>,control:VecDeque<(u64,VecDeque<u8>)>,written:u64,controller:Option<Controller>,backend:u16,adapter:mux::tmux::Tmux,lines:mux::Lines,pending:VecDeque<Pending>,writes:Vec<(u64,u64,u16,Vec<(usize,u64,u64,Option<i32>)>,bool)>,capture:super::capture::Capture,default:String,known:BTreeSet<u16>,sizes:BTreeMap<u16,(u16,u16)>,available:BTreeMap<u16,(u16,u16)>,sized:bool,retained:retained::Retained,active:bool,trailer:Option<Vec<u8>>,probe:u64,endpoint:Option<endpoint::Endpoint>,channel:Option<crate::channel::Channel>,peer:Option<crate::channel::Channel>,verified:bool,serial:u64,opening:Option<Opening>}
#[derive(Default)]
pub(crate) struct Tmux {
    steady:bool,bound:bool,appeared:BTreeSet<u16>,held:BTreeMap<u16,u64>,
    /// The panes Slow connection mode holds (Native::hold): each control client pauses those of its own (Capture::window).
    windowed:BTreeSet<u16>,
    /// Backends listing their server's sessions after `%sessions-changed` (`rescan`): whether another notification came
    /// meanwhile, so the list is read once more.
    scans:BTreeMap<u16,bool>,
    /// The sessions each backend ever had a client for (tmux never reuses a session id): a rescan never attaches them again.
    attached:BTreeMap<u16,BTreeSet<String>>,
    /// Terminals whose control stream was refused in this step (`input`): another header there is plain output without
    /// asking again until the next step, so a flood of headers costs one process inspection a step.
    refusing:BTreeSet<u16>,
    pub revision:u64,pub events:VecDeque<(u64,api::PtyHappened)>,carriers:BTreeMap<u16,u64>,sources:BTreeMap<u64,Source>,partial:BTreeMap<u16,Vec<u8>>,claims:BTreeMap<u64,(bool,bool)>,program:Option<String>,native_window_labels:bool,availability:Option<version::Version>,version_program:Option<String>,initialized:bool,finished:Vec<(u64,u64,api::Outcome)>,tape:Option<crate::tape::Tape>,finding:VecDeque<Finding>,next:u64,closed:BTreeSet<u64>,factory:Option<u16>,defaults:VecDeque<default::Opening>,path:Option<std::ffi::OsString>}
impl Source {
    /// An SSH login may find tmux even when the helper cannot. Keep the executable scoped to this server.
    fn program(&self,found:Option<&str>)->Result<String,String>{
        self.endpoint.as_ref().map_or(found,|endpoint|endpoint.program(found))
            .map(str::to_owned).ok_or_else(||"tmux is not installed".to_owned())
    }
    fn new(backend:u16,default:String,carrier:Option<u16>)->Self{
        let mut adapter=mux::tmux::Tmux::new(true,backend);adapter.retain();
        Self{sessions_changed:false,carrier,adopting:carrier.is_some(),provisional:carrier.is_some(),identified:carrier.is_none(),identity:None,identifying:0,socket:None,expired:false,checked:None,ended:false,refused:None,lost:None,held:Vec::new(),recovering:0,recovered:None,started:false,restart:None,clipboard:BTreeMap::new(),copies:VecDeque::new(),control:VecDeque::new(),written:0,controller:None,backend,adapter,lines:mux::Lines::new(32*1024*1024),pending:VecDeque::new(),writes:Vec::new(),capture:Default::default(),default,known:BTreeSet::new(),sizes:BTreeMap::new(),available:BTreeMap::new(),sized:false,retained:Default::default(),active:true,trailer:None,probe:0,endpoint:None,channel:None,peer:None,verified:false,serial:0,opening:None}
    }
    /// It ended for `why`, the one end of every failure (an ended source is not ended again, as upstream's Client::finish):
    /// its calls and a restore opening it fail with it (answered once each, step), nothing more is written to its client,
    /// its own clients stop (their end is joined at release), and a borrowed client's later output is its terminal's again,
    /// as upstream reads a refused stream as plain output (core control.rs terminal_unavailable, app Surface.plain): only
    /// tmux's own %exit is followed by its ST.
    fn end(&mut self,why:String){
        let why=self.refused.take().unwrap_or(why);
        if !self.active&&self.opening.as_ref().is_none_or(|o|o.error.is_some()){return}
        note!("dispatch-helper: a tmux control client ended: {why}");
        self.active=false;self.trailer=None;self.control.clear();self.controller=None;for pending in &mut self.pending{pending.error.get_or_insert_with(||why.clone());}
        if let Some(opening)=&mut self.opening{opening.error.get_or_insert_with(||why.clone());}
        for channel in self.channel.iter_mut().chain(self.peer.iter_mut()){let _=channel.begin_close();}
    }
    /// A typed attach keeps what was detached from this server (its retained views): the app restores it.
    fn adopt(&mut self,panes:&mut BTreeMap<u16,Pane>){
        self.adopting=false;self.provisional=false;
        for (&pane,value) in panes.iter_mut().filter(|(pane,_)|self.adapter.key(**pane).is_some()){
            let _=pane;value.tags.clear();value.queue.clear();value.eof=false;
        }
    }
}
pub(super) fn failure(error:mux::Error)->String{format!("tmux: {error:?}")}
/// The node a request acts on, as its sources know it: a backend's own (a new space under it) is its active pane.
fn subject(node:u16,model:&mux::Model)->Option<u16>{if matches!(model.node(node).map(|n|&n.body),Some(Body::Backend(_))){model.resolve(node)}else{Some(node)}}
/// The source a request goes to among a backend's (one control client per attached session: `(source, knows the
/// request's node)`): the one that knows the node, else the first. The first alone sent a request about another
/// session's window to a client that cannot name it ("the native tmux destination is not known").
fn route(candidates:&[(u64,bool)])->Option<u64>{candidates.iter().find(|(_,knows)|*knows).or(candidates.first()).map(|(id,_)|*id)}
use mux::tmux::quote;
impl Tmux {
    /// The panes Slow connection mode holds now (Native::hold), paused at each client's next step.
    pub fn window(&mut self,panes:BTreeSet<u16>){self.windowed=panes;}
    pub fn features(&mut self,features:&[String]){self.bound|=features.iter().any(|f|f=="topology.bound");self.steady|=features.iter().any(|f|f=="sizes.steady");}
    pub fn bound(&self)->bool{self.bound}
    pub fn awaiting_topology(&self,backend:u16)->bool{self.bound&&!self.appeared.contains(&backend)}
    /// Upstream topology.bound: only the first tree waits for discovery, never more than a second. An omitted
    /// feature preserves older publication; a backend that appeared already is never held again.
    pub fn holds_topology(&mut self,backend:u16,now:u64,waiting:bool)->bool{
        if !self.bound||self.appeared.contains(&backend){self.appeared.insert(backend);return false}
        if waiting&&now<*self.held.entry(backend).or_insert_with(||now.saturating_add(1000)){return true}
        self.held.remove(&backend);self.appeared.insert(backend);false
    }
    pub fn deadline(&self,now:u64)->Option<u64>{self.sources.values().any(|source|source.opening.as_ref().is_some_and(|opening|!opening.started&&opening.error.is_none())).then_some(now).into_iter().chain(self.held.values().copied().filter(|at|*at>now)).chain(self.availability.as_ref().and_then(|v|v.deadline())).min()}
    pub fn initialize(&mut self,tape:&crate::tape::Tape,path:Option<&std::ffi::OsStr>)->std::io::Result<()>{
        if self.initialized{return Ok(())}
        self.path=path.map(std::ffi::OsStr::to_owned);
        use crate::value;
        let bytes=tape.call("native/tmux","program",value::null().encoded(),||{
            // A working directory removed meanwhile resolves relative entries against the root: tmux is then not found
            // there, never this helper's end.
            let program=match path{Some(path)=>crate::launch::locate("tmux",path,&std::env::current_dir().unwrap_or_else(|_|"/".into())),None=>crate::launch::program("tmux")}.ok();
            // Old recordings have the bare path or null and keep their original strictly checked control writes.
            Ok(value::map(vec![("path",program.map_or_else(value::null,|p|value::text(&p.to_string_lossy()))),("nativeWindowLabels",value::boolean(true))]).encoded())
        })?;
        let owned=value::read(&bytes)?;let row=value::view(&owned);
        self.program=row.get("path").unwrap_or(row).string().map(str::to_owned);
        self.native_window_labels=row.get("nativeWindowLabels").and_then(value::View::boolean)==Some(true);
        self.tape=Some(tape.clone());self.initialized=true;Ok(())
    }
    pub fn searched(&mut self,tape:&crate::tape::Tape,path:&std::ffi::OsStr)->std::io::Result<()>{self.initialized=false;self.initialize(tape,Some(path))}
    fn uuid(&self)->Result<String,String>{
        let bytes=self.tape.as_ref().ok_or("tmux was not initialized")?.call("native/tmux","uuid",crate::value::null().encoded(),||{use std::io::Read;let mut bytes=[0u8;16];std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;Ok(crate::value::bytes(&bytes).encoded())}).map_err(|e|e.to_string())?;
        let owned=crate::value::read(&bytes).map_err(|e|e.to_string())?;let bytes=crate::value::view(&owned).bytes().filter(|v|v.len()==16).ok_or("invalid tmux group identity")?;
        let mut bytes=bytes.to_vec();bytes[6]=(bytes[6]&15)|64;bytes[8]=(bytes[8]&63)|128;
        let mut text=String::new();for (at,byte) in bytes.iter().enumerate(){use std::fmt::Write;if matches!(at,4|6|8|10){text.push('-')}write!(text,"{byte:02X}").expect("String write");}Ok(text)
    }
    /// A bounded version query; never block the helper's carrier while a program answers.
    pub fn versions(&mut self,startup:std::rc::Rc<super::Startup>,now:u64)->std::io::Result<()> {
        if self.version_program!=self.program {
            if let Some(query)=&mut self.availability{query.close()?;query.step(now)?;if !query.finished(){return Ok(())}}
            self.availability=None;self.version_program=self.program.clone();
        }
        if self.availability.is_none()&&let (Some(program),Some(tape))=(&self.program,&self.tape){
            self.availability=Some(version::Version::new(startup,tape.clone(),program.into()));
        }
        if let Some(query)=&mut self.availability{query.start(now)?;query.step(now)?;}
        Ok(())
    }
    pub fn catalog_ready(&self)->bool{self.program.is_none()||self.availability.as_ref().is_some_and(|v|v.ready())}
    /// A typed attach can identify a server even without a launcher on PATH. The app needs the kind to
    /// claim that client and open its backend by id. Only a discovered program can start a new server.
    pub fn advertised(&self,known_server:bool)->Option<api::MuxMultiplexer>{
        (known_server||self.program.is_some()).then(||api::MuxMultiplexer{kind:api::MuxKind::TMUX,external:true,version:self.availability.as_ref().and_then(|v|v.version()).map(str::to_owned),program:self.program.clone(),..Default::default()})
    }
    pub fn claim(&mut self,owner:u64,enabled:bool,close:bool){self.claims.insert(owner,(enabled,close));}
    pub fn release(&mut self,owner:u64){self.claims.remove(&owner);self.closed.remove(&owner);}
    /// A cancelled call is its owner's to answer, at once (upstream client.rs cancel): a written command stays queued so
    /// tmux's replies keep their order, and nothing waits on it (no close). Whether it was a call of tmux's.
    pub fn cancel(&mut self,owner:u64,call:u64)->bool{
        let key=(owner,call);let before=self.finished.len();self.finished.retain(|(o,c,_)|(*o,*c)!=key);
        let mut waiting=false;
        for pending in self.sources.values_mut().flat_map(|s|s.pending.iter_mut().chain(&mut s.held)).filter(|p|(p.owner,p.call)==key){pending.cancelled=true;waiting=true;}
        for finding in &mut self.finding{let len=finding.waiters.len();finding.waiters.retain(|w|*w!=key);waiting|=len!=finding.waiters.len();}
        for opening in &mut self.defaults{let len=opening.waiters.len();opening.waiters.retain(|w|*w!=key);waiting|=len!=opening.waiters.len();if opening.waiters.is_empty(){opening.error.get_or_insert_with(||"the tmux default request was cancelled".into());}}
        waiting||before!=self.finished.len()
    }
    /// An app that leaves for good is the helper's end: the clients its terminals carry are fed no more and the helper's
    /// own clients end with it, so each ends now and every call it holds is answered (upstream on stdio EOF: control.rs
    /// leave, then the helper exits, its own clients with it).
    pub fn leave(&mut self){for source in self.sources.values_mut(){source.end("the app left".into());}}
    pub fn client(&self,origin:u16)->Option<api::MuxClient>{self.carriers.get(&origin).and_then(|id|self.sources.get(id)).filter(|s|s.active&&!s.adopting&&s.channel.is_none()).map(|source|api::MuxClient{backend:source.backend,kind:api::MuxKind::TMUX})}
    fn scoped(&self,origin:u16)->Option<(u64,&Source)>{
        let stream=*self.carriers.get(&origin)?;let source=self.sources.get(&stream)?;
        (source.active&&!source.adopting&&source.channel.is_none()&&source.identified&&(source.endpoint.is_some()||source.identity.is_some())).then_some((stream,source))
    }
    pub fn owns_event(&self,origin:u16,stream:u64)->bool{self.scoped(origin).is_some_and(|(id,_)|id==stream)}
    pub fn owns(&self,origin:u16,node:u16,model:&mux::Model)->bool{
        let Some((_,source))=self.scoped(origin)else{return false};
        let panes=|window:&mux::Window|window.layout.as_ref().is_some_and(|layout|{let panes=layout.panes();!panes.is_empty()&&panes.iter().all(|id|source.adapter.process(*id).is_some())});
        match model.node(node).map(|n|&n.body){
            Some(mux::Body::Backend(_))=>node==source.backend,
            Some(mux::Body::Session(s))=>!s.windows.is_empty()&&s.windows.iter().all(|id|model.node(*id).is_some_and(|n|matches!(&n.body,mux::Body::Window(w)if panes(w)))),
            Some(mux::Body::Window(w))=>panes(w),Some(mux::Body::Pane(_))=>source.adapter.process(node).is_some(),_=>false,
        }
    }
    /// Control clients in terminals are taken unless the claims turned tmux off (upstream backends.claim: enabled:false stops claiming; none yet claims).
    pub fn taking(&self)->bool{self.claims.is_empty()||self.claims.values().any(|&(enabled,_)|enabled)}
    pub fn enabled(&self,owner:u64)->bool{self.claims.get(&owner).is_some_and(|&(enabled,_)|enabled)}
    pub fn hiding(&self,owner:u64)->bool{self.claims.get(&owner).is_some_and(|&(enabled,close)|enabled&&close)}
    pub fn hidden(&self,owner:u64,origin:u16)->bool{self.client(origin).is_some()&&self.hiding(owner)}
    pub fn backend(&self,node:u16,model:&mux::Model)->Option<u16>{
        if self.factory==Some(node){return Some(node)}
        if let Some(source)=self.sources.values().find(|s|s.retained.views.contains_key(&node)){return Some(source.backend)}
        let mut at=Some(node);for _ in 0..5{let id=at?;if self.sources.values().any(|s|s.backend==id){return Some(id)}at=model.node(id)?.parent;}None
    }
    pub fn key(&self,node:u16)->Option<String>{self.sources.values().find_map(|s|if s.backend==node{s.endpoint.as_ref().map(|e|e.key(&e.identity()))}else{s.adapter.key(node).map(str::to_owned)})}
    pub fn process(&self,pane:u16)->Option<(u16,mux::tmux::Process)>{self.sources.values().filter(|s|s.active&&s.channel.is_none()).find_map(|source|Some((source.carrier?,source.adapter.process(pane)?)))}
    pub fn owned(&self,pane:u16)->Option<(api::SshProcess,u32)>{self.sources.values().filter(|s|s.active).find_map(|s|{
        let tuple=s.adapter.process(pane)?;let endpoint=s.endpoint.as_ref()?;
        (s.channel.as_ref()?.pid==Some(tuple.client)&&endpoint.server.pid==tuple.server).then(||(endpoint.server.clone(),tuple.pid))
    })}
    /// A tmux backend none of whose control clients runs or is opening (its only channel): whether one ended cleanly
    /// (%exit: its server still says what is left) rather than cut off (nothing more is known).
    pub fn offline(&self,backend:u16)->Option<bool>{let sources=||self.sources.values().filter(move|s|s.backend==backend);(sources().next().is_some()&&!sources().any(|s|s.active||s.opening.is_some())).then(||sources().any(|s|s.ended))}
    pub fn live(&self,origin:u16)->bool{self.sources.values().any(|s|s.carrier==Some(origin)&&s.active)}
    /// A tmux client in the terminal reads its input until it ends (%exit) and, a client of this machine, drops what it did
    /// not read as it exits (client.c: ST, then tcsetattr TCSAFLUSH): its input waits until it exited. A remote one's end
    /// comes a round trip before what is written after it. Not once the helper's own client carries the source (a
    /// restore): the terminal is its shell's again.
    pub fn holds(&self,origin:u16)->bool{self.sources.values().any(|s|s.carrier==Some(origin)&&s.channel.is_none()&&(s.active||(s.endpoint.is_some()&&s.controller.is_some()&&s.lost.is_none())))}
    /// A client of this machine in the terminal said its control stream ended (%exit) and has not exited yet: one started
    /// with wait-exit (tmux control-mode flag) exits only once it reads an empty line, which `holds` would keep from it.
    pub fn ending(&self,origin:u16)->bool{self.sources.values().any(|s|s.carrier==Some(origin)&&s.channel.is_none()&&!s.active&&s.endpoint.is_some()&&s.controller.is_some()&&s.lost.is_none())}
    /// An explicitly detached pane whose control stream ended has no live view, but its server keeps it.
    pub fn detached_view_ended(&self,pane:u16)->bool{
        let mut detached=false;
        for source in self.sources.values(){
            let Some(key)=source.adapter.key(pane)else{continue};
            if source.active{return false}
            detached|=source.ended&&source.retained.hidden.contains(key);
        }
        detached
    }
    // The source retains its observed topology after transport loss; only explicit detach hides its panes.
    pub fn visible(&self,pane:u16)->bool{self.sources.values().all(|s|((s.opening.is_none()&&!s.provisional)||(s.backend!=pane&&s.adapter.key(pane).is_none()))&&s.visible(pane))}
    /// An accepted close of an owned gateway dismisses its imported view; losing its transport does not.
    pub fn disconnect(&mut self,origin:u16,backend:u16,key:&str,model:&mut mux::Model){
        if self.key(backend).as_deref()!=Some(key){return}
        let Some(source)=self.carriers.get(&origin).and_then(|id|self.sources.get_mut(id)).filter(|source|source.carrier==Some(origin)&&source.backend==backend&&!source.adopting&&!source.expired)else{return};
        let selections=model.nodes().iter().filter(|(id,node)|matches!(node.body,Body::Session(_))&&source.adapter.key(**id).is_some()).filter_map(|(&id,_)|source.selection(id,model).ok()).collect::<Vec<_>>();
        for selection in selections{source.remember(&selection,model);}
        model.commit();
    }
    /// A retained pane's view names the live pane's own id: only while that id is still the pane its view kept (a pane
    /// that ended leaves its id free for a node created later, which would then be named twice in one tree).
    pub fn retained(&self,backend:u16,model:&Model)->api::MuxTree{self.sources.values().filter(|s|s.backend==backend).flat_map(|s|s.retained.views.values().filter(|view|!view.selection.panes.is_disjoint(&s.retained.hidden)).map(move |view|(s,view))).fold(api::MuxTree::default(),|mut tree,(s,view)|{
        tree.sessions.extend(view.tree.sessions.clone());
        tree.detached.extend(view.tree.detached.iter().cloned().map(|mut window|{window.panes.retain(|pane|matches!(model.node(pane.id).map(|node|&node.body),Some(Body::Pane(_)))&&s.adapter.key(pane.id).is_some_and(|key|view.selection.panes.contains(key)));window}));
        tree})}
    /// The control client a terminal's stream comes from: the carrier's foreground job, verified to read for a tmux client
    /// or a known transport (`Observed::control`), with its exit watched. Asked once when a stream starts (`input`, so a
    /// refused stream never becomes a source) and again by a borrowed source that has none (`step`).
    fn controller(tape:&crate::tape::Tape,section:&str,carrier:Option<u16>,panes:&BTreeMap<u16,Pane>)->Result<Controller,String>{
        let observed=crate::process::observed::Observed::new(tape.clone(),section.into());
        let client=carrier.and_then(|id|panes.get(&id)).filter(|p|p.owned()).and_then(|p|p.pid().zip(p.master.as_ref()))
            .ok_or_else(||std::io::Error::from(std::io::ErrorKind::NotFound)).and_then(|(carrier,fd)|observed.control(carrier,fd));
        let (client,members)=client.map_err(|error|format!("the tmux control client could not be verified: {error}"))?;
        let registered=crate::process::observed::Exit::new(tape.clone(),section.into(),client.process.clone());
        let checked=registered.and_then(|watch|observed.sample(client.process.pid).map(|after|(watch,after.process==client.process&&after.uid==client.uid&&after.tty==client.tty)));
        match checked{
            Ok((watch,true))=>Ok(Controller{process:client,members,watch}),
            result=>Err(result.err().map_or_else(||"the tmux control client changed during exit registration".into(),|e|format!("the tmux control client could not be retained: {e}"))),
        }
    }
    fn write(origin:u64,source:&mut Source,outgoing:Vec<Out>,panes:&mut BTreeMap<u16,Pane>)->Result<(),String>{
        if source.refused.is_some(){return Ok(())}
        let start=source.adapter.sequence().checked_sub(outgoing.len() as u64).ok_or("the tmux command sequence changed")?;
        for (index,out) in outgoing.into_iter().enumerate(){match out{Out::Write(Channel::Control,mut bytes)=>{if bytes.last()!=Some(&b'\n'){bytes.push(b'\n')}if let Some(channel)=&mut source.channel{channel.send(0,bytes).map_err(|e|e.to_string())?;}else{let origin=source.carrier.ok_or("the tmux controller has no borrowed carrier")?;let _=panes.get(&origin).ok_or("the tmux carrier ended")?;source.control.push_back((start+index as u64+1,bytes.into()));}},_=>return Err("tmux emitted a non-control transport operation".into())}}Ok(())
    }
    fn join<'a>(channels:impl Iterator<Item=&'a mut Option<crate::channel::Channel>>,fault:&mut Option<String>)->bool{
        let mut done=true;
        for slot in channels{let Some(channel)=slot else{continue};
            match channel.begin_close().and_then(|()|channel.finished()){
                Ok(false)=>{done=false;continue},Err(error)=>{fault.get_or_insert_with(||error.to_string());if !channel.joined(){done=false;continue}},Ok(true)=>{},
            }
            if let Err(error)=channel.end(){fault.get_or_insert_with(||error.to_string());if !channel.joined(){done=false;continue}}
            *slot=None;
        }done
    }
    pub fn submit(&mut self,owner:u64,call:u64,request:api::command::Mux,node:u16,model:&mux::Model,prepared:Option<std::process::Command>,carrier:Option<u16>)->Result<(),String>{
        let backend=self.backend(node,model).ok_or("the tmux backend is not known")?;
        let group=match &request{api::command::Mux::Move(p)=>Some(p.parent),api::command::Mux::Create(p)=>Some(p.parent),_=>None}.filter(|id|model.node(*id).is_some_and(|n|matches!(n.body,Body::Backend(_)))).map(|_|self.uuid()).transpose()?;
        let creation=if matches!(&request,api::command::Mux::Create(_)){Some(Creation{marker:self.uuid()?,affinity:None,marked:false,pane:None,directory:None,defaults:None,reading:false,command:prepared.ok_or("the tmux launch was not prepared")?})}else{None};
        let stream=carrier.map(|origin|self.carriers.get(&origin).copied().ok_or("the owned tmux carrier ended")).transpose()?;
        let target=subject(node,model);let candidates=self.sources.iter().filter(|(id,s)|s.backend==backend&&stream.is_none_or(|stream|stream==**id)).map(|(&id,s)|(id,target.is_some_and(|target|s.adapter.key(target).is_some()))).collect::<Vec<_>>();
        let chosen=route(&candidates).ok_or("the owned tmux source ended")?;let source=self.sources.get_mut(&chosen).expect("routed tmux source");
        let selection=if matches!(request,api::command::Mux::Detach(_)|api::command::Mux::Kill(_)|api::command::Mux::Dismiss(_)){Some(source.selection(node,model)?)}else{None};
        let creating=if matches!(&request,api::command::Mux::Detach(p) if p.detached)||matches!(&request,api::command::Mux::Kill(_)|api::command::Mux::Dismiss(_)){source.pending.iter().filter_map(|pending|{
            let api::command::Mux::Create(p)=&pending.request else{return None};let mut at=Some(p.parent);
            for _ in 0..5{let id=at?;if id==node{return Some((pending.owner,pending.call))}at=model.node(id)?.parent;}
            None
        }).collect()}else{BTreeSet::new()};
        source.pending.push_back(Pending{owner,call,start:0,request,before:Vec::new(),line:0,snapshot:false,error:None,reply:Vec::new(),group,selection,leaving:false,creating,creation,inspection:None,dismiss:None,cancelled:false,reopened:false});Ok(())
    }
    /// A failure of the control stream carried by pane `origin` (none: not known whose) is its source's end (before
    /// the source exists: the stream's; not known whose: every source's), never the helper's.
    pub fn fail(&mut self,origin:Option<u16>,why:String){
        let carried=origin.map(|origin|{self.partial.remove(&origin);self.carriers.get(&origin).copied()});
        for (id,source) in &mut self.sources{if carried.is_none_or(|carried|carried==Some(*id)){source.end(why.clone());}}
    }
    pub fn step(&mut self,sample:u64,model:&mut mux::Model,panes:&mut BTreeMap<u16,Pane>,login:Option<u16>)->Result<(),String>{
        let tape=self.tape.as_ref().expect("initialized tmux");
        self.refusing.clear();
        for (&origin,source) in &mut self.sources{
            // A failure of one source (its control client ended, a write to it failed) ends that source alone.
            let section=format!("native/tmux/{origin}/controller");
            let stepped=(||->Result<(),String>{
            // A client seen gone a step ago: what it wrote before it ended (its %exit) has been read since.
            if let Some(why)=source.lost.take(){source.controller=None;source.end(why);}
            for bytes in source.copies.drain(..){self.events.push_back((origin,api::PtyHappened::Copy(api::PtyHappenedCopy{location:b'c',contents:vec![api::PtyData{mime:"text/plain".into(),data:bytes}]})));}
            if source.active{source.checked=None;}
            source.sizes.retain(|id,_|model.node(*id).is_some());source.available.retain(|id,_|model.node(*id).is_some());
            if source.opening.as_ref().is_some_and(|o|!o.started&&o.error.is_none()){
                let session=source.opening.as_ref().expect("opening source").session.clone();
                let program=source.program(self.program.as_deref())?;
                let result=Self::restore(origin,source,tape,&program,model,panes,&session);
                let opening=source.opening.as_mut().expect("opening source");
                match result{Ok(started)=>opening.started=started,Err(error)=>opening.error=Some(error)}
            }
            if source.active&&source.channel.is_none()&&source.controller.is_none(){
                match Self::controller(tape,&section,source.carrier,panes){Ok(controller)=>source.controller=Some(controller),Err(why)=>source.end(why)}
            }
            if let Some(controller)=&mut source.controller{
                let result=match controller.watch.poll(){Ok(true)=>Some(Ok(())),Ok(false)=>None,Err(error)=>Some(Err(error))};
                if let Some(result)=result{source.lost.get_or_insert(result.err().map_or_else(||"the tmux control client exited".into(),|error|format!("the tmux control exit observation failed: {error}")));}
            }
            if let Some(channel)=&mut source.channel{
                let (mut events,mut failure)=(Vec::new(),None);
                for _ in 0..256{match channel.step(){
                    Ok(Some(event))=>events.push(event),Ok(None)=>break,
                    Err(error) if source.refused.is_none()&&!channel.writable()=>{source.refused=Some(error.to_string());},
                    Err(error)=>{failure=Some(error.to_string());break},
                }}
                // What was read before a failure is still the client's: its %exit is its verdict.
                for event in events{match event{
                    crate::channel::Event::Stdout(bytes)=>{Self::receive(origin,source,&bytes,tape,model,panes)?;},
                    crate::channel::Event::Exit{..}|crate::channel::Event::Eof{stderr:false}=>source.end("the tmux control client exited".into()),
                    _=>{},
                }}
                if let Some(failure)=failure{return Err(failure)}
            }else if source.active&&source.carrier.and_then(|id|panes.get(&id)).is_none_or(|p|p.eof||p.ended.is_some()){source.end("the tmux carrier terminal ended".into());}
            if let Some(opening)=&mut source.opening&&opening.started{
                if !source.active{opening.error.get_or_insert_with(||"the tmux controller ended before its restored snapshot".into());}
                else if source.adapter.ready(){
                    if source.adapter.native_session()!=Some(opening.session.as_str()){opening.error=Some("the restored tmux client attached another native session".into());}
                    else{opening.ready=true;}
                }
            }
            if source.active&&source.refused.is_none(){
                let mut outgoing=Vec::new();source.capture.window(&mut source.adapter,model,&self.windowed,&mut outgoing);
                if !outgoing.is_empty(){source.capture.start(&mut source.adapter,model,&mut outgoing);Self::write(origin,source,outgoing,panes)?;}
            }
            if source.identity.is_none()&&let Some(endpoint)=&source.endpoint&&let Some(session)=source.adapter.native_session(){source.identity=Some(format!("local:{}|{session}",endpoint.identity()));}
            if !source.active&&!source.expired&&source.checked!=Some(sample)&&let Some(endpoint)=&source.endpoint{
                source.checked=Some(sample);
                if endpoint.gone(tape,&format!("native/tmux/{origin}/server")).map_err(|error|error.to_string())?{
                    source.expired=true;source.identity=None;source.adapter.clear(model);
                    for pending in source.held.drain(..){answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Error("the tmux server ended before the creation could be confirmed; its outcome is uncertain".into()));}
                    for id in source.retained.views.keys().copied().collect::<Vec<_>>(){model.remove(id);}
                    source.retained=Default::default();
                }
            }
            Ok(())
            })();
            if let Err(why)=stepped{source.end(why);}
            // Whatever ended it, however often that failure repeats, its calls are answered here, each once.
            // An ended source keeps its client's exit watch (its controller): the terminal's input waits for that exit (holds).
            if !source.active{
                source.control.clear();source.writes.clear();source.clipboard.clear();source.lines.take();
                for (&id,pane) in panes.iter_mut().filter(|(id,_)|source.adapter.key(**id).is_some()){
                    let _=id;pane.eof=true;pane.queue.clear();pane.unobserve();
                }
            }
            if let Some(pending)=source.pending.front(){
                if matches!(&pending.request,api::command::Mux::Kill(p) if source.retained.views.contains_key(&p.node)){
                    let pending=source.pending.pop_front().expect("forget request");let api::command::Mux::Kill(p)=pending.request else{unreachable!()};
                    source.retained.views.remove(&p.node);model.remove(p.node);answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Ok(pending.dismiss.map_or_else(Vec::new,|reply|reply.encoded())));
                }
            }
            if !source.active&&source.pending.front().is_some_and(|p|p.leaving){
                let pending=source.pending.pop_front().expect("leaving request");
                if let Some(error)=pending.error{answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Error(error));}
                else{source.remember(pending.selection.as_ref().expect("admitted selection"),model);answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Ok(pending.dismiss.map_or_else(Vec::new,|reply|reply.encoded())));}
            }
            if !source.active&&!source.pending.front().is_some_and(|p|p.inspection.is_some()){
                // A restore never written to the client that ended came after that end, as far as that client knows: it
                // reopens the server like one submitted then (upstream mux.rs: a restore's lost control client reopens), once.
                let (borrowed,written,expired)=(source.channel.is_none(),source.written,source.expired);
                if let Some(pending)=source.pending.front_mut()&&!expired&&matches!(&pending.request,api::command::Mux::Detach(p) if !p.detached)
                    &&!pending.reopened&&(pending.line==0||(borrowed&&written<=pending.start)){pending.error=None;pending.line=0;}
                if let Some(pending)=source.pending.front(){
                    if !source.expired&&pending.error.is_none()&&matches!(&pending.request,api::command::Mux::Detach(p) if !p.detached){
                        let session=pending.selection.as_ref().expect("admitted retained selection").session.clone();
                        source.pending.front_mut().expect("restore request").reopened=true;
                        if let Err(error)=source.program(self.program.as_deref()).and_then(|program|Self::restore(origin,source,tape,&program,model,panes,&session)){
                            let pending=source.pending.pop_front().expect("restore request");answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Error(error));
                        }
                    }else if !source.expired&&!source.ended&&source.pending.front().is_some_and(|p|p.creation.is_some()&&p.line>0&&(source.channel.is_some()||source.written>p.start)&&!self.closed.contains(&p.owner)){
                        source.held.push(source.pending.pop_front().expect("unconfirmed creation"));
                    }else if source.pending.front().is_some_and(|p|p.snapshot&&Self::plain(&p.request)){
                        // Its command had its reply: an end before the read after it is that later topology, not this
                        // result (upstream actions.rs mutate).
                        let pending=source.pending.pop_front().expect("replied mutation");answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Ok(Vec::new()));
                    }else if source.ended{
                        // tmux ended this client itself (%exit: its session or server is gone): so are the request's targets,
                        // which is what a close asked (upstream client.rs finish `exited`: gone, the app's "expired"; close.rs kill: a clean end).
                        let pending=source.pending.pop_front().expect("exited request");
                        answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),if matches!(pending.request,api::command::Mux::Kill(_)){api::Outcome::Ok(pending.dismiss.map_or_else(Vec::new,|reply|reply.encoded()))}else{api::Outcome::Gone});
                    }else{let pending=source.pending.pop_front().expect("ended request");let reason=if pending.line==0||(source.channel.is_none()&&source.written<=pending.start){"the tmux controller ended before the command was written"}else{"the tmux controller ended; the written command's outcome is uncertain"};let reason=pending.error.map_or_else(||reason.to_owned(),|error|format!("{reason}: {error}"));answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Error(reason));}
                }
            }
            if !source.active{continue}
            let stepped=(||->Result<(),String>{
            let mut outgoing=Vec::new();
            if !source.control.is_empty()&&let Some(controller)=&source.controller{
                let checked=(||->std::io::Result<_>{
                    let pane=source.carrier.and_then(|id|panes.get(&id)).ok_or(std::io::ErrorKind::NotFound)?;
                    let carrier=pane.pid().ok_or(std::io::ErrorKind::NotFound)?;let fd=pane.master.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
                    let observed=crate::process::observed::Observed::new(tape.clone(),format!("{section}/write"));
                    let (client,members)=observed.control(carrier,fd)?;
                    if client!=controller.process||members!=controller.members{return Err(std::io::ErrorKind::PermissionDenied.into())}Ok(())
                })();
                if let Err(error)=checked{source.lost.get_or_insert(format!("the tmux client no longer owns its carrier input: {error}"));return Ok(())}
            }
            if let Some((serial,bytes))=source.control.front_mut(){
                let origin=source.carrier.ok_or("the tmux controller has no borrowed carrier")?;
                let pane=panes.get_mut(&origin).ok_or("the tmux carrier ended")?;
                let count=bytes.len();
                match Pane::transmit(pane.process.as_mut().ok_or("the tmux carrier terminal ended")?,bytes,count){
                    Ok(0)=>{source.end("the tmux carrier terminal closed".into());return Ok(())},Ok(count)=>{source.written=*serial;drop(bytes.drain(..count));if bytes.is_empty(){source.control.pop_front();}},
                    Err(error) if matches!(error.kind(),std::io::ErrorKind::WouldBlock|std::io::ErrorKind::Interrupted)=>{},
                    Err(error)=>{source.refused=Some(format!("the tmux control write failed: {error}"));source.control.clear();},
                }
            }
            if source.adapter.ready()&&!source.adopting&&!source.held.is_empty()&&source.recovering==0{
                source.adapter.request("list-panes -s -F '#{pane_id}|#{session_id}|#{@dispatch-creation}|#{pane_pid}|#{pid}'".into(),&mut outgoing);source.recovering=source.adapter.sequence();
            }
            if let Some(bytes)=source.recovered.take(){
                let text=std::str::from_utf8(&bytes).map_err(|_|"the tmux creation recovery is not UTF-8")?;
                let mut markers=BTreeMap::new();
                for row in text.lines(){
                    let fields=row.split('|').collect::<Vec<_>>();
                    if fields.len()!=5||Some(fields[1])!=source.adapter.native_session(){return Err("the tmux creation recovery belongs to another session".into())}
                    let Some(id)=source.adapter.id(fields[0])else{continue};
                    let mut marker=fields[2].to_owned();
                    if marker.is_empty()&&let Some(endpoint)=&source.endpoint&&let Ok(pid)=fields[3].parse::<u32>(){
                        let observed=crate::process::observed::Observed::new(tape.clone(),format!("native/tmux/{origin}/creation"));
                        let local=(||->std::io::Result<String>{
                            let before=observed.sample(pid)?;let server=observed.sample(endpoint.server.pid)?;
                            if before.uid!=endpoint.uid||before.tty==0||server.process!=endpoint.server||server.uid!=endpoint.uid
                                ||source.adapter.process(id).is_none_or(|p|p.pid!=pid||p.server!=server.process.pid)
                                ||!crate::process::descendant_with(&before.process,&server.process,endpoint.uid,|pid|observed.sample(pid))?{return Err(std::io::ErrorKind::PermissionDenied.into())}
                            let marker=tape.fact(&format!("native/tmux/{origin}/creation"),"marker",crate::process::encode(&before),||{
                                let values=crate::process::environment(&before.process,&["DISPATCH_TMUX_CREATION"])?;
                                Ok(crate::value::text(values.get("DISPATCH_TMUX_CREATION").map_or("",String::as_str)).encoded())
                            },|bytes|crate::value::view(&crate::value::read(bytes)?).string().map(str::to_owned).ok_or_else(||std::io::ErrorKind::InvalidData.into()))?;
                            if observed.sample(pid)?!=before||observed.sample(server.process.pid)?!=server{return Err(std::io::ErrorKind::NotFound.into())}Ok(marker)
                        })();
                        match local{Ok(value)=>marker=value,Err(error) if matches!(error.kind(),std::io::ErrorKind::NotFound|std::io::ErrorKind::PermissionDenied)=>{},Err(error)=>return Err(error.to_string())}
                    }
                    if !marker.is_empty()&&markers.insert(marker,fields[0].to_owned()).is_some(){return Err("the tmux creation marker is ambiguous".into())}
                }
                for mut pending in std::mem::take(&mut source.held){
                    if let Some(key)=pending.creation.as_ref().and_then(|creation|markers.get(&creation.marker)){
                        pending.start=source.adapter.sequence();pending.line=pending.start;pending.snapshot=false;pending.error=None;pending.reply=vec![key.as_bytes().to_vec()];
                        pending.creation.as_mut().expect("held creation").marked=false;source.pending.push_front(pending);
                    }else{answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Error(if source.endpoint.is_some(){"the tmux creation was not present after reconnect".into()}else{"the tmux creation could not be confirmed after reconnect; its outcome is uncertain".into()}));}
                }
            }
            if source.adapter.ready(){
                if source.probe==0{source.adapter.request("display-message -p '#{socket_path}'".into(),&mut outgoing);source.probe=source.adapter.sequence();}
                let fallback=source.adapter.native_session().and_then(|key|source.adapter.id(key)).and_then(|id|model.node(id)).and_then(|n|if let Body::Session(s)=&n.body{Some(s.name.clone())}else{None}).unwrap_or_else(||"tmux".into());
                let fallback=source.adapter.focused().cloned().unwrap_or(Affinity{group:source.default.clone(),name:fallback,order:0,directory:Some(true),creation:None});
                let windows=model.nodes().iter().filter(|(_,n)|matches!(n.body,Body::Window(_))).filter_map(|(&id,_)|source.adapter.key(id).filter(|key|key.starts_with('@')).map(|key|(id,key.to_owned()))).collect::<Vec<_>>();
                let mut changed=false;
                for (id,key) in windows{if source.known.insert(id)&&source.adapter.affinity(id).is_none(){let value=Affinity{order:key[1..].parse().map_err(|_|"invalid tmux window key")?,..fallback.clone()};source.adapter.request(value.option(&key,false),&mut outgoing);changed=true;}}
                if changed{source.adapter.refresh(&mut outgoing);}
            }
            source.capture.start(&mut source.adapter,model,&mut outgoing);
            let terminal=model.nodes().iter().filter_map(|(&id,n)|matches!(n.body,Body::Pane(_)).then_some(id)).filter(|id|source.adapter.key(*id).is_some()).collect::<Vec<_>>();
            for id in terminal {
                let Some(pane)=panes.get_mut(&id)else{continue};if pane.queue.is_empty(){continue}
                pane.tag();let bytes=pane.queue.drain(..).collect::<Vec<_>>();
                let start=source.adapter.sequence();source.adapter.command(model,Command::Input{pane:id,bytes:&bytes},&mut outgoing).map_err(failure)?;
                source.writes.push((start,source.adapter.sequence(),id,pane.tags.drain(..).collect(),false));
            }
            let completed=source.writes.iter().enumerate().filter_map(|(at,(_,line,_,_,_))|source.adapter.completed(*line).then_some(at)).collect::<Vec<_>>();
            for at in completed.into_iter().rev(){let (_,_,id,tags,failed)=source.writes.remove(at);if failed{continue}if let Some(pane)=panes.get_mut(&id){for (_,owner,call,_) in tags{if owner!=0{pane.written.insert(owner,call);}}}}
            // Requests go to tmux in their order: a plain mutation as soon as every request before it went (upstream
            // actions.rs mutate writes at once), any other once all before it are answered. A request still deciding what
            // to write (a close's inspection, a creation reading its directory) or ending the client (detach-client) holds
            // back the ones after it.
            let (mut sent,mut at)=(true,0);
            for _ in 0..source.pending.len(){
                let Some(pending)=source.pending.get_mut(at).filter(|p|!matches!(p.request,api::command::Mux::Dismiss(_)))else{break};
                if pending.line==0{
                    let ready=if Self::plain(&pending.request){sent&&source.adapter.native_session().is_some()}else{at==0&&source.adapter.ready()};
                    if !ready||!source.held.is_empty()||source.refused.is_some(){break}
                    if let Some(channel)=&source.channel{
                        let endpoint=source.endpoint.as_ref().ok_or("the restored tmux endpoint is not bound")?;
                        let matched=model.nodes().keys().find_map(|id|source.adapter.process(*id)).is_some_and(|p|p.server==endpoint.server.pid&&channel.pid==Some(p.client));
                        let checked=endpoint.validate(tape,&format!("native/tmux/{origin}/restore"));
                        if !matched||checked.is_err(){
                            // No mutation was sent. If the verified target disappeared ahead of the client's %exit,
                            // report that disappearance, not an authority error. A live server must still validate.
                            let gone=matched&&Self::plain(&pending.request)&&endpoint.gone(tape,&format!("native/tmux/{origin}/restore/server")).unwrap_or(false);
                            let pending=source.pending.remove(at).expect("unconfirmed restored server");
                            let result=if gone{api::Outcome::Gone}else{api::Outcome::Error("the restored tmux client does not belong to the retained server".into())};
                            answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),result);continue
                        }
                    }
                    pending.before=model.nodes().keys().copied().collect();pending.start=source.adapter.sequence();
                    let result=if let (api::command::Mux::Kill(_),Some(selection))=(&pending.request,&pending.selection){
                        if source.adapter.native_session()!=Some(selection.session.as_str()){Err("the native tmux session changed before logical close".into())}
                        else{
                            // Logical groups share one native session; kill only the admitted native panes.
                            for key in &selection.panes{if source.adapter.id(key).is_some_and(|id|model.node(id).is_some()){
                                source.adapter.request(format!("kill-pane -t {}",quote(key)),&mut outgoing);
                            }}
                            Ok(())
                        }
                    }else if let (api::command::Mux::Detach(p),Some(selection))=(&pending.request,&pending.selection){
                        let available=model.nodes().iter().filter(|(_,n)|matches!(n.body,Body::Pane(_))).filter_map(|(&id,_)|source.adapter.key(id).map(str::to_owned)).collect::<BTreeSet<_>>();
                        if source.adapter.native_session()!=Some(selection.session.as_str())||(p.detached&&!selection.panes.is_subset(&available))||(!p.detached&&selection.panes.is_disjoint(&available)){Err("missing: Some detached work no longer exists on the tmux server.".into())}
                        else{
                            let target=if p.detached{available.iter().find(|key|!selection.panes.contains(*key)&&!source.retained.hidden.contains(*key))}else{selection.panes.iter().find(|key|available.contains(*key))};
                            if let Some(target)=target{
                                let pane=source.adapter.id(target).expect("available tmux pane");
                                source.adapter.command(model,mux::Command::Focus(pane),&mut outgoing).map_err(failure)
                            }else{source.adapter.request("detach-client".into(),&mut outgoing);pending.leaving=true;Ok(())}
                        }
                    }else{Self::command(&mut source.adapter,&mut source.sizes,&mut source.available,self.steady,&mut source.sized,&source.retained.hidden,model,&pending.request,pending.group.as_deref(),pending.creation.as_mut(),&mut outgoing)};
                    pending.line=source.adapter.sequence();
                    if let Err(error)=result{let pending=source.pending.remove(at).expect("rejected request");answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Error(error));continue}
                }else if pending.line!=0&&!pending.leaving&&source.adapter.completed(pending.line){
                    if pending.error.is_none()&&!pending.snapshot&&pending.creation.as_ref().is_some_and(|c|c.reading){
                        let result=(||{
                            let api::command::Mux::Create(p)=&pending.request else{unreachable!("creation read")};
                            let creation=pending.creation.as_mut().expect("creation transaction");creation.reading=false;
                            let mut replies=pending.reply.iter();
                            if p.directory.is_none()&&creation.directory.is_none(){
                                let directory=replies.next().and_then(|bytes|std::str::from_utf8(bytes).ok()).filter(|directory|!directory.is_empty()).ok_or("the tmux destination returned no current directory")?;
                                creation.directory=Some(directory.into());
                            }
                            if p.command.is_none()&&creation.defaults.is_none(){
                                let shell=replies.next().and_then(|bytes|std::str::from_utf8(bytes).ok()).ok_or("the tmux destination returned no default shell")?;
                                let command=replies.next().and_then(|bytes|std::str::from_utf8(bytes).ok()).ok_or("the tmux destination returned no default command")?;
                                creation.defaults=Some((shell.trim().into(),command.trim().into()));
                            }
                            Ok::<_,String>(())
                        })();
                        match result{Ok(())=>{pending.reply.clear();pending.line=0;},Err(error)=>pending.error=Some(error)}
                    }else if pending.error.is_none()&&!pending.snapshot&&pending.creation.as_ref().is_some_and(|c|!c.marked){
                        let key=pending.reply.first().and_then(|b|std::str::from_utf8(b).ok()).map(str::trim).filter(|k|k.strip_prefix('%').is_some_and(|v|!v.is_empty()&&v.bytes().all(|b|b.is_ascii_digit())));
                        if let Some(key)=key{
                            let creation=pending.creation.as_mut().expect("creation transaction");
                            source.adapter.request(format!("set-option -p -t {} @dispatch-creation {}",quote(key),quote(&creation.marker)),&mut outgoing);
                            if let Some(affinity)=&creation.affinity{source.adapter.request(affinity.option(key,true),&mut outgoing);}
                            creation.marked=true;pending.line=source.adapter.sequence();
                        }else{pending.error=Some("the tmux creation returned no native pane identity; its outcome is uncertain".into());}
                    }else if pending.error.is_none()&&!pending.snapshot&&pending.line>pending.start&&!matches!(pending.request,api::command::Mux::Prefix(_)){source.adapter.refresh(&mut outgoing);pending.snapshot=true;}
                    // Answered once a read written after its commands is in the model (one read may follow several).
                    else if pending.error.is_some()||!pending.snapshot||source.adapter.fresh(pending.line){
                        let pending=source.pending.remove(at).expect("pending request");
                        let result=if let Some(error)=pending.error{Err(if pending.creation.as_ref().is_some_and(|c|c.marked){format!("the tmux creation metadata was not confirmed; its outcome is uncertain: {error}")}else{error})}else{match pending.request {
                            api::command::Mux::Prefix(_)=>prefix::table(&pending.reply).map(|table|table.encoded()),
                            api::command::Mux::Create(p)=>{
                                let key=pending.reply.first().and_then(|bytes|std::str::from_utf8(bytes).ok()).map(str::trim);
                                let created=key.and_then(|key|source.adapter.id(key)).filter(|id|!pending.before.contains(id)).and_then(|pane|{
                                    let window=model.node(pane)?.parent?;
                                    if let Some(expected)=pending.creation.as_ref().and_then(|c|c.affinity.as_ref()){
                                        let actual=source.adapter.affinity(window)?;
                                        if actual.group!=expected.group||actual.creation!=expected.creation{return None}
                                    }
                                    let node=match model.node(p.parent)?.body{Body::Pane(_)|Body::Window(_)=>pane,Body::Backend(_)=>model.node(window)?.parent?,_=>window};Some(api::MuxCreated{node,pane}.encoded())
                                });
                                if created.is_some(){
                                    for waiting in &mut source.pending{if waiting.creating.remove(&(pending.owner,pending.call)){
                                        if let Some(selection)=&mut waiting.selection{selection.panes.insert(key.expect("confirmed native pane key").into());}
                                    }}
                                }
                                created.ok_or("the tmux creation was not confirmed by its native reply and snapshot".into())
                            },api::command::Mux::Kill(_)=>{
                                let selection=pending.selection.expect("admitted logical close");
                                if selection.panes.iter().all(|key|source.adapter.id(key).is_none_or(|id|model.node(id).is_none())){Ok(Vec::new())}
                                else{Err("the native tmux snapshot did not confirm logical close".into())}
                            },api::command::Mux::Detach(p)=>{
                                let selection=pending.selection.expect("admitted retained selection");
                                if p.detached{source.remember(&selection,model);Ok(Vec::new())}else{
                                    if source.adapter.native_session()!=Some(selection.session.as_str()){Err("missing: Some detached work no longer exists on the tmux server.".into())}else{
                                    let mut restored=selection.clone();restored.panes.retain(|key|source.adapter.id(key).is_some_and(|id|model.node(id).is_some()));
                                    source.restored(&restored,model,true);
                                    for key in &restored.panes{if let Some(pane)=source.adapter.id(key).and_then(|id|panes.get_mut(&id)){pane.tags.clear();pane.queue.clear();pane.eof=false;}}
                                    if restored.panes==selection.panes{Ok(Vec::new())}else{Err("missing: Some detached work no longer exists on the tmux server.".into())}
                                    }
                                }
                            },request=>{
                                if let api::command::Mux::Focus(p)=request&&let Some(mut id)=p.pane{
                                    for _ in 0..5{let Some(parent)=model.node(id).and_then(|n|n.parent)else{break};if model.node(parent).is_some_and(|n|matches!(n.body,Body::Backend(_))){model.set(parent,|b:&mut mux::Backend|&mut b.active,Some(id));break}id=parent;}
                                }Ok(Vec::new())
                            },
                        }};answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),result.map(|value|pending.dismiss.map_or(value,|reply|reply.encoded())).map_or_else(api::Outcome::Error,api::Outcome::Ok));
                        continue
                    }
                }
                let pending=&source.pending[at];sent&=pending.line!=0&&!pending.leaving;at+=1;
            }
            Self::write(origin,source,outgoing,panes)
            })();
            if let Err(why)=stepped{source.end(why);}
        }
        let ready=self.sources.iter().filter_map(|(&id,source)|(source.adopting&&source.active&&source.identified&&source.adapter.ready()&&source.control.is_empty()).then_some(id)).collect::<Vec<_>>();
        for id in ready{
            let earlier=self.sources.get(&id).and_then(|fresh|fresh.identity.as_ref().and_then(|identity|self.sources.iter().find_map(|(&other,old)|(other!=id&&!old.active&&!old.expired&&!old.adopting&&old.pending.is_empty()&&old.channel.is_none()&&old.peer.is_none()&&old.identity.as_ref()==Some(identity)).then_some(other))));
            if let Some(earlier)=earlier{
                let mut fresh=self.sources.remove(&id).expect("fresh stream");
                let old=self.sources.get_mut(&earlier).expect("retained backend");
                fresh.adapter.clear(model);model.remove(fresh.backend);
                old.carrier=fresh.carrier;old.controller=fresh.controller.take();old.endpoint=fresh.endpoint.take();
                old.active=true;old.ended=false;old.refused=None;old.lost=None;old.checked=None;old.adopting=true;old.identified=true;old.started=true;old.recovering=0;old.recovered=None;
                old.lines=mux::Lines::new(32*1024*1024);old.capture.reconnect();old.trailer=None;old.available.clear();old.sized=false;old.written=0;
                let mut outgoing=Vec::new();old.adapter.start(model,&mut outgoing);Self::write(earlier,old,outgoing,panes)?;
                if let Some(carrier)=old.carrier{self.carriers.insert(carrier,earlier);}
            }else{
                let source=self.sources.get_mut(&id).expect("ready stream");
                source.adopt(panes);self.revision=self.revision.checked_add(1).expect("tmux adoption revision exhausted");
            }
        }
        for (&id, node) in model.nodes() {
            let Body::Pane(p) = &node.body else { continue };
            let Some(source) = self.sources.values_mut().find(|s| s.adapter.key(id).is_some()) else { continue };
            if let Err(why) = source.capture.pane(panes, id, p, true) { source.end(why); }
        }
        // Asked for now: nothing else may wake the helper once the program has drawn itself.
        for (&origin, source) in &mut self.sources {
            if !source.active || source.refused.is_some() || !source.capture.resized() { continue }
            let mut outgoing = Vec::new();
            source.capture.start(&mut source.adapter, model, &mut outgoing);
            if let Err(why) = Self::write(origin, source, outgoing, panes) { source.end(why); }
        }
        self.defaults()?;
        self.rescan();
        self.finding(model,panes)?;
        Ok(())
    }
    pub fn writing(&self,origin:u16)->bool{self.carriers.get(&origin).and_then(|id|self.sources.get(id)).is_some_and(|s|s.active&&!s.control.is_empty())}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.sources.values().flat_map(|s|s.channel.iter().chain(s.peer.iter()).flat_map(|c|c.descriptors()).chain(s.controller.iter().filter_map(|c|c.watch.descriptor().map(|fd|(fd,false))))).chain(self.finding.iter().flat_map(|f|f.peer.iter().chain(f.query.iter()).flat_map(|c|c.descriptors()))).chain(self.defaults.iter().flat_map(|d|d.channel.iter().flat_map(|c|c.descriptors()))).chain(self.availability.iter().flat_map(|v|v.descriptors())).collect()}
    pub fn finished(&mut self)->bool{
        let mut done=true;
        if let Some(query)=&mut self.availability{
            match query.close().and_then(|()|query.step(0)){Ok(())=>done&=query.finished(),Err(why)=>{note!("dispatch-helper: tmux version query did not close: {why}");done=false;}}
        }
        // A client that fails to close was that client's end, never the helper's.
        let mut failed=None;
        for source in self.sources.values_mut(){source.end("the helper is closing".into());done&=Self::join([&mut source.peer,&mut source.channel].into_iter(),&mut failed);}
        for finding in &mut self.finding{done&=Self::join([&mut finding.peer,&mut finding.query].into_iter(),&mut failed);}
        for opening in &mut self.defaults{done&=Self::join([&mut opening.channel].into_iter(),&mut failed);}
        if let Some(why)=failed{note!("dispatch-helper: a tmux control client did not close cleanly: {why}");}
        if done{self.finding.clear();self.defaults.clear();}
        done
    }
    pub fn closing(&mut self,owner:u64)->bool{
        self.closed.insert(owner);
        for source in self.sources.values_mut(){
            let held=std::mem::take(&mut source.held);
            for pending in held{if pending.owner==owner{answer(&mut self.finished,(owner,pending.call,pending.cancelled),api::Outcome::Error("the tmux owner closed before the creation could be confirmed; its outcome is uncertain".into()));}else{source.held.push(pending);}}
        }
        for finding in &mut self.finding{if finding.waiters.iter().all(|(source,_)|self.closed.contains(source)){finding.error.get_or_insert_with(||"the tmux restore owner closed before its snapshot".into());}}
        for opening in &mut self.defaults{if opening.waiters.iter().all(|(source,_)|self.closed.contains(source)){opening.error.get_or_insert_with(||"the tmux default owner closed".into());}}
        self.defaults.iter().any(|d|d.waiters.iter().any(|(source,_)|*source==owner))||self.finding.iter().any(|f|f.waiters.iter().any(|(source,_)|*source==owner))||self.sources.values().any(|s|s.pending.iter().any(|p|p.owner==owner&&!p.cancelled))||self.finished.iter().any(|(source,_,_)|*source==owner)
    }
    pub fn take(&mut self,owner:u64)->Vec<(u64,api::Outcome)>{let mut output=Vec::new();let mut retained=Vec::new();for (source,call,result) in std::mem::take(&mut self.finished){if source==owner{output.push((call,result));}else{retained.push((source,call,result));}}self.finished=retained;output}
}
