//! Physical Chat ownership retained across client subscriptions.
use super::{agy,claude,codex,grok,hooks};
#[path="agy/backend.rs"] mod agy_backend;
#[path="grok/backend.rs"] mod grok_backend;
use messages::api::{self,Outcome};
use std::collections::{BTreeMap,BTreeSet,VecDeque};

/// agy's background tasks. `known`: those its transcript started and has not said ended, with the times they started
/// (`clocks`, by id). `count`: how many its footer last said run (None: not seen). `rows`: the running tasks its panel
/// last listed, each with its start time and command. The screen wins (`agy::running`): a task killed in `/tasks` is in
/// the transcript only with the next turn, and one that died with an earlier agy process never.
#[derive(Default)]
struct AgyTasks {known:Vec<api::ChatBackgroundShell>,clocks:Vec<(String,String)>,count:Option<usize>,rows:Vec<(String,String)>}

pub(super) struct Live {
    agy:agy::screen::ActivePrompt,
    /// agy's background tasks: what its transcript and its screen each say of them. `value.shells` is those both
    /// leave running (`agy_shells`).
    agy_tasks:AgyTasks,
    /// agy's subagents: those its transcript launched and has not said went idle (oldest first), and their types as the
    /// screen's panel last showed them (None: not seen). The screen wins: a subagent canceled in `/agents` is written
    /// only with the next turn, one woken by a message not at all, and a conversation resumed in a new process runs
    /// none of the old one's. `value.agents` is these (`agy_agents`).
    agy_agents:(Vec<claude::Launched>,Option<Vec<String>>),
    /// agy's own name for the conversation (`agy::discovery`), which `value.title` is once it has one.
    agy_title:Option<String>,
    /// Grok: the card its screen shows, and the conversations its process has open.
    grok:grok_backend::State,
    pub(super) binding: crate::chat::Binding,
    pub(super) value: api::ChatValue,
    pub(super) retired:bool,
    /// Its own backend connection failed: retired for good, the error is its attention, never rebound.
    pub(super) failed:bool,
    standalone:Result<bool,Vec<u8>>,
    /// The goal event a typed `/goal clear` cleared: clearing has no rollout event, only the newly printed native result
    /// proves it (0.1.9 harness.rs menu()), so the rollout's last goal event stays this one until another comes.
    cleared:Option<Option<u64>>,
    /// Where the rollout's last goal event is (Parsed.goal).
    goal:Option<u64>,
    approval:bool,
    /// A Codex menu covering the composer (`menu::surface`). Typed input waits for it, independently of RPC state.
    surface:Option<String>,
    prompt:Option<api::ChatInteraction>,
    merge: crate::chat::Chat,
    pub(super) sender: chat::Chat,
    frozen: Vec<messages::sha256::Hash>,
    generation:Option<String>,
    started_ms:Option<u64>,
    configured:Option<String>,
    chosen:Option<(Option<String>,String,Option<String>)>,
    wanted:BTreeSet<String>,
    rollout:crate::chat::Chat,
    walk:claude::menu::Walk,
    /// Pi transcript pages read while its state was being asked (upstream transcript.rs refresh): shown after it.
    held:Vec<(String,crate::chat::Parsed)>,
    /// Claude: the subagents its transcript's latest page says run (claude::agents adds those no hook told of).
    launched:Vec<claude::Launched>,
    /// Claude: the last screen read for its startup configuration and what it said (`claude::menu::startup`). A fresh
    /// session names its model only there until its first reply: the chat's model and effort are these while its
    /// transcript names none (`named`) and the picker chose none. An unchanged screen is not parsed again, and the last
    /// reading stays once messages scroll the banner away.
    startup:(Option<std::rc::Rc<crate::native::Screen>>,Option<claude::menu::Startup>),
    /// Whether its transcript's latest page names a model.
    named:bool,
    /// The last screen read for its Codex menus, with the session it was read for and what it showed: its prompt, whether
    /// that prompt asks an approval, and a menu covering the composer. An unchanged screen is not parsed again.
    read:Option<(std::rc::Rc<crate::native::Screen>,Option<String>,Option<api::ChatInteraction>,bool,Option<&'static str>)>,
    /// What its list row takes from its records (preview, time, reply time), as its last build left them.
    row:(Option<String>,Option<i64>,Option<i64>),
    /// Its sender's last change, numbered across all chats (`Backend::stamp`).
    pub(super) stamp:u64,
    /// A Codex rollout's records as a merge of their own with every record's place in the rollout, and the rollout
    /// generation and wanted forms they were made of: what each build of its shown records starts from.
    base:Option<((u64,usize),crate::chat::Chat,Places)>,
}


impl Live {
    /// A screen can lag an active native turn. It still protects typed input, but only supplies attention when the
    /// native RPC does not report work. Explicit RPC attention (including approval) always takes priority.
    fn attention(&self) -> Option<&str> {
        self.value.attention.as_deref().or_else(|| {
            (!self.retired && (!self.value.busy || self.standalone == Ok(true)))
                .then_some(self.surface.as_deref()).flatten()
        })
    }
}

/// Physical agent state survives a client subscription or factory reset. Native
/// backends retain accepted work here; per-client cleanup cannot cancel that queue.
pub(super) struct Reduction { connections:BTreeSet<u64>, calls:BTreeSet<u64> }

pub(super) enum Installed { On, Off, Disabled, Stale(Vec<crate::chat::Binding>) }
pub(super) struct Control<S> {
    pub call:u64,pub binding:crate::chat::Binding,pub state:S,
    pub keys:VecDeque<codex::native::menu::Input>,pub waiting:bool,pub asked:bool,pub answers:Vec<u64>,
    pub forms:BTreeSet<String>,pub screen:Option<String>,pub selected:Option<Vec<String>>,pub at:u64,pub next:u64,pub steps:u32,
}
pub(super) struct Screen {pub text:String,pub cursor:(u16,u16),pub faint_tail:bool,pub settled:bool}
pub(super) enum Progress {Wait,Input(codex::native::menu::Input),Screen(Screen)}
pub(super) fn screen(native:&crate::native::Native,binding:&crate::chat::Binding)->std::io::Result<Screen>{
    let shown=sample(native,binding)?;
    Ok(Screen{text:shown.text.clone(),cursor:shown.cursor,faint_tail:shown.faint_tail,settled:false})
}
/// A live terminal's screen, the same one until it changes (`native::Pane::screen`).
fn sample(native:&crate::native::Native,binding:&crate::chat::Binding)->std::io::Result<std::rc::Rc<crate::native::Screen>>{
    let pane=native.panes.get(&binding.terminal).filter(|p|!p.eof&&p.ended.is_none()).ok_or(std::io::ErrorKind::BrokenPipe)?;
    Ok(pane.screen())
}
impl<S> Control<S> {
    pub fn new(call:u64,binding:crate::chat::Binding,state:S,now:u64)->Self {
        Self{call,binding,state,keys:VecDeque::new(),waiting:false,asked:false,answers:Vec::new(),forms:BTreeSet::new(),screen:None,selected:None,at:now,next:now,steps:0}
    }
    pub fn clear(&self,value:&mut api::ChatValue) {value.interactions.retain(|interaction|!self.forms.contains(&interaction.id));}
    pub fn failed(self,reason:String)->Vec<crate::chat::Event> {
        std::iter::once(self.call).chain(self.answers).map(|call|crate::chat::Event::Reply{call,outcome:api::Outcome::Error(reason.clone())}).collect()
    }
    pub fn answered(&self,result:&api::ChatSent)->Vec<crate::chat::Event> {
        self.answers.iter().map(|call|crate::chat::Event::Reply{call:*call,outcome:api::Outcome::Ok(result.encoded())}).collect()
    }
    pub fn keys(&mut self,keys:Vec<codex::native::menu::Input>,now:u64,selected:impl FnOnce(&str)->Vec<String>) {
        self.steps+=1;self.selected=self.screen.as_deref().map(selected);self.keys.extend(keys);self.at=now;
    }
    pub fn wait(&mut self,now:u64) {if now>=self.at.saturating_add(1000){self.steps+=1;self.at=now;}}
    pub fn progress(&mut self,native:&crate::native::Native,valid:bool,changed:bool,now:u64,selected:impl FnOnce(&str)->Vec<String>)->std::io::Result<Progress> {
        use std::io;
        if !valid{return Err(io::Error::other("destination_changed: The agent conversation changed."))}
        if self.waiting{return Ok(Progress::Wait)}
        if self.steps>=64{return Err(io::Error::other("deadline: The native command did not complete."))}
        if let Some(value)=self.keys.pop_front(){self.waiting=true;return Ok(Progress::Input(value))}
        if now<self.next{return Ok(Progress::Wait)}
        self.next=now.saturating_add(40);
        let mut snapshot=screen(native,&self.binding)?;let text=&snapshot.text;
        let settled=now>=self.at.saturating_add(1000);
        if changed&&self.screen.as_ref()==Some(text)&&!settled{return Ok(Progress::Wait)}
        if self.selected.as_ref()==Some(&selected(text))&&!settled{return Ok(Progress::Wait)}
        self.selected=None;self.screen=Some(text.clone());
        snapshot.settled=settled;Ok(Progress::Screen(snapshot))
    }
}

/// The key after a paste into a native pane waits until the agent has read the paste (`drain`: until this deadline), polled
/// every `POLL` with the owner checked again each time, and once read one poll more (`settled`: an agent that exits on the
/// paste's last byte does so within it, and the check then finds it gone); after `DRAIN` it goes anyway (the agent is busy,
/// the PTY keeps the order). The owner check before a write only proves the agent alive when the key is written, not when
/// it reads it: an agent exiting at the end of the paste would leave the key to the shell that resumes.
/// (upstream 2dc162c9 helper/multiplexers/native/src/terminal.rs `draining`.)
const DRAIN:u64=5000;
/// How long (ms) an input may go with none of the bytes before it or of it taken by its terminal before it ends (a Stop or
/// an answer may wait behind it). Upstream waits on such an input without end; this is its give-up wait elsewhere (upstream
/// helper/multiplexers/tmux/src/close.rs:19 `WAIT`), well past a busy
/// agent not reading for a while (`DRAIN` only delays a key, it never fails one). An input still moving never ends by it.
const STALL:u64=30_000;
const POLL:u64=10;
/// How long (ms) a closing helper goes on with a message it has begun to type (`finishing`): its Return follows the paste by
/// 0.3 s, and one cut off between the two left the text in the agent's prompt, where every later message was refused.
const FINISH:u64=3000;
/// How long (ms) an uncertain message must stay in the idle agent's prompt to be taken for unsent (`leftovers`).
const LEFT:u64=1500;
/// How long (ms) typing waits for another helper of this host that types into the same agent (`turn`), asked every `AGAIN`.
/// After it, it goes on as if it had the lock: that helper froze, and what it left in the prompt is seen there.
const TURN:u64=10_000;
const AGAIN:u64=40;
/// This helper's place at an agent: since when it asks for it, when next, and whether it has it. `lock` is None where the
/// wait ended or the lock could not be asked for.
pub(super) struct Turn {since:u64,next:u64,held:bool,#[allow(dead_code)] lock:Option<crate::native::typing::Lock>}
/// The backend a terminal belongs to ("tmux"), or "native".
fn kind(native:&crate::native::Native,pane:u16)->String {
    let mut node=Some(pane);
    for _ in 0..native.model.nodes().len(){let Some(at)=node.and_then(|id|native.model.node(id))else{break};if let mux::Body::Backend(backend)=&at.body{return backend.kind.to_owned()}node=at.parent;}
    "native".into()
}
pub(super) struct Written {call:u64,chat:u32,pane:u16,token:u64,length:usize,control:Option<&'static str>,command:bool,binding:crate::chat::Binding,owner:Option<api::SshProcess>,input:VecDeque<codex::native::menu::Input>,typed:bool,settle:u64,drain:Option<u64>,settled:bool,rpc:bool,result:Option<Result<(),mux::control::Failure>>,pub(super) wait:Option<u64>,
    /// When its terminal last took bytes before or of it (`moved`), and how many were left then (`left`): it ends after `STALL`
    /// with none taken.
    moved:u64,left:usize,
    /// Whether any of it was typed yet: not while it waits for its `turn`.
    begun:bool}

/// A command waiting for its chat's walk to end: the client and call that asked it, its request id, the command.
pub(super) struct Queued {client:u64,call:u64,id:u64,command:api::command::Chat}

#[derive(Default)]
pub(super) struct Client {pub replies:VecDeque<(u64,Outcome)>,watching:BTreeSet<u32>,pub(super) listing:bool}

pub(crate) struct Backend {
    queues:Option<super::queue::Queues>,
    queue_failure:Option<std::io::Error>,
    now:u64,
    preparation:Option<super::attachments::Preparation>,
    preparing:BTreeMap<u64,(u64,crate::chat::Binding,api::command::Chat)>,
    pinned:BTreeMap<u64,super::attachments::Prepared>,
    pub(super) installs: BTreeMap<String,Installed>,
    pub(super) live: BTreeMap<u32, Live>,
    pub(super) listed: bool,
    pub(super) launches:BTreeMap<(u16,String),(api::SshProcess,api::SshProcess)>,
    pub(super) codex: Option<codex::Codex>,
    pub(super) agy: Option<agy::discovery::Discovery>,
    pub(super) grok: Option<grok::discovery::Discovery>,
    pub(super) claude: Option<claude::discovery::Discovery>,
    pub(super) pi:Option<super::pi::Pi>,
    pub(super) sides:claude::sides::Sides,
    claude_revision:u64,
    pub(super) history:Option<super::transcript::Manager>,
    pub(super) summaries:Option<super::transcript::Manager>,
    pub(super) controls:BTreeMap<u32,Control<Navigation>>,
    /// A chat's Stops and answers that came while a walk of it ran, in order: each runs once nothing of that chat walks
    /// or is being written (`release`), never refused for it.
    pub(super) queued:BTreeMap<u32,VecDeque<Queued>>,
    reads:BTreeMap<u64,(crate::chat::Binding,u64)>,
    hooked:Vec<crate::chat::Binding>,
    catalogs:BTreeMap<(u32,Option<String>),api::ChatCatalog>,
    closing:bool,
    /// Set as the helper closes: until then it finishes what it is typing (`FINISH`).
    finish:Option<u64>,
    /// The uncertain queue heads the agents' prompts hold, by chat, and since when (`leftovers`).
    leftover:BTreeMap<u32,(String,u64)>,
    /// The session the last /status reported for a chat, by its Codex 0.178 panel, which closes once read: an
    /// unidentified Codex TUI binds from it as it did from the report older versions leave on screen.
    reported:BTreeMap<u32,String>,
    pub(super) guards:BTreeMap<u32,Option<u64>>,
    serial: u64,
    source:u64,
    sent:u64,
    pub(super) written:BTreeMap<u64,Written>,
    /// The agents this helper types into or waits to, by chat (`turn`).
    turns:BTreeMap<u32,Turn>,
    pub(super) native: Option<std::rc::Rc<std::cell::RefCell<crate::native::Native>>>,
    tape: crate::tape::Tape,
    policy: crate::parts::permission::Grants,
    questions: BTreeMap<u64,(u32,api::ChatInteraction)>,
    /// When each waiting question goes to its terminal unless answered (019 interactions.rs:292-301: 45 s an approval,
    /// 180 s a question), by hook connection.
    pub(super) expires: BTreeMap<u64,u64>,
    interactions: BTreeMap<u32,BTreeSet<String>>,
    agents: BTreeMap<u32,Vec<(String,String)>>,
    answered: BTreeMap<u64,Option<(u64,u64)>>,
    pub(super) reductions: BTreeMap<u64,(u64,Reduction)>,
    pub(super) clients: BTreeMap<u64, Client>,
    pub(super) requests: BTreeMap<u64, (u64, u64, &'static str)>,
    /// Chats whose agent ended while a submission to them was in flight: each ends once those have settled (`settled`).
    ending: BTreeSet<u32>,
    /// Claude chat.limits reads under way, one per session folder (019 claude limits).
    pub(super) claude_limits: BTreeMap<std::path::PathBuf, ClaudeReading>,
    /// Antigravity chat.limits runs (`agy usage --json`): started with the first read, one at a time.
    /// The limits reads that run an agent's own `usage`, by its key (Antigravity, Grok).
    pub(super) usages: BTreeMap<&'static str,Usage>,
    /// What Claude's files say of its running subagents (made with the first).
    pub(super) subagents: Option<claude::subagents::Reader>,
    storage: Option<std::path::PathBuf>,
    hook: Option<String>,
    /// Chats whose records or value changed since their last build (`flush`).
    dirty: BTreeSet<u32>,
    /// The last sender change's number (`Live::stamp`).
    pub(super) stamps: u64,
    /// The chat list as last made, its number, the start times it was told with, and its encoding: one for every
    /// client's list while nothing in it changes.
    listing: std::cell::RefCell<Option<(u64,api::ChatList,BTreeMap<u32,Option<i64>>,std::rc::Rc<Vec<u8>>)>>,
}

/// Antigravity chat.limits: the worker that runs `agy usage --json`, the last run's number, and the run under way
/// with the client and call it answers.
pub(super) struct Usage { pub(super) worker:crate::parts::work::Worker<std::io::Result<Vec<u8>>>, serial:u64, running:Option<(u64,u64,u64)> }

/// A Claude chat.limits read: its status line is set in the folder until the session's run of it, or `WAIT`.
pub(super) struct ClaudeReading { session:String, client:u64, call:u64, pub(super) deadline:u64, written:claude::limits::Written }

impl Live {
    /// A standalone Codex's goal is its rollout page's, but for the one a typed `/goal clear` cleared.
    fn read_goal(&mut self,parsed:&crate::chat::Parsed){self.goal=parsed.goal;if self.cleared!=Some(parsed.goal){self.cleared=None;self.value.goal=parsed.value.goal.clone();}}
    fn clear_goal(&mut self){self.value.goal=None;self.cleared=Some(self.goal);}
}
impl Backend {
    pub(crate) fn new() -> Self { Self { queues:None,queue_failure:None,now:0,preparation:None,preparing:BTreeMap::new(),pinned:BTreeMap::new(),installs:BTreeMap::new(), live: BTreeMap::new(), listed: false, launches:BTreeMap::new(), codex: None, claude:None,agy:None,grok:None,pi:None,sides:Default::default(),claude_revision:0,history:None,summaries:None,controls:BTreeMap::new(),queued:BTreeMap::new(),reads:BTreeMap::new(),hooked:Vec::new(),catalogs:BTreeMap::new(),closing:false,finish:None,leftover:BTreeMap::new(),reported:BTreeMap::new(),guards:BTreeMap::new(), serial: 0,source:0,sent:0,written:BTreeMap::new(),turns:BTreeMap::new(),native:None,tape:Default::default(),policy:Default::default(),questions:BTreeMap::new(),expires:BTreeMap::new(),interactions:BTreeMap::new(),agents:BTreeMap::new(),answered:BTreeMap::new(),reductions:BTreeMap::new(),clients: BTreeMap::new(), requests: BTreeMap::new(), ending: BTreeSet::new(), claude_limits: BTreeMap::new(), usages:BTreeMap::new(),subagents:None, storage: None, hook: None, dirty: BTreeSet::new(), stamps: 0, listing: Default::default() } }

    pub(crate) fn enabled(&self,harness:&str)->bool {
        !matches!(self.installs.get(harness),Some(Installed::Off|Installed::Disabled))
    }

    pub(crate) fn active(&self,harness:&str)->bool {
        !matches!(self.installs.get(harness),Some(Installed::Disabled))
    }

    pub(super) fn installation(&self,harness:&str)->std::io::Result<Vec<crate::chat::Binding>> {
        let observed=crate::process::observed::Observed::new(self.tape.clone(),format!("chat/{}/install/owners",self.source));
        self.live.values().filter(|live|!live.retired&&live.value.key==harness).filter_map(|live|match observed.identity(live.binding.process.pid) {
            Ok(process)=>(process==live.binding.process).then(||Ok(live.binding.clone())),
            Err(error) if error.kind()==std::io::ErrorKind::NotFound=>None,
            Err(error)=>Some(Err(error)),
        }).collect()
    }

    pub(super) fn installed(&mut self,harness:&str,enabled:Option<bool>,before:Vec<crate::chat::Binding>,result:&mut api::ChatSetup)->std::io::Result<()> {
        let current=if enabled==Some(false){Vec::new()}else{self.installation(harness)?};
        result.installed=enabled.unwrap_or(result.installed);
        match enabled {
            Some(true)=>{self.installs.insert(harness.into(),if result.restart {Installed::Stale(before)}else{Installed::On});}
            Some(false)=>{self.installs.insert(harness.into(),if result.optional {Installed::Disabled}else{Installed::Off});}
            None=>{}
        }
        if harness=="pi"&&enabled.is_some(){
            if let Some(pi)=&mut self.pi{if enabled==Some(false){let _=pi.pause()?;}pi.refresh()?;}
            if enabled==Some(false){
                let chats=self.live.iter_mut().filter_map(|(&chat,live)|(!live.retired&&live.value.key=="pi").then(||{live.value.setup=Some(super::pi::SETUP.into());live.value.busy=false;live.value.interactions.clear();chat})).collect::<Vec<_>>();
                for chat in chats{self.rebuild(chat);}
            }
        }
        let stale=match self.installs.get(harness) {
            Some(Installed::Stale(before))=>current.iter().any(|now|before.iter().any(|old|
                now.session==old.session&&now.process.pid==old.process.pid&&now.process.seconds==old.process.seconds&&now.process.microseconds==old.process.microseconds)),
            _=>false,
        };
        result.status=api::ChatSetupStatus(if !self.enabled(harness)||!result.installed {0}else if stale {1}else{2});Ok(())
    }

    pub(super) fn attach(&mut self,helper:crate::parts::helper::Helper) {
        if self.native.is_none() {let native=helper.native();self.source=native.borrow_mut().source();self.native=Some(native);self.tape=helper.tape();self.policy=helper.policy();}
        if self.storage.is_none(){self.storage=Some(helper.storage());}
        if self.queues.is_none(){self.queues=Some(super::queue::Queues::new(helper.storage(),helper.tape(),format!("chat/{}/queue",self.source)));}
        if self.preparation.is_none(){self.preparation=Some(super::attachments::Preparation::new(helper.io(),super::attachments::root(&helper.storage()),helper.tape(),format!("chat/{}/prepare/worker",self.source)));}
        if helper.programs.contains("agy")&&self.agy.is_none(){self.agy=Some(agy::discovery::Discovery::new(&helper));}
        if helper.programs.contains("grok")&&self.grok.is_none(){self.grok=Some(grok::discovery::Discovery::new(&helper));}
        if self.claude.is_none(){self.claude=Some(claude::discovery::Discovery::new(&helper));}
        if self.pi.is_none(){self.pi=Some(super::pi::Pi::new(&helper));}
        if self.history.is_none(){self.history=Some(super::transcript::Manager::new(helper.io(),super::attachments::root(&helper.storage()),helper.tape(),format!("chat/{}/live/watch",self.source)));}
        if self.summaries.is_none(){self.summaries=Some(super::transcript::Manager::new_listing(helper.io(),super::attachments::root(&helper.storage()),helper.tape(),format!("chat/{}/list/watch",self.source)));}
        if self.codex.is_none() {self.codex=Some(codex::Codex::new(helper));}
    }

    /// The native discovery owner marks a complete scan, including a genuinely empty one.
    pub(crate) fn listed(&mut self) { self.listed = true; }

    /// A first tmux topology waits only for the native discovery it is allowed to inspect. A terminal without a
    /// verified local owner is not a discovery job; neither is a disabled harness or a revoked inspection grant.
    pub(crate) fn scanned(&self,native:&crate::native::Native,pane:u16)->bool {
        if self.closing||!crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"))||self.permitted_in(native,pane)!=Some(true){return true}
        let Some(value)=native.panes.get(&pane)else{return true};
        let Some(owner)=value.pid()else{return true};
        let generation=value.generation;
        (!self.active("claude")||self.claude.as_ref().is_none_or(|d|d.scanned(pane,owner,generation)))
            &&(!self.active("codex")||self.codex.as_ref().is_none_or(|d|d.scanned(pane,owner,generation)))
            &&(!self.active("agy")||!value.programs.iter().any(agy::discovery::accepts)||self.agy.as_ref().is_none_or(|d|d.scanned.contains(pane,owner,generation)))
            &&(!self.active("grok")||!value.programs.iter().any(grok::discovery::accepts)||self.grok.as_ref().is_none_or(|d|d.scanned.contains(pane,owner,generation)))
            &&(!self.active("pi")||self.pi.as_ref().is_none_or(|d|d.scanned(pane,owner,generation)))
    }

    /// The same live bindings as chat.list, for a bound mux topology. A pane with ambiguous owners names neither;
    /// retired/failed chats and withdrawn inspection grants cannot label a terminal.
    pub(crate) fn bindings(&self,native:&crate::native::Native)->BTreeMap<u16,(u32,String)> {
        if self.closing||!crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open")){return BTreeMap::new()}
        let mut panes=BTreeMap::new();
        for (&chat,live) in &self.live {
            let pane=live.binding.terminal;
            if pane==0||live.retired||live.failed||!self.active(&live.value.key)||self.permitted_in(native,pane)!=Some(true){continue}
            match panes.entry(pane){std::collections::btree_map::Entry::Vacant(entry)=>{entry.insert(Some((chat,live.value.key.clone())));},std::collections::btree_map::Entry::Occupied(mut entry)=>{entry.insert(None);}}
        }
        panes.into_iter().filter_map(|(pane,value)|value.map(|value|(pane,value))).collect()
    }

    /// Identity of a chat already selected by `bindings` for the same topology snapshot.
    pub(crate) fn binding_process(&self,chat:u32)->Option<api::ChatProcess> {
        let process=&self.live.get(&chat)?.binding.process;
        Some(api::ChatProcess{pid:process.pid,start:vec![process.seconds,process.microseconds],executable:process.executable.clone()})
    }

    fn owners(&self)->Vec<crate::hooks::Grant>{
        let Some(codex)=&self.codex else{return Vec::new()};
        codex.grants().into_iter().filter(|grant|self.live.get(&grant.binding.chat).is_some_and(|live|!live.retired&&live.binding==grant.binding))
            .chain(self.live.values().filter(|live|!live.retired&&live.value.key=="codex"&&live.standalone==Ok(true)
                &&live.binding.terminal!=0&&live.binding.session.as_deref().is_some_and(hooks::uuid)&&live.binding.transcript.is_some()
                &&live.value.conversation==live.binding.session)
                .map(|live|crate::hooks::Grant{harness:"codex".into(),binding:live.binding.clone(),sources:vec![live.binding.process.clone()]})).collect()
    }

    /// A live agent inherits the authority of the backend that owns its terminal, not just Chat permission.
    fn permitted(&self, terminal: u16) -> Option<bool> {
        if terminal == 0 || self.policy.borrow().is_none() { return Some(true) }
        let native = self.native.as_ref()?;
        let native = native.borrow();
        self.permitted_in(&native,terminal)
    }
    fn permitted_in(&self,native:&crate::native::Native,terminal:u16)->Option<bool>{
        if terminal == 0 || self.policy.borrow().is_none() { return Some(true) }
        let mut at = Some(terminal);
        for _ in 0..native.model.nodes().len() {
            let node = at.and_then(|id| native.model.node(id))?;
            if let mux::Body::Backend(backend) = &node.body {
                let capability = match backend.kind.as_str() {
                    "tmux" => api::permission_capability_names::TMUX_PANE,
                    "native" => return Some(true),
                    _ => return None,
                };
                return Some(crate::parts::permission::permits(&self.policy, capability))
            }
            at = node.parent;
        }
        None
    }

    /// Discovery's Claude sessions of this scan, by chat: what the hook leases are published from. A live chat's session
    /// this scan could not read (its registration rewritten as Claude asks: discovery skips it) stays listed until its
    /// process ends or another session replaces it: dropping it for a scan drops its lease and closes the hook waiting.
    fn rehook(&mut self,current:&BTreeMap<u32,crate::chat::Binding>) {
        let missed=self.hooked.iter().filter(|binding|!current.contains_key(&binding.chat)&&!current.values().any(|c|c.process==binding.process)
            &&self.live.get(&binding.chat).is_some_and(|live|!live.retired&&live.binding==**binding)).cloned().collect::<Vec<_>>();
        self.hooked=current.values().cloned().chain(missed).collect();
    }

    /// A discovered agent is an item only while its pane still runs the owner it was found under and that terminal's
    /// backend permits it: an unpermitted one never takes a chat id, so no discovery binds what bind would refuse.
    /// A process whose chat failed stays that failed chat: it is not rebound or given a new chat each pass.
    fn hosts(&self, pane: u16, owner: &api::SshProcess, process: &api::SshProcess) -> bool {
        self.native.as_ref().is_some_and(|native| native.borrow().panes.get(&pane).and_then(|pane| pane.pid()) == Some(owner.pid))
            && self.permitted(pane) == Some(true) && !self.live.values().any(|live| live.failed && live.binding.process == *process)
    }

    pub(crate) fn bind(&mut self, binding: crate::chat::Binding, value: api::ChatValue, now: u64) -> std::io::Result<()> {
        if self.permitted(binding.terminal)!=Some(true) { return Err(std::io::ErrorKind::PermissionDenied.into()) }
        if self.live.get(&binding.chat).is_some_and(|live|live.failed) { return Err(std::io::ErrorKind::NotConnected.into()) }
        let result=if value.key=="codex" {
            self.codex.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.bind(binding.clone(),value.clone(),now)
        }else{Ok(())};
        let chat=binding.chat;
        let native=value.key=="codex";
        let standalone=native&&result.as_ref().is_err_and(|error|matches!(error.kind(),std::io::ErrorKind::NotFound|std::io::ErrorKind::ConnectionRefused));
        self.bound(binding,value);
        if native {self.live.get_mut(&chat).unwrap().standalone=if standalone {Ok(true)}else{result.as_ref().map(|_|false).map_err(crate::value::error)};}
        if standalone {let live=self.live.get_mut(&chat).unwrap();live.value.attention=None;live.value.commands=codex::connection::commands();self.rebuild(chat);return Ok(())}
        if let Err(error)=&result {self.live.get_mut(&chat).unwrap().value.attention=Some(error.to_string());self.rebuild(chat);}
        result
    }

    /// The running subagents of the Claude chats a client shows, for their files to be read.
    pub(super) fn claude_running(&self)->Vec<claude::subagents::Running> {
        self.live.iter().filter(|(chat,live)|!live.retired&&live.value.key=="claude"&&self.shown(**chat)).flat_map(|(&chat,live)|{
            let hooks=self.agents.get(&chat).into_iter().flatten().map(|(id,_)|id);
            let ids=hooks.chain(live.launched.iter().filter_map(|entry|entry.agent.as_ref())).cloned().collect::<BTreeSet<_>>();
            live.binding.transcript.iter().flat_map(move|transcript|ids.clone().into_iter().map(move|id|(transcript.clone(),id)))
        }).collect()
    }
    /// Reads what Claude's files say of them, and gives it to their chats.
    fn read_subagents(&mut self,now:u64)->std::io::Result<()> {
        let running=self.claude_running();
        if self.subagents.is_none() {
            if running.is_empty(){return Ok(())}
            self.subagents=Some(claude::subagents::Reader::new(self.tape.clone(),format!("chat/{}/subagents",self.source)));
        }
        let allowed=!self.closing&&self.active("claude")&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"));
        let Some(reader)=&mut self.subagents else {return Ok(())};
        if !reader.step(now,if allowed{&running}else{&[]})?{return Ok(())}
        for chat in self.live.iter().filter(|(_,live)|!live.retired&&live.value.key=="claude").map(|(&chat,_)|chat).collect::<Vec<_>>() {
            let (agents,subagents)=self.claude_agents(chat);
            let Some(live)=self.live.get_mut(&chat).filter(|live|live.value.agents!=agents||live.value.subagents!=subagents) else {continue};
            live.value.agents=agents;live.value.subagents=subagents;self.rebuild(chat);
        }
        Ok(())
    }
    /// A Claude chat's running subagents: their kinds, and in full once their files are read (never for a recording from
    /// before they were).
    fn claude_agents(&mut self,chat:u32)->(Vec<String>,Vec<api::ChatSubagent>) {
        let hooks=self.agents.get(&chat).map_or(&[][..],Vec::as_slice);let live=self.live.get(&chat);
        let (launched,since)=(live.map_or(&[][..],|live|live.launched.as_slice()),live.and_then(|live|live.started_ms));
        let reader=self.subagents.as_ref();
        let agents=claude::agents(hooks,launched,since,|id|reader?.known(id));
        let kinds=agents.iter().map(|agent|agent.kind.clone()).collect();
        (kinds,if self.subagents.as_mut().is_some_and(claude::subagents::Reader::active){agents}else{Vec::new()})
    }

    /// The kinds of a chat's running subagents: its hooks' and those its transcript says run (claude::agents).
    fn running_agents(&self,chat:u32)->Vec<String> {
        let live=self.live.get(&chat);
        if let Some(live)=live&&live.value.key=="agy"{return Self::agy_agents(live)}
        if let Some(live)=live&&live.value.key=="grok"{return live.value.agents.clone()}
        claude::agents(self.agents.get(&chat).map_or(&[][..],Vec::as_slice),live.map_or(&[][..],|live|live.launched.as_slice()),live.and_then(|live|live.started_ms),|_|None)
            .into_iter().map(|agent|agent.kind).collect()
    }

    fn clear_activity(&mut self, chat:u32) {
        self.agents.remove(&chat);
        self.questions.retain(|_,(owner,_)| *owner != chat);
        if let Some(live) = self.live.get_mut(&chat) {
            live.value.agents.clear(); live.value.subagents.clear(); live.agy_agents = Default::default(); live.value.compacting = false;
            live.approval = false;
            if live.value.dialog.as_deref() == Some("approval") { live.value.dialog = None; }
        }
        self.rebuild_questions(chat);
        self.interactions.remove(&chat);
        self.rebuild(chat);
    }

    fn bound(&mut self,binding:crate::chat::Binding,mut value:api::ChatValue) {
        if self.permitted(binding.terminal)!=Some(true) || self.live.get(&binding.chat).is_some_and(|live|live.failed) { return }
        let chat=binding.chat;
        // Only a real conversation/process change ends a Codex hook roster. Ordinary turns and history reads do not.
        if value.key == "codex" && binding.session.as_deref().is_some_and(|s| !s.is_empty()) {
            let retired = self.live.iter().filter(|(_,live)| {
                let previous = &live.binding;
                let same = (previous.process.pid, previous.process.seconds, previous.process.microseconds)
                    == (binding.process.pid, binding.process.seconds, binding.process.microseconds);
                live.value.key == "codex" && ((same && previous.session != binding.session)
                    || (!same && previous.session == binding.session))
            }).map(|(&id,_)| id).collect::<Vec<_>>();
            for id in retired { self.clear_activity(id); }
        }
        if value.key == "codex" {
            value.agents = self.running_agents(chat);
        }
        let wanted:BTreeSet<_>=value.interactions.iter().filter_map(|form|form.record.clone()).collect();
        // Bound again as it is (every discovery scan names each session it found): nothing to build.
        let unchanged=self.live.get(&chat).is_some_and(|live|!live.retired&&live.binding==binding&&live.value==value&&wanted.is_subset(&live.wanted));
        self.live.entry(chat).and_modify(|live| {
            if live.binding!=binding&&live.approval {
                live.approval=false;
                if value.dialog.as_deref()==Some("approval"){value.dialog=None;}
                if value.attention.as_deref()==Some(codex::APPROVAL){value.attention=None;}
            }
            if live.binding!=binding{live.surface=None;}
            if live.binding.process!=binding.process||live.binding.session!=binding.session {live.walk=Default::default();live.started_ms=None;live.startup=Default::default();live.named=false;}
            if live.binding.session!=binding.session{live.wanted.clear();live.rollout.reset();live.generation=None;live.cleared=None;live.goal=None;}
            let prompt=if live.binding!=binding{live.prompt.take()}else{None};live.binding = binding.clone();live.retired=false;
            live.wanted.extend(wanted.iter().cloned());live.value = value.clone();
            if let Some(prompt)=prompt{live.value.interactions.retain(|form|form.id!=prompt.id);}
        }).or_insert_with(|| Live { agy:Default::default(), agy_tasks:Default::default(), agy_agents:Default::default(), agy_title:Default::default(), grok:Default::default(), binding, value, retired:false,failed:false,standalone:Ok(false),cleared:None,goal:None,approval:false,surface:None,prompt:None, merge: Default::default(),
            sender: Default::default(), frozen: Vec::new(),generation:None,started_ms:None,configured:None,chosen:None,wanted,rollout:Default::default(),walk:Default::default(),held:Vec::new(),read:None,launched:Vec::new(),startup:Default::default(),named:false,row:Default::default(),stamp:0,base:None });
        if self.live[&chat].value.key!="codex" {
            let binding=self.live[&chat].binding.clone();let harness=self.live[&chat].value.key.clone();
            let target=self.native.as_ref().and_then(|native|{let native=native.borrow();let node=native.model.node(binding.terminal)?;let terminal=node.key.clone();let mut at=Some(binding.terminal);let mut mux="native".to_string();while let Some(id)=at{let node=native.model.node(id)?;if let mux::Body::Backend(backend)=&node.body{mux=backend.kind.clone();break}at=node.parent;}Some((mux,terminal))}).unwrap_or_default();
            if let Some(queues)=&mut self.queues{if let Err(error)=queues.bind(&harness,&binding,&target.0,&target.1){self.queue_failure.get_or_insert(error);}queues.observe(&binding,Some(self.live[&chat].value.busy));}
        }
        if !unchanged {self.rebuild_questions(chat);}
    }

    fn target(command:&api::command::Chat)->Option<u32>{match command {api::command::Chat::QueueAdd(p)=>Some(p.chat),api::command::Chat::QueueEdit(p)=>Some(p.chat),api::command::Chat::QueueOrder(p)=>Some(p.chat),api::command::Chat::QueueSend(p)=>Some(p.chat),api::command::Chat::QueueHold(p)=>Some(p.chat),api::command::Chat::QueueEditing(p)=>Some(p.chat),api::command::Chat::QueueResume(p)=>Some(p.chat),api::command::Chat::Get(p)|api::command::Chat::Stop(p)|api::command::Chat::SideClose(p)=>Some(p.chat),api::command::Chat::Limits(p)=>Some(p.chat),api::command::Chat::LimitsRows(p)=>Some(p.chat),api::command::Chat::Command(p)=>Some(p.chat),api::command::Chat::Send(p)=>Some(p.chat),api::command::Chat::Side(p)=>Some(p.chat),api::command::Chat::Model(p)=>Some(p.chat),api::command::Chat::Fast(p)=>Some(p.chat),api::command::Chat::Answer(p)=>Some(p.chat),_=>None}}

    pub(super) fn dispatch(&mut self, client:u64, call:u64, command:&api::command::Chat, now:u64) -> std::io::Result<bool> {
        self.now=now;
        let reference=Self::target(command);
        if let Some(chat)=reference {
            let live=self.live.get(&chat).ok_or(std::io::ErrorKind::NotFound)?;
            if live.value.key=="pi"&&!matches!(command,api::command::Chat::Get(_)|api::command::Chat::Limits(_))&&(!self.enabled("pi")||!self.pi.as_ref().is_some_and(|pi|pi.owned(chat))){return Err(std::io::Error::other("setup: The native Chat integration is not ready. Continue in Terminal."))}
            if live.value.key=="codex"&&let Err(error)=&live.standalone{return Err(crate::value::failure(error)?)}
            if live.retired || self.permitted(live.binding.terminal)!=Some(true) {
                let replaced=live.binding.terminal!=0&&self.live.values().any(|other|!other.retired&&other.binding.terminal==live.binding.terminal&&other.binding.process!=live.binding.process);
                return Err(std::io::Error::other(if replaced {"destination_changed: The agent conversation changed."}else{"unavailable: No verified harness is bound to this terminal"}));
            }
        }
        if matches!(command,api::command::Chat::QueueAdd(_)|api::command::Chat::QueueEdit(_)|api::command::Chat::QueueOrder(_)|api::command::Chat::QueueSend(_)|api::command::Chat::QueueHold(_)|api::command::Chat::QueueEditing(_)|api::command::Chat::QueueResume(_)) {
            let chat=reference.unwrap();if !self.codex.as_ref().is_some_and(|codex|codex.owned(chat)){self.owner(&self.live[&chat].binding,None)?;}
        }
        if let api::command::Chat::Answer(params)=command {
            if let Some(connection)=self.questions.iter().find_map(|(&connection,(chat,interaction))|
                (*chat==params.chat&&interaction.id==params.interaction).then_some(connection)) {
            let native=self.native.as_ref().ok_or(std::io::ErrorKind::NotConnected)?;
            let answer=api::ChatIngested{answers:Some(params.answers.clone())}.encoded();
            // An answer the hook connection cannot carry fails this call; the question stays for a shorter one.
            if answer.len()>crate::hooks::LIMIT-64{return Err(std::io::Error::other("too_large: the answer is larger than a hook connection carries"))}
            native.borrow_mut().hooks.reply(connection,Outcome::Ok(answer))?;
            self.questions.remove(&connection);
            self.answered.insert(connection,Some((client,call)));
            self.rebuild_questions(params.chat);
            return Ok(true)
            }
        }
        self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;
        let id=self.serial;
        let attachments=match command{api::command::Chat::Send(p)=>Some((p.chat,&p.text,&p.attachments)),api::command::Chat::QueueAdd(p)=>Some((p.chat,&p.text,&p.attachments)),_=>None};
        if let Some((chat,text,attachments))=attachments.filter(|(_,_,attachments)|!attachments.is_empty()) {
            let live=self.live.get(&chat).ok_or(std::io::ErrorKind::NotFound)?;
            // A direct send's files: Codex's natively, Claude Code's, Pi's and agy's as the text fallback (`execute`).
            if matches!(command,api::command::Chat::Send(_))&&!matches!(live.value.key.as_str(),"codex"|"claude"|"pi"|"agy"|"grok"){return Ok(false)}
            if text.chars().any(|c|c<' '&&!matches!(c,'\n'|'\t')){return Err(std::io::ErrorKind::InvalidInput.into())}
            let binding=live.binding.clone();
            let job=self.preparation.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.start(attachments.clone())?;
            self.preparing.insert(job,(id,binding,command.clone()));
            self.requests.insert(id,(client,call,crate::parts::permission::required("chat.send")));return Ok(true)
        }
        let chat=Self::target(command).filter(|_|matches!(command,api::command::Chat::Stop(_)|api::command::Chat::Answer(_)));
        // Behind earlier queued ones of its chat, in order; else as it comes, waiting only if a walk of its chat runs.
        if let Some(chat)=chat&&self.queued.get(&chat).is_some_and(|queue|!queue.is_empty()) {return Ok(self.enqueue(chat,Queued{client,call,id,command:command.clone()}))}
        match self.start(client,call,id,command,now) {
            Err(error) if error.kind()==std::io::ErrorKind::WouldBlock&&let Some(chat)=chat=>Ok(self.enqueue(chat,Queued{client,call,id,command:command.clone()})),
            result=>result,
        }
    }

    fn enqueue(&mut self,chat:u32,queued:Queued)->bool {
        self.requests.insert(queued.id,(queued.client,queued.call,crate::parts::permission::required("chat.send")));
        self.queued.entry(chat).or_default().push_back(queued);true
    }

    /// The queued commands of each chat nothing walks or writes any more, in order, until one has to wait again.
    fn release(&mut self,now:u64) {
        for chat in self.queued.keys().copied().collect::<Vec<_>>() {
            loop {
                if self.controls.contains_key(&chat)||self.written.values().any(|pending|pending.chat==chat){break}
                let Some(queued)=self.queued.get_mut(&chat).and_then(VecDeque::pop_front) else{break};
                let outcome=match self.start(queued.client,queued.call,queued.id,&queued.command,now) {
                    Ok(true)=>continue,
                    Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>{self.queued.entry(chat).or_default().push_front(queued);break},
                    Ok(false)=>Outcome::Error("this native harness command is not connected".into()),
                    Err(error)=>Outcome::Error(error.to_string()),
                };
                self.requests.remove(&queued.id);
                if let Some(client)=self.clients.get_mut(&queued.client){client.replies.push_back((queued.call,outcome));}
            }
            if self.queued.get(&chat).is_some_and(VecDeque::is_empty){self.queued.remove(&chat);}
        }
    }

    /// Immediate and deferred commands use the same per-chat input ownership.
    fn start(&mut self,client:u64,call:u64,id:u64,command:&api::command::Chat,now:u64)->std::io::Result<bool>{
        let direct=Self::target(command).filter(|chat|self.live[chat].value.key!="codex"&&matches!(command,api::command::Chat::Send(_)|api::command::Chat::Stop(_)));
        if let Some(chat)=direct&&let Some(queues)=&mut self.queues{queues.direct(id,&self.live[&chat].binding,matches!(command,api::command::Chat::Send(_)))?;}
        let result=self.execute(client,call,id,command,now);
        if direct.is_some()&&!matches!(result,Ok(true))&&let Some(queues)=&mut self.queues{queues.reply(id,&Outcome::Error("unavailable".into()),&[],now)?;}
        result
    }

    fn execute(&mut self,client:u64,call:u64,id:u64,command:&api::command::Chat,now:u64)->std::io::Result<bool>{
        if let api::command::Chat::Limits(params)=command {return self.limits(client,call,id,params.chat,now)}
        if let Some(chat)=Self::target(command)&&self.live.get(&chat).is_some_and(|live|live.value.key=="pi") {
            if !crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_PI) {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            if matches!(command,api::command::Chat::Model(_))&&!crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_PI_CONFIGURE) {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            if !self.enabled("pi")||!self.pi.as_ref().is_some_and(|pi|pi.owned(chat)){
                if matches!(command,api::command::Chat::Get(_)){if let Some(pi)=&mut self.pi{pi.refresh()?;}self.clients.entry(client).or_default().replies.push_back((call,Outcome::Ok(Vec::new())));return Ok(true)}
                return Err(std::io::Error::other("setup: The native Chat integration is not ready. Continue in Terminal."))
            }
        }
        let attachments=self.pinned.get(&id).map(|p|p.attachments.clone()).unwrap_or_default();
        if let Some(chat)=Self::target(command).filter(|chat|self.live[chat].value.key!="codex") {
            let binding=self.live[&chat].binding.clone();
            if matches!(command,api::command::Chat::Stop(_)) {if let Some(queues)=&mut self.queues{queues.stop(&binding)?;}}
            let queue_op=matches!(command,api::command::Chat::QueueAdd(_)|api::command::Chat::QueueEdit(_)|api::command::Chat::QueueOrder(_)|api::command::Chat::QueueSend(_)|api::command::Chat::QueueHold(_)|api::command::Chat::QueueEditing(_)|api::command::Chat::QueueResume(_));
            if queue_op&&!crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_QUEUE){return Err(std::io::ErrorKind::PermissionDenied.into())}
            if self.queues.as_mut().is_some_and(|queues|match queues.command(client,call,&binding,command,&attachments){Ok(accepted)=>accepted,Err(error)=>{self.queue_failure.get_or_insert(error);false}}) {
                self.requests.remove(&id);self.pinned.remove(&id);self.queue_events(now)?;return Ok(true)
            }
            if let Some(error)=self.queue_failure.take(){return Err(error)}
        }
        let side_allowed=!self.closing&&self.active("claude")
            &&crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_SIDE)
            &&["chat.open","chat.send"].iter().all(|name|crate::parts::permission::permits(&self.policy,crate::parts::permission::required(name)));
        if self.sides.call(id,command,side_allowed)? {
            self.requests.insert(id,(client,call,if matches!(command,api::command::Chat::Get(_)){crate::parts::permission::required("chat.open")}else{api::permission_capability_names::AGENT_SIDE}));return Ok(true)
        }
        // Pi's files, images too, as the text fallback: Pi opens the stored copies with its read tool.
        let pi_send=match command {
            api::command::Chat::Send(params) if !params.attachments.is_empty()&&self.live.get(&params.chat).is_some_and(|live|live.value.key=="pi")=>
                Some(api::command::Chat::Send(api::ChatSendParams{chat:params.chat,text:super::attachments::fallback(&params.text,&as_files(&attachments)),mode:params.mode,attachments:Vec::new()})),
            _=>None,
        };
        if let Some(pi)=&mut self.pi&&pi.call(id,pi_send.as_ref().unwrap_or(command),now)? {
            self.requests.insert(id,(client,call,crate::parts::permission::required(if matches!(command,api::command::Chat::Get(_)|api::command::Chat::LimitsRows(_)){"chat.open"}else{"chat.send"})));return Ok(true)
        }
        match command {
            api::command::Chat::Get(params) if self.live.get(&params.chat).is_some_and(|live|live.value.key=="codex"&&live.standalone==Ok(true))=>{
                self.codex.as_ref().ok_or(std::io::ErrorKind::NotConnected)?.verify(&self.live[&params.chat].binding)?;
                self.clients.entry(client).or_default().replies.push_back((call,Outcome::Ok(Vec::new())));return Ok(true)
            }
            api::command::Chat::Get(params) if self.live.get(&params.chat).is_some_and(|live|live.value.key=="claude")=>{
                let revision=self.claude.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.refresh()?;
                self.reads.insert(id,(self.live[&params.chat].binding.clone(),revision));
            }
            api::command::Chat::Model(params) if self.live.get(&params.chat).is_some_and(|live|matches!(live.value.key.as_str(),"claude"|"agy"|"grok"))=>self.model(id,params,now)?,
            api::command::Chat::Answer(params) if self.live.get(&params.chat).and_then(|live|live.prompt.as_ref()).is_some_and(|form|form.id==params.interaction)=>self.choose(id,params,now)?,
            api::command::Chat::Answer(params) if self.controls.contains_key(&params.chat)=>self.model_answer(id,params,now)?,
            api::command::Chat::Get(params) if self.live.get(&params.chat).is_some_and(|live|matches!(live.value.key.as_str(),"agy"|"grok"))=>{
                self.clients.entry(client).or_default().replies.push_back((call,Outcome::Ok(Vec::new())));return Ok(true)
            }
            api::command::Chat::Send(params) if self.live.get(&params.chat).is_some_and(|live|live.value.key=="agy")=>{
                let text=super::attachments::fallback(&params.text,&as_files(&attachments));
                self.navigate(id,params.chat,claude::menu::Goal::Send{text,mode:params.mode,command:false},now)?;
            }
            api::command::Chat::Send(params) if self.live.get(&params.chat).is_some_and(|live|live.value.key=="grok")=>{
                let text=super::attachments::fallback(&grok::literal(&params.text),&as_files(&attachments));
                self.navigate(id,params.chat,claude::menu::Goal::Send{text,mode:params.mode,command:false},now)?;
            }
            // Claude Code's files, images too, as the text fallback after the fenced text: Claude opens the stored copies
            // with its Read tool, and paths alone are not fenced.
            api::command::Chat::Send(params) if self.live.get(&params.chat).is_some_and(|live|live.value.key=="claude")=>{
                let text=super::attachments::fallback(&fence(&params.text),&as_files(&attachments));
                self.navigate(id,params.chat,claude::menu::Goal::Send{text,mode:params.mode,command:false},now)?;
            }
            api::command::Chat::Stop(params) if self.live.get(&params.chat).is_some_and(|live|matches!(live.value.key.as_str(),"claude"|"agy"|"grok"))=>self.navigate(id,params.chat,claude::menu::Goal::Stop,now)?,
            api::command::Chat::Command(params) if self.live.get(&params.chat).is_some_and(|live|live.value.key=="pi")=>{
                if self.controls.contains_key(&params.chat)||self.written.values().any(|pending|pending.chat==params.chat){return Err(std::io::ErrorKind::WouldBlock.into())}
                let mut words=params.text.split_whitespace();
                if matches!(words.next(),Some("/settings"|"/new"|"/resume"|"/tree"|"/fork"|"/reload"|"/quit"))&&words.next().is_some(){return Err(std::io::Error::other("command_arguments: This command does not accept those arguments. Use its listed form."))}
                let binding=self.live[&params.chat].binding.clone();self.owner(&binding,None)?;
                if matches!(params.text.split_whitespace().next(),Some("/new"|"/reload"|"/quit")){self.input(id,params.chat,codex::native::menu::Input::Line(params.text.clone()),None,now)?;}
                else{self.controls.insert(params.chat,Control::new(id,binding,Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Pi{text:params.text.clone(),command:Default::default()},walk:Default::default(),submitted:false,typed:false,identifying:false},now));}
            }
            api::command::Chat::Command(params) if self.live.get(&params.chat).is_some_and(|live|matches!(live.value.key.as_str(),"claude"|"agy"|"grok"))=>self.navigate(id,params.chat,claude::menu::Goal::Send{text:params.text.clone(),mode:api::ChatMode::PROMPT,command:true},now)?,
            api::command::Chat::Side(params)=>{
                if !crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_SIDE){return Err(std::io::ErrorKind::PermissionDenied.into())}
                let parent=&self.live[&params.chat];
                if parent.value.key=="claude" {
                    self.owner(&parent.binding,None)?;
                    self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;
                    let chat=u32::try_from(self.serial).map_err(|_|std::io::ErrorKind::InvalidData)?;
                    let revision=self.claude.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.refresh()?;
                    self.sides.open(id,parent.binding.clone(),chat,parent.value.clone(),params.question.clone(),params.read_only,self.tape.clone(),revision,now)?;
                    self.requests.insert(id,(client,call,api::permission_capability_names::AGENT_SIDE));return Ok(true)
                }
                if parent.value.key!="codex"{return Ok(false)}
                let standalone=parent.standalone==Ok(true);
                if standalone {self.owner(&parent.binding,None)?;}
                self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;
                let chat=u32::try_from(self.serial).map_err(|_|std::io::ErrorKind::InvalidData)?;
                self.codex.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.side(id,parent.binding.clone(),chat,parent.value.clone(),params.question.clone(),params.read_only,standalone,now)?;
            }
            api::command::Chat::Send(params)=>{
                if self.codex.as_ref().is_some_and(|codex|codex.owned(params.chat)) {
                    self.codex.as_mut().unwrap().call(id,command,&attachments,now)?;
                }else if let Some(codex)=&mut self.codex&&codex.tell(id,params.chat,Some((&params.text,&attachments,params.mode)),now)?{}
                else if let Some(message)=self.surface(params.chat){return Err(message)}
                else{let input=if params.attachments.is_empty(){codex::native::menu::Input::Submit(params.text.clone(),false)}else{codex::native::menu::Input::Attached(params.text.clone(),attachments.clone())};self.input(id,params.chat,input,None,now)?;}
            }
            api::command::Chat::Stop(params)=>{
                if self.codex.as_ref().is_some_and(|codex|codex.owned(params.chat)) {
                    self.codex.as_mut().unwrap().call(id,command,&attachments,now)?;
                }else if let Some(codex)=&mut self.codex&&codex.tell(id,params.chat,None,now)?{}
                else{self.input(id,params.chat,codex::native::menu::Input::Submit(String::new(),true),None,now)?;}
            }
            api::command::Chat::Command(params)=>{
                let native=self.live.get(&params.chat).is_some_and(|live|live.value.key=="codex");
                let accepted=if native {match &mut self.codex{Some(codex)=>codex.call(id,command,&attachments,now)?,None=>false}}else{false};
                // An identified terminal remains authoritative before its optional native channel opens.
                if !accepted{
                    if native&&let Some(message)=self.surface(params.chat){return Err(message)}
                    if let Some(reading)=codex::native::menu::Reading::new(&params.text).filter(|_|native){self.reading(id,params.chat,reading,now)?;}
                    else{self.input(id,params.chat,codex::native::menu::Input::Line(params.text.clone()),None,now)?;}
                }
            }
            _=>{let Some(codex)=&mut self.codex else {return Ok(false)};if !codex.call(id,command,&attachments,now)?{return Ok(false)}}
        }
        self.requests.insert(id,(client,call,crate::parts::permission::required(if matches!(command,api::command::Chat::Get(_)){"chat.open"}else{"chat.send"})));
        Ok(true)
    }

    /// chat.limits (019): Codex asks its App Server, else reads its rollout's tail; Claude runs its status line;
    /// Antigravity and Grok run their own `usage --json`; other agents report none.
    fn limits(&mut self,client:u64,call:u64,id:u64,chat:u32,now:u64)->std::io::Result<bool>{
        let binding=self.live[&chat].binding.clone();
        let outcome=match self.live[&chat].value.key.as_str() {
            "codex"=>{
                let command=api::command::Chat::Limits(api::ChatLimitsParams{chat});
                if self.codex.as_mut().map_or(Ok(false),|codex|codex.call(id,&command,&[],now))? {
                    self.requests.insert(id,(client,call,crate::parts::permission::required("chat.open")));return Ok(true)
                }
                codex::limits::answer(&self.tape,&self.limits_section(),binding.transcript.as_deref(),Some("unavailable: The agent's App Server is not connected".into()))
            }
            "claude" if !self.enabled("claude")||!crate::parts::permission::permits(&self.policy,messages::api::permission_capability_names::HOOKS_CONFIGURE)=>Outcome::Error("permission_denied: This SSH feature is disabled".into()),
            "claude"=>match self.claude_read(binding,client,call,now) {Ok(())=>return Ok(true),Err(error)=>Outcome::Error(error.to_string())},
            "agy" if self.closing||!self.active("agy")=>Outcome::Error("unavailable: Antigravity is not available here".into()),
            "agy"=>match self.usage_read("agy",&binding,client,call) {Ok(())=>return Ok(true),Err(error)=>Outcome::Error(error.to_string())},
            "grok" if self.closing||!self.active("grok")=>Outcome::Error("unavailable: Grok is not available here".into()),
            "grok"=>match self.usage_read("grok",&binding,client,call) {Ok(())=>return Ok(true),Err(error)=>Outcome::Error(error.to_string())},
            _=>Outcome::Unsupported,
        };
        self.clients.entry(client).or_default().replies.push_back((call,outcome));Ok(true)
    }

    fn limits_section(&self)->String{format!("chat/{}/limits",self.source)}

    /// An Antigravity or Grok limits read: the session's own program runs `usage --json` on the worker (agy::limits::run),
    /// the whole run on the tape; `usages_done` answers it. A second read of that agent's while one runs is `busy`.
    fn usage_read(&mut self,agent:&'static str,binding:&crate::chat::Binding,client:u64,call:u64)->std::io::Result<()>{
        use std::collections::btree_map::Entry;
        let section=format!("{}/{agent}",self.limits_section());
        let usage=match self.usages.entry(agent) {
            Entry::Occupied(usage)=>usage.into_mut(),
            Entry::Vacant(place)=>place.insert(Usage{worker:crate::parts::work::Worker::new(1,1,self.tape.clone(),section.clone())?,serial:0,running:None}),
        };
        if usage.running.is_some(){return Err(std::io::Error::other("busy: Limits are being read"))}
        let id=usage.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;
        let own:&[&str]=if agent=="grok"{&grok::limits::ENVIRONMENT}else{&[]};
        let (tape,process)=(self.tape.clone(),binding.process.clone());
        usage.worker.submit(id,move||tape.call(&format!("{section}/{id}"),"usage",process.encoded(),||agy::limits::run(&process,own)))?;
        usage.serial=id;usage.running=Some((id,client,call));Ok(())
    }

    /// Answers the `usage` runs that finished (a cancelled one: `cancelled`).
    fn usages_done(&mut self)->std::io::Result<()>{
        for (agent,usage) in &mut self.usages {
            let mut done=Vec::new();usage.worker.drain(|completion|done.push(completion))?;
            for completion in done {
                let (id,client,call)=usage.running.take().ok_or(std::io::ErrorKind::InvalidData)?;
                if id!=completion.id{return Err(std::io::ErrorKind::InvalidData.into())}
                let read=if *agent=="grok"{grok::limits::outcome}else{agy::limits::outcome};
                let outcome=completion.value.map_or_else(||Outcome::Error("cancelled: The limits read was cancelled".into()),|ran|agy::limits::answer(ran,agent,read));
                self.clients.entry(client).or_default().replies.push_back((call,outcome));
            }
        }
        Ok(())
    }

    /// The status line a Claude limits read sets: the installed hook's command (found once).
    fn claude_command(&mut self)->std::io::Result<String>{
        if let Some(command)=&self.hook{return Ok(command.clone())}
        let command=super::install::worker::hook_command(&self.tape,&self.limits_section(),self.storage.as_deref().ok_or(std::io::ErrorKind::NotConnected)?,"claude")?;
        self.hook=Some(command.clone());Ok(command)
    }

    /// Sets the status line in the session's folder; the session's run of it answers (`status_line`), else `expired`.
    fn claude_read(&mut self,binding:crate::chat::Binding,client:u64,call:u64,now:u64)->std::io::Result<()>{
        use std::os::unix::ffi::OsStrExt;
        let session=binding.session.clone().ok_or_else(||std::io::Error::other("changed: Claude conversation changed"))?;
        if self.claude_limits.contains_key(&binding.directory){return Err(std::io::Error::other("busy: Limits are being read"))}
        let command=self.claude_command()?;
        let route=self.native.as_ref().and_then(|native|native.borrow().hooks.route(&binding));
        let command=claude::limits::reading_command(&command,route.as_deref())?;
        let args=crate::value::map(vec![("directory",crate::value::bytes(binding.directory.as_os_str().as_bytes())),("command",crate::value::text(&command))]).encoded();
        let written=self.tape.call(&self.limits_section(),"set",args,||claude::limits::set(&binding.directory,&command).map(|written|claude::limits::encode(&written)))?;
        let written=claude::limits::decode(&written)?;
        self.claude_limits.insert(binding.directory,ClaudeReading{session,client,call,deadline:now.saturating_add(claude::limits::WAIT),written});Ok(())
    }

    /// A read ends: its folder's file is put back and its client answered (the windows even if putting back failed: the
    /// next status line repairs the file).
    fn claude_finish(&mut self,directory:&std::path::Path,result:Result<Vec<api::ChatLimitWindow>,String>)->std::io::Result<()>{
        let Some(reading)=self.claude_limits.remove(directory) else {return Ok(())};
        let _=self.tape.call(&self.limits_section(),"restore",claude::limits::encode(&reading.written),||claude::limits::restore(&reading.written).map(|()|Vec::new()));
        let outcome=match result {Ok(windows)=>Outcome::Ok(api::ChatLimits{windows}.encoded()),Err(message)=>Outcome::Error(message)};
        self.clients.entry(reading.client).or_default().replies.push_back((reading.call,outcome));Ok(())
    }

    /// A Claude status line ran: the read waiting on its session takes its windows; with none waiting, a dead read's
    /// line is taken out of the folder it ran in.
    fn status_line(&mut self,session:Option<String>,folder:Option<Vec<u8>>,windows:Vec<api::ChatLimitWindow>)->std::io::Result<Outcome>{
        let waiting=self.claude_limits.iter().find(|(_,reading)|Some(&reading.session)==session.as_ref()).map(|(directory,_)|directory.clone());
        if let Some(directory)=waiting {self.claude_finish(&directory,Ok(windows))?;}
        else if self.claude_limits.is_empty()&&let Some(folder)=folder.map(|bytes|std::path::PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes))).filter(|folder|folder.is_absolute()) {
            use std::os::unix::ffi::OsStrExt;
            let command=self.claude_command()?;
            let _=self.tape.call(&self.limits_section(),"repair",crate::value::bytes(folder.as_os_str().as_bytes()).encoded(),||claude::limits::repair(&folder,&command).map(|()|Vec::new()));
        }
        Ok(Outcome::Ok(api::ChatIngested{answers:None}.encoded()))
    }

    /// Typed now, the text and its Return would go to the open Codex menu (Return picks its selected choice): the
    /// attention it set, as the failure.
    fn surface(&self,chat:u32)->Option<std::io::Error>{
        self.live.get(&chat).and_then(|live|live.surface.as_ref()).map(|message|std::io::Error::other(format!("attention: {message}")))
    }

    fn input(&mut self,call:u64,chat:u32,input:codex::native::menu::Input,control:Option<&'static str>,now:u64)->std::io::Result<()> {
        use codex::native::menu::Input;
        if matches!(&input,Input::Paste(text)|Input::Line(text)|Input::Submit(text,_)|Input::Attached(text,_) if text.chars().any(|c|c<' '&&c!='\n'&&c!='\t')){return Err(std::io::ErrorKind::InvalidInput.into())}
        if self.written.values().any(|w|w.chat==chat){return Err(std::io::ErrorKind::WouldBlock.into())}
        let binding=self.live.get(&chat).ok_or(std::io::ErrorKind::NotFound)?.binding.clone();
        let command=matches!(input,Input::Line(_));
        let input=match input {
            Input::Submit(text,false)=>VecDeque::from([Input::Paste(fence(&text)),Input::Key(term::Key::Enter)]),
            Input::Line(text)=>VecDeque::from([Input::Paste(text),Input::Key(term::Key::Enter)]),
            Input::Attached(text,attachments)=>{
                let mut keys=VecDeque::new();
                for attachment in attachments.iter().filter(|a|a.image){let path=std::str::from_utf8(&attachment.path).map_err(|_|std::io::ErrorKind::InvalidInput)?;keys.push_back(Input::Paste(codex::native::menu::quoted(path)));}
                let text=super::attachments::fallback(&if keys.is_empty(){fence(&text)}else{text},&attachments);
                if !text.trim().is_empty(){keys.push_back(Input::Paste(text));}keys.push_back(Input::Key(term::Key::Enter));keys
            },
            input=>VecDeque::from([input]),
        };
        let mut pending=Written{call,chat,pane:binding.terminal,token:0,length:0,control,command,binding,owner:None,input,typed:false,settle:0,drain:None,settled:false,rpc:false,result:None,wait:None,moved:now,left:usize::MAX,begun:true};
        if !self.turn(&pending.binding,now){
            self.sent=self.sent.checked_add(1).ok_or(std::io::ErrorKind::InvalidInput)?;pending.token=self.sent;pending.begun=false;pending.wait=Some(now.saturating_add(AGAIN));
            self.written.insert(pending.token,pending);return Ok(())
        }
        self.write(&mut pending,now)?;self.written.insert(pending.token,pending);Ok(())
    }

    /// Whether this helper may type into the chat's agent now. A tmux agent is every device's: the helpers of its host take
    /// turns (`native::typing`), each from before it reads the prompt until its Return is written, so that none pastes
    /// after another's text. A native terminal is this helper's alone. `turns_over` gives it back.
    fn turn(&mut self,binding:&crate::chat::Binding,now:u64)->bool {
        let since=match self.turns.get(&binding.chat) {
            Some(turn) if turn.held=>return true,
            Some(turn) if now<turn.next=>return false,
            turn=>turn.map_or(now,|turn|turn.since),
        };
        let Some(native)=&self.native else{return true};
        let native=native.borrow();
        if kind(&native,binding.terminal)!="tmux"{return true}
        let mut lock=None;
        let taken=self.tape.fact("chat/typing","take",crate::value::unsigned(binding.process.pid.into()).encoded(),||{
            lock=crate::native::typing::take(native.startup.get()?.path.parent().ok_or(std::io::ErrorKind::NotFound)?,binding.process.pid)?;
            Ok(crate::value::boolean(lock.is_some()).encoded())
        },|bytes|{let value=crate::value::read(bytes)?;crate::value::view(&value).boolean().ok_or_else(||std::io::ErrorKind::InvalidData.into())});
        let held=match taken {
            Ok(taken)=>taken||now>=since.saturating_add(TURN),
            // Without the lock (a home that has none) it types as if alone.
            Err(error)=>{if !self.tape.replaying(){crate::hooks::noted(&TYPING,&format!("dispatch-helper: typing is not shared with other devices: {error}"));}true},
        };
        self.turns.insert(binding.chat,Turn{since,next:now.saturating_add(AGAIN),held,lock});held
    }
    /// Gives back the agents nothing of this helper types into any more. A walk that waits for the user keeps none.
    fn turns_over(&mut self) {
        let (controls,written,codex)=(&self.controls,&self.written,&self.codex);
        self.turns.retain(|chat,_|controls.get(chat).is_some_and(|control|!control.asked)||written.values().any(|pending|pending.chat==*chat)
            ||codex.as_ref().is_some_and(|codex|codex.walking(*chat)));
    }

    fn owner(&self,binding:&crate::chat::Binding,expected:Option<&api::SshProcess>)->std::io::Result<api::SshProcess>{
        use crate::process::observed::Observed;
        use std::io;
        let native=self.native.as_ref().ok_or(io::ErrorKind::NotConnected)?.borrow();
        let shell=native.panes.get(&binding.terminal).ok_or(io::ErrorKind::NotFound)?.pid().ok_or(io::ErrorKind::NotFound)?;
        let section=format!("chat/{}/{}",self.live.get(&binding.chat).ok_or(io::ErrorKind::NotFound)?.value.key,binding.chat);
        let observed=Observed::new(self.tape.clone(),format!("{section}/input"));
        let owner=observed.sample(shell)?;let agent=observed.sample(binding.process.pid)?;let uid=observed.uid()?;
        if expected.is_some_and(|expected|*expected!=owner.process)||agent.process!=binding.process
            ||owner.uid!=uid||agent.uid!=uid||owner.tty==0||agent.tty!=owner.tty||agent.group!=owner.foreground||agent.foreground!=owner.foreground
            ||!crate::process::descendant_with(&binding.process,&owner.process,uid,|pid|observed.sample(pid))? {return Err(io::Error::other("destination_changed: The agent no longer owns this terminal."))}
        // Either changed between the two samples (a program coming to or leaving the foreground): not known, so not now.
        if observed.sample(shell)?!=owner||observed.sample(agent.process.pid)?!=agent{return Err(io::Error::new(io::ErrorKind::WouldBlock,"busy: The terminal's program changed while it was checked."))}
        Ok(owner.process)
    }

    fn write(&mut self,pending:&mut Written,now:u64)->std::io::Result<()> {
        use crate::{parts::permission,value};
        use codex::native::menu::Input;
        use std::io;
        if self.closing&&!self.finishes(pending.call){return Err(io::ErrorKind::BrokenPipe.into())}
        if !permission::permits(&self.policy,pending.control.unwrap_or(permission::required("chat.send"))){return Err(io::ErrorKind::PermissionDenied.into())}
        let live=self.live.get(&pending.chat).ok_or(io::ErrorKind::NotFound)?;
        if live.retired||self.ending.contains(&pending.chat)||self.permitted(live.binding.terminal)!=Some(true)||live.binding.process!=pending.binding.process||live.binding.terminal!=pending.pane
            ||pending.binding.session.as_ref().is_some_and(|session|!session.is_empty()&&live.binding.session.as_ref()!=Some(session)) {return Err(io::Error::other("destination_changed: The agent conversation changed."))}
        if live.value.key=="codex" {
            let standalone=live.standalone.as_ref().map_err(|bytes|crate::value::failure(bytes).unwrap_or_else(|error|error))?;
            if *standalone{self.codex.as_ref().ok_or(io::ErrorKind::NotConnected)?.verify(&pending.binding)?;}
        }
        let section=format!("chat/{}/{}",live.value.key,pending.chat);
        if live.value.key=="agy" {
            let session=self.tape.call(&section,"presence",pending.binding.process.encoded(),||agy::discovery::verify(&pending.binding))?;
            // A binding made before agy's first conversation takes the one its process opens first, as discovery keeps
            // that chat (`discover_agy`). Its first message opens one, and so does a command of agy's own: /model
            // leaves "Exited /model command" in a new conversation (1.6.1), up to a second before discovery names it,
            // which refused the picker's next walk and a message sent right after it.
            let first=pending.binding.session.is_none()&&live.binding.session.as_deref().is_none_or(|bound|bound.as_bytes()==session.as_slice());
            if session!=pending.binding.session.as_deref().unwrap_or_default().as_bytes()&&!first{
                return Err(io::Error::other("destination_changed: The Antigravity conversation changed."))
            }
        }
        if live.value.key=="grok" {
            // Its process opened or closed a conversation since discovery: which one the screen shows is read again first.
            let open=self.tape.call(&section,"open",pending.binding.process.encoded(),||grok::discovery::verify(&pending.binding))?;
            if open!=live.grok.sessions(){return Err(io::Error::other("destination_changed: Grok's open conversations changed."))}
        }
        let owner=self.owner(&pending.binding,pending.owner.as_ref())?;pending.owner=Some(owner);
        let mut native=self.native.as_ref().ok_or(io::ErrorKind::NotConnected)?.borrow_mut();
        let kind=kind(&native,pending.pane);
        let pane=native.panes.get_mut(&pending.pane).ok_or(io::ErrorKind::NotFound)?;
        if pane.eof||pane.ended.is_some(){return Err(io::ErrorKind::BrokenPipe.into())}
        let modes=&pane.term.frame().display.modes;let keyboard=term::Keyboard::default();
        let key=|key|term::key(&term::KeyEvent{key,action:term::Action::Press,mods:term::Mods(0),consumed:term::Mods(0),text:String::new(),composing:false,base:None},modes,&keyboard);
        let input=pending.input.pop_front().ok_or(io::ErrorKind::InvalidData)?;
        pending.settle=match &input {Input::Paste(text) if kind=="tmux"=>if live.value.key=="codex"&&["/exit","/quit"].contains(&text.as_str()){100}else{300},_=>0};
        pending.drain=(matches!(input,Input::Paste(_))&&kind=="native").then_some(now.saturating_add(DRAIN));pending.settled=false;
        let bytes=match &input {
            Input::Paste(text)=>term::paste(text.as_bytes(),modes),Input::Key(value)=>key(*value),Input::Raw(bytes)=>bytes.clone(),
            Input::Submit(_,true)=>{
                let (key,mods)=if live.value.key=="claude" {(term::Key::Escape,term::Mods(0))}else{(term::Key::Char('c'),term::Mods::CTRL)};
                let base=if let term::Key::Char(c)=key{Some(c)}else{None};
                term::key(&term::KeyEvent{key,action:term::Action::Press,mods,consumed:term::Mods(0),text:String::new(),composing:false,base},modes,&keyboard)
            },_=>return Err(io::ErrorKind::InvalidInput.into()),
        };
        self.sent=self.sent.checked_add(1).ok_or(io::ErrorKind::InvalidInput)?;pending.token=self.sent;pending.length=bytes.len();pending.wait=None;pending.result=None;pending.moved=now;pending.left=usize::MAX;
        let args=value::map(vec![("token",value::unsigned(pending.token)),("bytes",value::bytes(&bytes))]).encoded();
        self.tape.call(&section,"input",args,||Ok(Vec::new()))?;
        let pane=native.panes.get_mut(&pending.pane).ok_or(io::ErrorKind::NotFound)?;
        pane.input(self.source,pending.token,bytes);pane.leases+=1;Ok(())
    }

    fn forget(&mut self,key:&str,ended:&[api::SshProcess]) {
        let chats=self.live.iter().filter_map(|(&chat,live)|(!live.retired&&live.value.key==key&&ended.contains(&live.binding.process)).then_some(chat)).collect::<Vec<_>>();
        self.expire(chats)
    }

    /// When the first input in flight ends if its terminal takes nothing more of it (`STALL`).
    pub(super) fn stall(&self)->Option<u64>{self.written.values().map(|pending|pending.moved.saturating_add(STALL)).min()}
    /// Ending chats nothing is in flight to any more.
    pub(super) fn settled(&self)->Vec<u32> {self.ending.iter().copied().filter(|chat|!self.written.values().any(|pending|pending.chat==*chat)).collect()}

    /// Their agents ended. One with a submission in flight ends after it settles, as upstream's Chat sees it (the
    /// submission's result first, then the exit): its next input is refused meanwhile, as to a changed destination.
    fn expire(&mut self,chats:Vec<u32>) {
        let (later,chats):(Vec<u32>,Vec<u32>)=chats.into_iter().partition(|chat|self.written.values().any(|pending|pending.chat==*chat));
        self.ending.extend(later);
        for chat in chats {
            let retired=if self.live[&chat].value.key=="codex"&&let Some(codex)=&mut self.codex{codex.retire(chat)}else{Ok(())};
            match retired {Ok(())=>self.withdraw(chat),Err(error)=>self.fail(chat,error.to_string())}
        }
    }

    fn withdraw(&mut self,chat:u32) {
        if let Some(live)=self.live.get_mut(&chat){
            live.retired=true;live.walk=Default::default();live.value.process=None;live.value.owner.clear();
            live.value.busy=false;live.value.activity=None;live.value.dialog=None;live.value.compacting=false;
            live.value.interactions.clear();live.value.agents.clear();live.value.subagents.clear();live.value.shells.clear();live.launched.clear();live.agy_agents=Default::default();
        }
        self.questions.retain(|_,(id,_)|*id!=chat);self.interactions.remove(&chat);self.agents.remove(&chat);self.guards.remove(&chat);self.rebuild(chat);
    }

    /// One chat's own native connection failed: only that chat ends. Its connections are dropped with each pending call
    /// answered once; it is retired for good with the failure as its attention (discovery never rebinds its process).
    fn fail(&mut self,chat:u32,reason:String) {
        let mut events=self.codex.as_mut().map_or(Vec::new(),|codex|codex.abandon(chat));
        if let Some(pi)=&mut self.pi{events.extend(pi.abandon(chat,&reason));}
        if let Some(live)=self.live.get_mut(&chat)&&!live.failed{live.failed=true;live.value.attention=Some(reason);self.withdraw(chat);}
        self.deliver(events);
    }

    /// The live chats a transcript key is read for.
    fn readers(&self,key:&super::transcript::Key)->Vec<u32> {
        use std::os::unix::ffi::OsStrExt;
        self.live.iter().filter_map(|(&chat,live)|(!live.retired&&live.value.key==key.harness&&live.binding.session.as_ref()==Some(&key.session)
            &&key.leaf.as_ref().is_none_or(|leaf|leaf==&live.value.leaf)&&live.binding.transcript.as_ref().is_some_and(|path|path.as_os_str().as_bytes()==key.path)).then_some(chat)).collect()
    }

    /// Events into shared state; each reply goes once to the client that made its request.
    fn deliver(&mut self,events:Vec<crate::chat::Event>) {
        for event in events {
            if let Some((id,outcome))=self.receive(event)&&let Some((client,call,_))=self.requests.remove(&id)&&let Some(client)=self.clients.get_mut(&client){client.replies.push_back((call,outcome));}
        }
    }

    pub(super) fn preparation_descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.preparation.as_ref().map_or(Vec::new(),super::attachments::Preparation::descriptors)}
    pub(super) fn cancel(&mut self,call:Option<u64>)->std::io::Result<bool>{
        let jobs=self.preparing.iter().filter_map(|(&job,(id,_,_))|call.is_none_or(|call|call==*id).then_some((job,*id))).collect::<Vec<_>>();
        let mut matched=!jobs.is_empty();let mut failure=None;
        for(job,id)in jobs {
            if call==Some(id){self.requests.remove(&id);}
            if let Err(error)=self.preparation.as_mut().ok_or_else(||std::io::Error::from(std::io::ErrorKind::NotConnected)).and_then(|work|work.cancel(job)){failure.get_or_insert(error);}
        }
        for queue in self.queued.values_mut() {
            for queued in std::mem::take(queue) {
                if call.is_some_and(|call|call!=queued.id){queue.push_back(queued);continue}
                matched=true;self.requests.remove(&queued.id);
                if call!=Some(queued.id)&&let Some(client)=self.clients.get_mut(&queued.client){client.replies.push_back((queued.call,Outcome::Error("interrupted: The native operation was cancelled.".into())));}
            }
        }
        self.queued.retain(|_,queue|!queue.is_empty());
        let kept=if call.is_none()&&self.finish.is_some_and(|until|self.now<until){self.finishing()}else{BTreeSet::new()};
        let chats=self.controls.iter().filter_map(|(&chat,control)|(!kept.contains(&control.call)&&call.is_none_or(|call|control.call==call||control.answers.contains(&call))).then_some(chat)).collect::<Vec<_>>();
        for chat in chats {
            matched=true;let control=self.controls.remove(&chat).unwrap();
            for pending in self.written.values_mut().filter(|pending|pending.call==control.call){pending.input.clear();pending.settle=0;pending.drain=None;pending.wait=None;}
            if let Some(live)=self.live.get_mut(&chat).filter(|live|live.binding==control.binding){control.clear(&mut live.value);live.walk=Default::default();}
            for event in control.failed("interrupted: The native operation was cancelled.".into()) {
                if let Some((id,outcome))=self.receive(event)&&let Some((client,request,_))=self.requests.remove(&id)&&call!=Some(id)&&let Some(client)=self.clients.get_mut(&client){client.replies.push_back((request,outcome));}
            }
            self.rebuild(chat);
        }
        failure.map_or(Ok(matched),Err)
    }
    pub(super) fn preparation_finished(&mut self)->std::io::Result<bool>{let prepared=self.preparation.as_mut().map_or(Ok(true),super::attachments::Preparation::finish)?;let queued=if self.closing{self.queues.as_mut().map_or(Ok(true),super::queue::Queues::finished)?}else{true};Ok(prepared&&queued)}
    fn prepared(&mut self,now:u64)->std::io::Result<()> {
        let results=self.preparation.as_mut().map_or(Ok(Vec::new()),super::attachments::Preparation::step)?;
        for(job,result)in results {
            let(id,binding,command)=self.preparing.remove(&job).expect("the preparation reports only jobs this backend started, once");
            let Some((client,call,permission))=self.requests.get(&id).copied()else{continue};
            let result:std::io::Result<()>=(||{
                if self.closing||!crate::parts::permission::permits(&self.policy,permission)||!self.active(&self.live.get(&binding.chat).ok_or(std::io::ErrorKind::NotFound)?.value.key){return Err(std::io::ErrorKind::PermissionDenied.into())}
                let live=self.live.get(&binding.chat).filter(|live|!live.retired&&live.binding.process==binding.process&&live.binding.session==binding.session&&live.binding.terminal==binding.terminal&&live.binding.directory==binding.directory).ok_or_else(||std::io::Error::other("destination_changed: The agent conversation changed."))?;
                let current=live.binding.clone();let standalone=live.standalone==Ok(true);
                if !self.codex.as_ref().is_some_and(|codex|codex.owned(binding.chat)){
                    self.owner(&current,None)?;
                    if standalone{self.codex.as_ref().ok_or(std::io::ErrorKind::NotConnected)?.verify(&current)?;}
                }
                let prepared=result?;
                self.pinned.insert(id,prepared);
                if !self.execute(client,call,id,&command,now)?{return Err(std::io::ErrorKind::Unsupported.into())}Ok(())
            })();
            if let Err(error)=result{
                self.pinned.remove(&id);self.requests.remove(&id);
                if let Some(client)=self.clients.get_mut(&client){client.replies.push_back((call,Outcome::Error(error.to_string())));}
            }
        }Ok(())
    }
    pub(super) fn step(&mut self,now:u64)->std::io::Result<()> {
        self.now=now;if let Some(error)=self.queue_failure.take(){return Err(error)}
        self.expire_questions(now)?;
        self.usages_done()?;
        self.read_subagents(now)?;
        for directory in self.claude_limits.iter().filter(|(_,reading)|reading.deadline<=now).map(|(directory,_)|directory.clone()).collect::<Vec<_>>() {
            self.claude_finish(&directory,Err("expired: Claude Code did not run its status line".into()))?;
        }
        // Their submissions' results went out in an earlier pass (Chat publishes a pass's state before its results).
        let settled=self.settled();self.ending.retain(|chat|!settled.contains(chat));self.expire(settled);
        let withdrawn = self.live.iter().filter_map(|(&chat, live)| {
            (!live.retired&&self.permitted(live.binding.terminal)==Some(false)).then_some(chat)
        }).collect();
        self.expire(withdrawn);
        self.prepared(now)?;
        if let Some(native)=&self.native {let native=native.borrow();self.launches.retain(|(pane,_),_|native.panes.get(pane).is_some_and(|pane|pane.ended.is_none()));}
        if self.guards.values().any(|deadline|deadline.is_some_and(|at|at<=now)) {
            for deadline in self.guards.values_mut().filter(|deadline|deadline.is_some_and(|at|at<=now)){*deadline=None;}
            if let Some(claude)=&mut self.claude{claude.refresh()?;}
        }
        self.discover_agy(now)?;
        self.discover_grok(now)?;
        let allowed=!self.closing&&self.active("claude")&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"));
        if !allowed{self.hooked.clear();}
        let discovered=self.claude.as_mut().map_or(Ok(None),|claude|claude.step(allowed,now))?;
        let mut refreshed=None;
        if let Some((revision,sessions,ended))=discovered {
            self.claude_revision=revision;
            let mut current=BTreeMap::new();
            self.forget("claude",&ended);
            for session in sessions {
                if !self.hosts(session.pane,&session.owner,&session.process){continue}
                let replaced=self.live.iter().filter_map(|(&chat,live)|(!live.retired&&live.value.key=="claude"&&live.binding.process==session.process&&live.binding.terminal==session.pane&&live.binding.session.as_deref()!=Some(session.registration.session.as_str())).then_some(chat)).collect();
                self.expire(replaced);
                let existing=self.live.iter().find_map(|(&chat,live)|(live.value.key=="claude"&&live.binding.process==session.process&&live.binding.session.as_deref()==Some(session.registration.session.as_str())).then_some(chat));
                let chat=match existing{Some(chat)=>chat,None=>{self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;u32::try_from(self.serial).map_err(|_|std::io::ErrorKind::InvalidData)?}};
                let mut value=self.live.get(&chat).map(|live|live.value.clone()).unwrap_or_else(||api::ChatValue{harness:"Claude Code".into(),key:"claude".into(),..Default::default()});
                value.process=Some(api::ChatProcess{pid:session.process.pid,start:vec![session.process.seconds,session.process.microseconds],executable:session.process.executable.clone()});
                value.owner=session.process.encoded();value.conversation=Some(session.registration.session.clone());
                value.busy=session.registration.status!="idle";value.activity=Some(session.registration.status);
                value.dialog=session.registration.waiting;value.version=session.registration.version;
                value.title=session.registration.name.or(value.title);
                value.commands=super::claude::commands();
                let started=session.registration.started_ms;
                if let Some(started)=started{value.shells.retain(|shell|shell.started_ms.is_none_or(|ms|ms>=started));}
                if value.dialog.is_none()||self.questions.values().any(|(id,_)|*id==chat){self.guards.remove(&chat);}
                else{let deadline=if self.enabled("claude"){Some(now.saturating_add(3000))}else{None};self.guards.entry(chat).or_insert(deadline);}
                let own_usage=self.controls.get(&chat).is_some_and(|control|control.state.walk.reading_usage());
                value.attention=value.dialog.as_deref().filter(|_|self.guards.get(&chat)==Some(&None)&&!own_usage).and_then(|reason|match reason{
                    "permission prompt"=>Some("Claude needs permission in Terminal."),"input needed"=>Some("Claude is waiting for an answer in Terminal."),"dialog open"=>Some("Claude has a dialog open in Terminal."),_=>None}).map(str::to_owned);
                // A binding that fails is that chat's failure, as Codex's is (never this helper's end).
                if let Err(error)=self.bind(crate::chat::Binding{chat,terminal:session.pane,process:session.process,session:Some(session.registration.session),transcript:Some(session.registration.transcript),directory:session.registration.directory},value,now){
                    if self.live.contains_key(&chat){self.fail(chat,error.to_string());}continue
                }
                self.live.get_mut(&chat).unwrap().started_ms=started;
                current.insert(chat,self.live[&chat].binding.clone());
            }
            self.rehook(&current);refreshed=Some((revision,current));self.listed();
        }
        let pi_allowed=!self.closing&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"))&&crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_PI);
        if let Some((found,ended))=self.pi.as_mut().map_or(Ok(None),|pi|pi.discover(pi_allowed,now))? {
            self.forget("pi",&ended);let failed=self.pi.as_mut().unwrap().forget(&ended);self.deliver(failed);
            for found in found {
                if !self.hosts(found.pane,&found.owner,&found.process){continue}
                let Ok(registration)=super::pi::Pi::registration(&found)else{continue};
                let enabled=self.enabled("pi");let setup=registration.is_none()||!enabled;
                let (session,transcript)=registration.map_or((None,None),|(session,transcript)|(Some(session),transcript));
                let existing=self.live.iter().find_map(|(&chat,live)|(live.value.key=="pi"&&live.binding.process==found.process&&live.binding.session.as_deref()==session.as_deref()).then_some(chat));
                if existing.is_none()&&self.live.values().any(|live|!live.retired&&live.value.key=="pi"&&live.binding.process==found.process){self.forget("pi",std::slice::from_ref(&found.process));let failed=self.pi.as_mut().unwrap().forget(std::slice::from_ref(&found.process));self.deliver(failed);}
                let chat=match existing{Some(chat)=>chat,None=>{self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;u32::try_from(self.serial).map_err(|_|std::io::ErrorKind::InvalidData)?}};
                let mut value=self.live.get(&chat).map(|live|live.value.clone()).unwrap_or_else(||api::ChatValue{harness:"Pi".into(),key:"pi".into(),busy:true,..Default::default()});
                value.process=Some(api::ChatProcess{pid:found.process.pid,start:vec![found.process.seconds,found.process.microseconds],executable:found.process.executable.clone()});value.owner=found.process.encoded();value.conversation=session.clone();
                value.setup=setup.then(||super::pi::SETUP.into());if setup{value.busy=false;value.interactions.clear();}
                let binding=crate::chat::Binding{chat,terminal:found.pane,process:found.process.clone(),session,transcript,directory:found.directory.clone()};
                self.bound(binding.clone(),value.clone());
                if let Err(error)=self.pi.as_mut().unwrap().bind(binding,value,found,enabled,now){self.live.get_mut(&chat).unwrap().value.attention=Some(error.to_string());self.rebuild(chat);}
            }
            self.listed();
        }
        let history_allowed=!self.closing&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"));
        let mut unread=Vec::new();
        if !history_allowed&&let Some(history)=&mut self.history{history.close();}
        let listed=self.clients.values().any(|client|client.listing);
        // 019 overview reads never page a live Claude/Codex chat. Pi's list read is its page; a channel-less Codex state
        // still reads its recent page, as upstream chat.state does. A real open chat continues its own history.
        let keys:BTreeSet<_>=self.live.iter().filter(|(chat,live)|history_allowed&&(live.value.key!="pi"||pi_allowed)&&(self.shown(**chat)||listed&&(matches!(live.value.key.as_str(),"pi"|"agy"|"grok")||live.value.key=="codex"&&live.standalone==Ok(true))))
            .filter_map(|(_,live)|transcript_key(live)).collect();
        if let Some(history)=&mut self.history {
            if history_allowed&&history.resume()? {
                for key in &keys {
                    if let Err(error)=history.select(&api::ChatKeyTranscript{key:key.harness.clone(),path:key.path.clone(),session:key.session.clone(),earlier:None,child:api::ChatChild::Open},key.leaf.clone()){unread.push((key.clone(),error.to_string()));}
                }
            }
            history.retain(&keys);
            let pages=history.step(now)?;
            for (key,generation,initial,parsed) in pages {
                let chats=if history_allowed{self.readers(&key)}else{Vec::new()};
                for chat in chats {
                    let live=self.live.get_mut(&chat).unwrap();
                    if key.harness=="codex" {
                        if live.standalone==Ok(true) {
                            live.value.busy=parsed.value.busy;live.value.activity=Some(if parsed.value.busy{"busy"}else{"idle"}.into());
                            live.value.model=parsed.value.model.clone();live.value.effort=parsed.value.effort.clone();live.value.fast=parsed.value.fast;
                            live.value.usage=parsed.value.usage.clone();live.value.mode=parsed.value.mode.clone();
                            live.read_goal(&parsed);
                        }
                        // Keep the source page before filtering: a tool card can precede its form.
                        if live.generation.as_ref()!=Some(&generation){live.rollout.reset();live.generation=Some(generation.clone());}
                        if initial||live.standalone==Ok(true){live.wanted.extend(parsed.items.iter().map(|(_,item)|item.record.id.clone()));}
                        live.rollout.receive(&parsed.items.iter().map(|(_,item)|item.clone()).collect::<Vec<_>>(),true,false);
                        self.rebuild(chat);continue
                    }
                    // A live Pi's transcript change asks Pi for its state first; the page shows with that answer, not
                    // beside the state Pi had before the write (upstream helper/harnesses/pi/src/transcript.rs:59-121).
                    if key.harness=="pi"&&!initial&&self.pi.as_mut().is_some_and(|pi|pi.refresh_state(chat,now).unwrap_or(false)) {
                        live.held.push((generation.clone(),parsed.clone()));continue
                    }
                    let latest=key.harness=="claude"&&key.earlier.is_none();
                    Self::page(live,latest,&generation,&parsed);
                    if latest{let (agents,subagents)=self.claude_agents(chat);if let Some(live)=self.live.get_mut(&chat){live.value.agents=agents;live.value.subagents=subagents;}}
                    self.rebuild(chat);
                }
            }
        }
        for (key,reason) in unread {for chat in self.readers(&key){self.fail(chat,reason.clone());}}
        if let Some(summaries)=&mut self.summaries {
            if !history_allowed {summaries.close();}
            let keys:BTreeSet<_>=self.live.values().filter(|live|listed&&history_allowed&&!live.retired&&live.binding.terminal!=0&&matches!(live.value.key.as_str(),"claude"|"codex")).filter_map(transcript_key).collect();
            if history_allowed&&summaries.resume()? {
                // A summary that cannot be read (its file, a watch it cannot make) is that chat's to miss.
                for key in &keys {if let Err(error)=summaries.select(&api::ChatKeyTranscript{key:key.harness.clone(),path:key.path.clone(),session:key.session.clone(),earlier:None,child:api::ChatChild::Open},None){crate::hooks::noted(&SUMMARY,&format!("dispatch-helper: a chat summary was not read: {error}"));}}
            }
            summaries.retain(&keys);summaries.step(now)?;
        }

        let allowed=self.active("codex")&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"));
        let known=self.live.values().filter(|live|live.value.key=="codex"&&!live.retired).map(|live|live.binding.process.clone()).collect::<Vec<_>>();
        let discovered=self.codex.as_mut().map_or(Ok(None),|codex|codex.discover(allowed,&known,now))?;
        if let Some((discovered,ended))=discovered {
            self.forget("codex",&ended);
            for found in discovered {
                if !self.hosts(found.pane,&found.owner,&found.process){continue}
                let existing=self.live.iter().find_map(|(&chat,live)|(live.binding.terminal==found.pane&&live.binding.process==found.process).then_some(chat));
                if let Some(chat)=existing&&let Some(codex)=self.codex.as_mut() {
                    match codex.connected(chat,now) {Ok(true)=>continue,Ok(false)=>{},Err(error)=>{self.fail(chat,error.to_string());continue}}
                }
                let chat=match existing {Some(chat)=>chat,None=>{
                    self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;
                    u32::try_from(self.serial).map_err(|_|std::io::ErrorKind::InvalidData)?
                }};
                let mut value=self.live.get(&chat).map(|live|live.value.clone()).unwrap_or_else(||api::ChatValue{
                    harness:"Codex".into(),key:"codex".into(),owner:found.process.encoded(),
                    process:Some(api::ChatProcess{pid:found.process.pid,start:vec![found.process.seconds,found.process.microseconds],executable:found.process.executable.clone()}),..Default::default()});
                value.version=found.version.or(value.version);value.conversation=found.session;
                let failure=found.failure;
                let binding=crate::chat::Binding{chat,terminal:found.pane,process:found.process,
                    session:value.conversation.clone(),transcript:found.transcript,directory:found.directory};
                // Discovery remains observable while an agent's native endpoint is starting.
                // Bind retains its real error as attention; the next physical sample can retry.
                let _binding=self.bind(binding,value,now);
                if let Some(failure)=failure&&self.live[&chat].standalone==Ok(true) {
                    let error=crate::value::failure(&failure).unwrap_or_else(|error|error);let live=self.live.get_mut(&chat).unwrap();live.standalone=Err(failure);live.value.attention=Some(error.to_string());self.rebuild(chat);
                }
            }
            self.listed();
        }
        if let Some(native)=&self.native {
            for (connection,written) in native.borrow_mut().hooks.delivered(<api::commands::ChatOpen as api::Call>::PART) {
                if let Some(Some((client,call)))=self.answered.remove(&connection)
                    &&let Some(client)=self.clients.get_mut(&client) {
                        client.replies.push_back((call,Outcome::Ok(api::ChatSent{written,uncertain:!written,
                            reason:(!written).then(||"The native hook disconnected before its answer was delivered.".into())}.encoded())));
                    }
            }
        }
        let unidentified=self.codex.as_ref().map_or(Vec::new(),|codex|codex.unidentified());
        // A reported session holds while its chat stays unidentified (each pass confirms it again, as the report older
        // Codex versions leave on screen did); once identified, a later /new or /resume identifies from what shows then.
        self.reported.retain(|chat,_|unidentified.iter().any(|binding|binding.chat==*chat));
        for binding in unidentified {
            let allowed=!self.closing&&self.active("codex")&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"))
                &&self.live.get(&binding.chat).is_some_and(|live|!live.retired&&live.binding==binding);
            if let Some(session)=self.codex.as_mut().and_then(|codex|codex.take_reported(binding.chat)){self.reported.insert(binding.chat,session);}
            let reported=self.reported.get(&binding.chat).cloned();
            let selected=if allowed {reported.clone().or_else(||self.native.as_ref().and_then(|native|screen(&native.borrow(),&binding).ok()).and_then(|screen|codex::native::menu::status(&screen.text).map(|status|status.session)))}else{None};
            let selected=selected.filter(|session|self.owner(&binding,None).is_ok()&&self.codex.as_ref().unwrap().verify(&binding).is_ok()
                &&(reported.as_ref()==Some(session)||self.native.as_ref().and_then(|native|screen(&native.borrow(),&binding).ok()).is_some_and(|screen|codex::native::menu::status(&screen.text).is_some_and(|status|status.session==*session))));
            if let Err(error)=self.codex.as_mut().unwrap().confirm(&binding,selected,now){self.fail(binding.chat,error.to_string());}
        }
        let valid=self.sides.parents().into_iter().filter_map(|binding|self.live.get(&binding.chat).filter(|live|
            !live.retired&&live.value.key=="claude"&&live.binding.process==binding.process&&live.binding.session==binding.session
            &&live.binding.terminal==binding.terminal&&self.hooked.contains(&live.binding)&&self.owner(&live.binding,None).is_ok())
            .map(|live|(live.binding.clone(),live.value.clone()))).collect::<Vec<_>>();
        let allowed=!self.closing&&self.active("claude")
            &&crate::parts::permission::permits(&self.policy,api::permission_capability_names::AGENT_SIDE)
            &&["chat.open","chat.send"].iter().all(|name|crate::parts::permission::permits(&self.policy,crate::parts::permission::required(name)));
        let mut events=self.sides.step(&valid,self.claude_revision,allowed,now)?;
        if self.sides.refresh_needed(){let revision=self.claude.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.refresh()?;self.sides.refresh(revision);}
        events.extend(self.codex.as_mut().map_or(Ok(Vec::new()),|codex|codex.step(now))?);
        events.extend(self.pi.as_mut().map_or(Ok(Vec::new()),|pi|pi.step(now))?);
        self.deliver(events);
        let inputs=self.codex.as_mut().map_or(Vec::new(),|codex|codex.inputs());
        for input in inputs {
            // Typed now, a message would go to the menu that is open.
            let covered=if self.codex.as_ref().is_some_and(|codex|codex.typing(input.call))&&matches!(input.value,codex::native::menu::Input::Submit(_,false)|codex::native::menu::Input::Attached(..)){self.surface(input.chat)}else{None};
            if let Some(error)=covered{if let Some(codex)=&mut self.codex{codex.written(input.call,api::ChatSent{written:false,uncertain:false,reason:Some(error.to_string())});}continue}
            if let Err(error)=self.input(input.call,input.chat,input.value,Some(crate::parts::permission::required("chat.send")),now){if let Some(codex)=&mut self.codex{codex.written(input.call,api::ChatSent{written:false,uncertain:false,reason:Some(error.to_string())});}}}
        let mut events=Vec::new();let mut receipts=Vec::new();
        for (call,mut pending) in std::mem::take(&mut self.written) {
            if !pending.begun {
                let gone=self.ending.contains(&pending.chat)||self.live.get(&pending.chat).is_none_or(|live|live.retired);
                if !self.closing&&!gone&&!self.turn(&pending.binding,now){pending.moved=now;pending.wait=Some(now.saturating_add(AGAIN));self.written.insert(call,pending);continue}
                let started=if self.closing{Err(std::io::ErrorKind::BrokenPipe.into())}else{self.write(&mut pending,now)};
                let Err(error)=started else{pending.begun=true;self.written.insert(call,pending);continue};
                let result=api::ChatSent{written:false,uncertain:false,reason:Some(error.to_string())};
                if pending.control.is_some(){receipts.push((pending.call,result));}else{events.push(crate::chat::Event::Reply{call:pending.call,outcome:Outcome::Ok(sent(pending.command,result))});}
                continue
            }
            let (complete,ended,partial)=self.native.as_ref().map_or((false,true,false),|owner|{
                let native=owner.borrow();let pane=native.panes.get(&pending.pane);
                (pane.is_some_and(|p|p.written.get(&self.source).is_some_and(|token|*token>=pending.token)),
                 pane.is_none_or(|p|p.eof||p.ended.is_some()),pane.and_then(|p|p.remaining(self.source,pending.token)).map_or(pending.length>0,|left|left<pending.length))
            });
            let mut stuck=false;
            if !complete&&!ended&&!pending.rpc&&let Some(owner)=&self.native {
                let mut native=owner.borrow_mut();let pane=native.panes.get_mut(&pending.pane);
                let left=pane.as_ref().and_then(|pane|pane.ahead(self.source,pending.token)).unwrap_or(0);
                if left<pending.left{pending.left=left;pending.moved=now;}
                // Nothing taken for `STALL`: an input none of which went is taken back (it never comes late); one partly
                // taken stays, its result uncertain.
                stuck=now>=pending.moved.saturating_add(STALL);
                if stuck&&let Some(pane)=pane{pane.withdraw(self.source,pending.token,pending.length);}
            }
            if !complete&&!ended&&!stuck{self.written.insert(call,pending);continue}
            let mut reason=(!complete).then(||if stuck{"deadline: The terminal did not take the input.".to_owned()}else{pending.result.as_ref().and_then(|result|result.as_ref().err()).map_or_else(||"The terminal ended before input was confirmed.".to_owned(),|error|error.message.clone())});
            if complete&&(pending.settle>0||!pending.input.is_empty()) {
                pending.typed=true;
                if pending.wait.is_none(){pending.wait=Some(now.saturating_add(pending.settle));self.written.insert(call,pending);continue}
                if pending.wait.is_some_and(|at|now<at){self.written.insert(call,pending);continue}
            }
            if complete&&!pending.input.is_empty()&&let Some(until)=pending.drain {
                let unread=self.native.as_ref().and_then(|owner|owner.borrow().panes.get(&pending.pane).map(|pane|pane.unread().unwrap_or(0)>0)).unwrap_or(false);
                if (unread||!pending.settled)&&now<until {
                    match self.owner(&pending.binding,pending.owner.as_ref()) {
                        Ok(_)=>{pending.settled=!unread;pending.wait=Some(now.saturating_add(POLL));self.written.insert(call,pending);continue}
                        Err(error)=>{reason=Some(error.to_string());pending.input.clear();}
                    }
                }
                pending.drain=None;
            }
            if complete&&!pending.input.is_empty(){
                if let Some(owner)=&self.native&&let Some(pane)=owner.borrow_mut().panes.get_mut(&pending.pane){pane.leases=pane.leases.saturating_sub(1)}
                match self.write(&mut pending,now){Ok(())=>{self.written.insert(call,pending);continue},Err(error)=>reason=Some(error.to_string())}
            }else if let Some(owner)=&self.native&&let Some(pane)=owner.borrow_mut().panes.get_mut(&pending.pane){pane.leases=pane.leases.saturating_sub(1)}
            let result=api::ChatSent{written:reason.is_none(),uncertain:reason.is_some()&&(pending.typed||partial),reason};
            if pending.control.is_some(){receipts.push((pending.call,result));}else{
                events.push(crate::chat::Event::Reply{call:pending.call,outcome:Outcome::Ok(sent(pending.command,result))});
            }
        }
        for (call,result) in receipts {if !self.model_written(call,result.clone())&&let Some(codex)=&mut self.codex{codex.written(call,result);}}
        self.observe_agy();
        self.observe_grok();
        self.observe_claude();
        self.menus(now)?;
        for (id,(binding,revision)) in std::mem::take(&mut self.reads) {
            if !self.requests.contains_key(&id)&&!self.queues.as_ref().is_some_and(|q|q.owns(id)){continue}
            let failure=if self.closing {Some("closed: The chat is closing.")}
                else if !self.active("claude")||!crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open")){Some("permission_denied: This SSH feature is disabled")}
                else if self.live.get(&binding.chat).is_none_or(|live|live.retired){Some("unavailable: No verified harness is bound to this terminal")}
                else if self.live[&binding.chat].binding!=binding{Some("destination_changed: The agent conversation changed.")}
                else{None};
            let outcome=if let Some(error)=failure {Some(Outcome::Error(error.into()))}
                else if let Some((observed,current))=&refreshed&&*observed>=revision {
                    Some(if current.get(&binding.chat)==Some(&binding){Outcome::Ok(Vec::new())}else{Outcome::Error("unavailable: No verified harness is bound to this terminal".into())})
                }else{None};
            if let Some(outcome)=outcome{events.push(crate::chat::Event::Reply{call:id,outcome});}
            else{self.reads.insert(id,(binding,revision));}
        }
        self.deliver(events);
        // Completion releases the same input owner before a deferred Stop/answer is retried.
        self.release(now);
        self.turns_over();
        let allowed=!self.closing&&self.active("codex")&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"));
        for chat in self.live.iter().filter_map(|(&chat,live)|(live.value.key=="codex").then_some(chat)).collect::<Vec<_>>() {
            let live=&self.live[&chat];
            let shown=if allowed&&!live.retired {self.native.as_ref().and_then(|native|sample(&native.borrow(),&live.binding).ok())}else{None};
            let live=self.live.get_mut(&chat).unwrap();
            let read=shown.map(|screen|match &live.read {
                Some((seen,session,prompt,approval,surface)) if std::rc::Rc::ptr_eq(seen,&screen)&&*session==live.binding.session=>(prompt.clone(),*approval,*surface),
                _=>{
                    let prompt=live.binding.session.as_deref().and_then(|session|codex::native::menu::interaction(session,&codex::native::menu::Screen{text:screen.text.clone()}));
                    let read=(prompt,codex::native::menu::prompt(&screen.text).is_some_and(|prompt|prompt.approval),codex::native::menu::surface(&screen.text));
                    live.read=Some((screen,live.binding.session.clone(),read.0.clone(),read.1,read.2));read
                }
            });
            let live=&self.live[&chat];
            let prompt=read.as_ref().and_then(|(prompt,_,_)|prompt.clone());
            let approval=if allowed&&!live.retired&&live.standalone==Ok(true){read.as_ref().map(|(_,approval,_)|*approval)}else{Some(false)};
            if let Some(approval)=approval&&live.approval!=approval {
                let live=self.live.get_mut(&chat).unwrap();live.approval=approval;
                if approval {live.value.dialog=Some("approval".into());live.value.attention=Some(codex::APPROVAL.into());}
                else {if live.value.dialog.as_deref()==Some("approval"){live.value.dialog=None;}if live.value.attention.as_deref()==Some(codex::APPROVAL){live.value.attention=None;}}
                self.rebuild(chat);
            }
            // A Codex menu only the terminal can drive asks for attention while it covers the composer, unless a control
            // of this chat drives the TUI (0.1.9 harness.rs screen_state: a menu a typed command opened, /resume's picker
            // too, asks). Keep its input guard separate from the authoritative RPC attention.
            // Either backend's control: a ready Codex connection runs its commands itself (Codex 0.178's /status panel).
            let controlled=self.controls.contains_key(&chat)||self.codex.as_ref().is_some_and(|codex|codex.controlling(chat));
            let found=if controlled{None}else{read.as_ref().and_then(|(_,_,surface)|*surface)};
            let live=self.live.get_mut(&chat).unwrap();
            if live.surface.as_deref()!=found {live.surface=found.map(str::to_owned);self.rebuild(chat);}
            if self.live[&chat].prompt!=prompt {
                let live=self.live.get_mut(&chat).unwrap();if let Some(old)=live.prompt.take(){live.value.interactions.retain(|form|form.id!=old.id);}
                live.prompt=prompt;self.rebuild_questions(chat);
            }
        }
        if let Some(native)=&self.native {
            let allowed=!self.closing&&!self.clients.is_empty()&&!crate::drain::draining()&&crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open"));
            let mut grants=if allowed&&self.enabled("claude"){self.hooked.iter().filter(|binding|self.live.get(&binding.chat).is_some_and(|live|!live.retired&&live.binding==**binding)).map(|binding|crate::hooks::Grant{harness:"claude".into(),binding:binding.clone(),sources:vec![binding.process.clone()]}).collect::<Vec<_>>()}else{Vec::new()};
            if allowed&&self.enabled("agy"){
                grants.extend(self.live.values().filter(|live|!live.retired&&live.value.key=="agy"&&live.binding.session.is_some())
                    .map(|live|crate::hooks::Grant{harness:"agy".into(),binding:live.binding.clone(),sources:vec![live.binding.process.clone()]}));
            }
            if allowed&&self.enabled("codex"){grants.extend(self.owners());}
            let mut native=native.borrow_mut();grants.retain(|grant|native.panes.get(&grant.binding.terminal).is_some_and(|pane|!pane.eof&&pane.ended.is_none()));// What it cannot publish now (its record's directory, its identity) it publishes on a later pass; the
            // helper goes on without hooks meanwhile.
            if let Err(error)=native.hooks.publish(grants){crate::hooks::noted(&PUBLISH,&format!("dispatch-helper: agent hooks were not published: {error}"));}
        }
        self.queues_step(now)?;
        Ok(())
    }

    /// Replies stay with their native request owner; only values and records enter
    /// shared state. A caller must route the returned reply to its owning client.
    pub(crate) fn receive(&mut self, event: crate::chat::Event) -> Option<(u64, Outcome)> {
        let chat = match event {
            crate::chat::Event::Bound{binding,value}=>{self.bound(binding,value);return None}
            crate::chat::Event::Failed{chat,reason}=>{self.fail(chat,reason);return None}
            crate::chat::Event::Reply { call, outcome } => {
                self.pinned.remove(&call);
                if self.queues.as_ref().is_some_and(|q|q.owns(call)) {
                    let state=self.live.values().map(|live|(&live.binding,&live.value)).collect::<Vec<_>>();
                    match self.queues.as_mut().unwrap().reply(call,&outcome,&state,self.now){Ok(true)=>return None,Ok(false)=>{},Err(error)=>{self.queue_failure.get_or_insert(error);return None}}

                }
                return Some((call, outcome))
            },
            crate::chat::Event::ActivityEnded { chat } => { self.clear_activity(chat); return None }
            crate::chat::Event::Value { chat, mut value } => {
                if value.key == "codex" { value.agents = self.running_agents(chat); }
                if let Some(live)=self.live.get_mut(&chat)&&!live.retired {
                    live.wanted.extend(value.interactions.iter().filter_map(|form|form.record.clone()));live.value=value;
                    // The state asked after a transcript change has come: its held pages now show (upstream transcript.rs:92-117).
                    for (generation,parsed) in std::mem::take(&mut live.held){Self::page(live,false,&generation,&parsed);}
                }
                if let Some(live)=self.live.get(&chat)&&let Some(queues)=&mut self.queues{queues.observe(&live.binding,Some(live.value.busy));}
                self.rebuild_questions(chat);
                chat
            }
            crate::chat::Event::Records { chat, items, historical, earlier, reset } => {
                if let Some(live) = self.live.get_mut(&chat) {
                    if reset { live.merge.reset(); }
                    live.merge.receive(&items, historical, earlier);
                    if !historical&&!items.is_empty()&&let Some(queues)=&mut self.queues{queues.observe(&live.binding,None);}
                }
                chat
            }
        };
        self.rebuild(chat);
        None
    }

    /// A fresh Claude names its model only on screen (its banner; its effort there or in its footer) until its first
    /// reply's transcript line does: the chat takes them from the screen meanwhile, so its picker names the model from
    /// the start instead of the agent (0.1.9 harness.rs screen_state).
    fn observe_claude(&mut self) {
        let chats=self.live.iter().filter_map(|(&chat,live)|(!live.retired&&live.value.key=="claude"&&!live.named&&live.chosen.is_none()).then_some(chat)).collect::<Vec<_>>();
        for chat in chats {
            let live=self.live.get_mut(&chat).unwrap();
            let Some(screen)=self.native.as_ref().and_then(|native|sample(&native.borrow(),&live.binding).ok()) else {continue};
            if live.startup.0.as_ref().is_some_and(|seen|std::rc::Rc::ptr_eq(seen,&screen)){continue}
            let found=claude::menu::startup(&screen.text);
            live.startup.0=Some(screen);
            let Some(found)=found.filter(|found|live.startup.1.as_ref()!=Some(found)) else {continue};
            live.value.model=Some(found.model.clone());live.value.effort=found.effort.clone();
            live.startup.1=Some(found);
            self.rebuild(chat);
        }
    }

    /// agy's background shells: its transcript's running tasks, as many of them as its footer counts and those its
    /// panel lists first (`agy::running`).
    fn agy_shells(live:&Live)->Vec<api::ChatBackgroundShell> {
        let tasks=&live.agy_tasks;agy::running(&tasks.known,&tasks.clocks,tasks.count,&tasks.rows)
    }

    fn agy_agents(live:&Live)->Vec<String> {
        live.agy_agents.1.clone().unwrap_or_else(||live.agy_agents.0.iter().map(|agent|agent.kind.clone()).collect())
    }

    /// A transcript page's records and the state it names, applied to its chat.
    fn page(live:&mut Live,shells:bool,generation:&String,parsed:&crate::chat::Parsed) {
        if live.value.key=="agy" {
            // agy can append a rewind without truncating the file. The latest
            // projection supersedes the old suffix, even in the same generation.
            live.merge.reset();
            // agy's own name for the conversation; until it has one, the conversation's first message, which a page that
            // does not reach the file's start does not have.
            if let Some(title)=live.agy_title.clone().or_else(||parsed.value.title.clone()) {live.value.title=Some(title);}
            if live.value.model.is_none(){live.value.model=parsed.value.model.clone();}
            live.agy_tasks.known=parsed.value.shells.clone();live.agy_tasks.clocks=parsed.clocks.clone();
            live.value.shells=Self::agy_shells(live);
            live.agy_agents.0=parsed.agents.clone();
            live.value.agents=Self::agy_agents(live);
            live.generation=Some(generation.clone());
            live.merge.receive(&parsed.items.iter().map(|(_,item)|item.clone()).collect::<Vec<_>>(),true,false);
            return
        }
        if live.value.key=="grok"{grok_backend::page(live,generation,parsed);return}
        live.configured=parsed.configuration.clone();
        if let Some((stamp,model,effort))=&live.chosen&&stamp==&live.configured {
            live.value.model=Some(model.clone());live.value.effort=effort.clone();
        }else{live.chosen=None;live.value.model=parsed.value.model.clone();live.value.effort=parsed.value.effort.clone();}
        live.named=parsed.value.model.is_some();
        if !live.named&&live.chosen.is_none()&&let Some(startup)=&live.startup.1 {live.value.model=Some(startup.model.clone());live.value.effort=startup.effort.clone();}
        if shells{
            live.value.shells=parsed.value.shells.clone();
            live.launched=parsed.agents.clone();
            if let Some(started)=live.started_ms{live.value.shells.retain(|shell|shell.started_ms.is_none_or(|ms|ms>=started));}
        }
        live.value.usage=parsed.value.usage.clone();
        live.value.title=live.value.title.take().or(parsed.value.title.clone());live.value.version=live.value.version.take().or(parsed.value.version.clone());
        if live.generation.as_ref()!=Some(generation){live.merge.reset();live.generation=Some(generation.clone());}
        live.merge.receive(&parsed.items.iter().map(|(_,item)|item.clone()).collect::<Vec<_>>(),true,false);
    }

    pub(super) fn queue_descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.queues.as_ref().map_or(Vec::new(),super::queue::Queues::descriptors)}
    pub(super) fn queue_deadline(&self,now:u64)->Option<u64>{self.queues.as_ref().and_then(|q|q.deadline(now)).into_iter().chain(self.leftover.values().map(|(_,since)|since.saturating_add(LEFT))).min()}
    /// Queued messages cut off between their paste and their Return (the helper typing them was killed): uncertain in the
    /// queue, and plainly unsent while the idle agent's prompt holds exactly that text. Seen so for `LEFT`, such a one goes
    /// on by itself; its next send finds the text there and only submits it. Any other uncertain message is the user's.
    fn leftovers(&mut self,now:u64)->std::io::Result<()> {
        // `unknown`: the queue is being read or written, as with every message added: neither held nor not.
        let (mut found,mut unknown)=(BTreeMap::new(),BTreeSet::new());
        for (&chat,live) in &self.live {
            if self.closing||live.retired||live.value.busy||live.value.dialog.is_some()||!matches!(live.value.key.as_str(),"claude"|"agy"|"grok")||self.controls.contains_key(&chat){continue}
            let Some(queues)=&self.queues else{continue};
            if queues.moving(&live.binding){unknown.insert(chat);continue}
            let Some((id,text))=queues.uncertain(&live.binding)else{continue};
            let Some(screen)=self.native.as_ref().and_then(|native|sample(&native.borrow(),&live.binding).ok())else{continue};
            let held=if live.value.key=="claude" {
                claude::menu::drafted(&claude::menu::Screen{text:screen.text.clone(),cursor:screen.cursor,faint_tail:screen.faint_tail},false,live.value.title.as_deref())
            }else if live.value.key=="grok"{
                grok::screen::composer(&codex::native::menu::Screen{text:screen.text.clone()}).filter(|shown|!shown.cut).map(|shown|shown.text)
            }else{agy::screen::composer(&codex::native::menu::Screen{text:screen.text.clone()}).map(|shown|shown.text)};
            let words=|text:&str|text.split_whitespace().collect::<String>();
            let typed=match live.value.key.as_str(){"claude"=>fence(text),"grok"=>grok::literal(text),_=>text.to_owned()};
            // Claude puts a message it was stopped on back into its prompt: the transcript's newest one with this text was
            // submitted, whatever the prompt shows.
            let said=live.merge.records().iter().rev().find(|item|item.record.kind==api::ChatKind::USER).is_some_and(|item|words(&item.record.text)==words(&typed)||words(&item.record.text)==words(text));
            if !said&&held.is_some_and(|held|!held.is_empty()&&words(&held)==words(&typed)){found.insert(chat,id.to_owned());}
        }
        self.leftover.retain(|chat,(id,_)|unknown.contains(chat)||found.get(chat)==Some(id));
        for (chat,id) in found {
            let since=self.leftover.entry(chat).or_insert((id.clone(),now)).1;
            if now>=since.saturating_add(LEFT){
                self.leftover.remove(&chat);
                let binding=self.live[&chat].binding.clone();self.queues.as_mut().unwrap().unsent(&binding,id)?;
            }
        }Ok(())
    }
    pub(super) fn queue_release(&mut self,client:u64,now:u64)->std::io::Result<bool>{
        if self.queues.as_ref().is_none_or(|q|q.released(client)){return Ok(true)}
        self.queues_step(now)?;
        Ok(self.queues.as_ref().unwrap().released(client))
    }
    pub(super) fn queue_left(&mut self,client:u64){if let Some(q)=&mut self.queues&&let Err(error)=q.left(client){self.queue_failure.get_or_insert(error);}}
    fn queues_step(&mut self,now:u64)->std::io::Result<()> {
        let walking=self.controls.keys().copied().chain(self.written.values().map(|write|write.chat))
            .chain(self.queued.iter().filter_map(|(&chat,commands)|(!commands.is_empty()).then_some(chat))).collect();
        self.leftovers(now)?;
        if let Some(queues)=&mut self.queues{queues.walking(&walking);queues.retire(|chat|self.live.contains_key(&chat));queues.step(now)?;}self.queue_events(now)
    }
    fn queue_events(&mut self,now:u64)->std::io::Result<()> {
        for event in self.queues.as_mut().map_or(Vec::new(),super::queue::Queues::events) {
            match event {
                super::queue::Event::Queue(chat,queue)=>{if let Some(live)=self.live.get_mut(&chat){live.value.queue=queue;}self.rebuild(chat);},
                super::queue::Event::Reply(client,call,outcome)=>{self.clients.entry(client).or_default().replies.push_back((call,outcome));},
                super::queue::Event::Check(key,binding)=>{
                    self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;let id=self.serial;
                    self.queues.as_mut().unwrap().check(id,key,binding.clone());
                    let result=if self.live.get(&binding.chat).is_none_or(|live|live.retired||live.binding!=binding)||self.owner(&binding,None).is_err(){Err(std::io::Error::from(std::io::ErrorKind::NotFound))}
                    else if matches!(self.live[&binding.chat].value.key.as_str(),"agy"|"grok"){self.receive(crate::chat::Event::Reply{call:id,outcome:Outcome::Ok(Vec::new())});Ok(())}
                    else if self.live[&binding.chat].value.key=="claude" {self.claude.as_mut().ok_or_else(||std::io::Error::from(std::io::ErrorKind::NotConnected)).and_then(|claude|claude.refresh()).map(|revision|{self.reads.insert(id,(binding.clone(),revision));})}
                    else {self.pi.as_mut().ok_or_else(||std::io::Error::from(std::io::ErrorKind::NotConnected)).and_then(|pi|pi.call(id,&api::command::Chat::Get(api::ChatRef{chat:binding.chat}),now).and_then(|accepted|if accepted{Ok(())}else{Err(std::io::ErrorKind::NotConnected.into())}))};
                    if let Err(error)=result{self.receive(crate::chat::Event::Reply{call:id,outcome:Outcome::Error(error.to_string())});}
                },
                super::queue::Event::Send(key,binding,item,client,claimed)=>{
                    self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;let id=self.serial;
                    self.queues.as_mut().unwrap().send(id,key,client,claimed.then_some(item.id.clone()));
                    // Claude Code's text is fenced before the path lines (the walk pastes it as it is); a command has no paths.
                    let key=self.live.get(&binding.chat).map_or("",|live|live.value.key.as_str());
                    let typed=if !item.command&&key=="claude"{fence(&item.text)}else if !item.command&&key=="grok"{grok::literal(&item.text)}else{item.text.clone()};
                    let text=if item.attachments.is_empty(){typed}else{let paths=item.attachments.iter().map(|a|a.path.as_str()).collect::<Vec<_>>().join("\n");if item.text.trim().is_empty(){paths}else{format!("{typed}\n\n{paths}")}};
                    let result=(||{
                        if self.live.get(&binding.chat).is_none_or(|live|live.retired||live.binding!=binding){return Err(std::io::ErrorKind::NotFound.into())}
                        self.owner(&binding,None)?;
                        if matches!(self.live[&binding.chat].value.key.as_str(),"claude"|"agy"|"grok"){self.navigate(id,binding.chat,claude::menu::Goal::Send{text,mode:item.mode,command:item.command},now)}
                        else if let Some(pi)=&mut self.pi{if pi.call(id,&api::command::Chat::Send(api::ChatSendParams{chat:binding.chat,text,mode:item.mode,attachments:Vec::new()}),now)?{Ok(())}else{Err(std::io::ErrorKind::NotConnected.into())}}
                        else{Err(std::io::ErrorKind::NotConnected.into())}
                    })();
                    if let Err(error)=result{self.receive(crate::chat::Event::Reply{call:id,outcome:Outcome::Error(error.to_string())});}
                },
            }
        }Ok(())
    }

    pub(super) fn queued(&mut self,connection:u64) {self.answered.entry(connection).or_insert(None);}

    /// The chats `client` has open now. A question waiting stays through an unwatch or a client's end (a client reopening
    /// its chat closes the old listing first): it goes to its terminal only at its time (`step`), as 0.1.9's.
    pub(super) fn watch(&mut self,client:u64,watching:BTreeSet<u32>)->std::io::Result<()> {
        let previous=self.clients.get(&client).ok_or(std::io::ErrorKind::NotConnected)?.watching.clone();
        if let Some(queues)=&mut self.queues{for chat in watching.difference(&previous){if let Some(live)=self.live.get(chat).filter(|live|live.value.key!="codex"){queues.open(&live.binding)?;}}}
        self.clients.get_mut(&client).unwrap().watching=watching;
        Ok(())
    }

    /// Whether a client has `chat` open.
    fn shown(&self,chat:u32)->bool {self.clients.values().any(|client|client.watching.contains(&chat))}

    /// At a waiting question's time (019 interactions.rs:434-456): those past it, and with them those no client shows, go
    /// to their terminals.
    fn expire_questions(&mut self,now:u64)->std::io::Result<()> {
        self.expires.retain(|connection,_|self.questions.contains_key(connection));
        if !self.expires.values().any(|until|*until<=now) {return Ok(())}
        let connections=self.questions.iter().filter_map(|(&connection,&(chat,_))|
            (self.expires.get(&connection).is_some_and(|until|*until<=now)||!self.shown(chat)).then_some(connection)).collect();
        self.fallback(&connections)
    }

    fn fallback(&mut self,connections:&BTreeSet<u64>)->std::io::Result<()> {
        for &connection in connections {
            if let Some((chat,_))=self.questions.remove(&connection) {
                let native=self.native.as_ref().ok_or(std::io::ErrorKind::NotConnected)?;
                match native.borrow_mut().hooks.reply(connection,Outcome::Ok(api::ChatIngested{answers:None}.encoded())) {
                    Ok(())=>{self.answered.insert(connection,None);},
                    Err(error) if error.kind()==std::io::ErrorKind::NotFound=>{},
                    Err(error)=>return Err(error),
                }
                self.rebuild_questions(chat);
            }
        }
        Ok(())
    }

    /// The calls whose message is partly typed: a paste written or on its way, its Return still to come. Only these go on
    /// while the helper closes.
    fn finishing(&self)->BTreeSet<u64> {
        let typing=|call:u64|self.written.values().any(|pending|pending.call==call&&pending.begun);
        self.controls.values().filter(|control|matches!(control.state.menu,Menu::Input(claude::menu::Goal::Send{..}))&&(control.state.typed||typing(control.call))).map(|control|control.call)
            .chain(self.written.values().filter(|pending|pending.control.is_none()&&pending.begun&&!pending.input.is_empty()).map(|pending|pending.call)).collect()
    }
    /// Whether `call` still goes on in a closing helper. A direct input's last write has nothing left to take from
    /// `finishing`: it goes too.
    fn finishes(&self,call:u64)->bool {self.finish.is_some_and(|until|self.now<until)&&(self.finishing().contains(&call)||!self.written.values().any(|pending|pending.call==call)&&!self.controls.values().any(|control|control.call==call))}

    /// A message is partly typed and still has time to be finished: its terminal must not go yet.
    pub(crate) fn typing(&self)->bool {self.finish.is_none_or(|until|self.now<until)&&!self.finishing().is_empty()}

    pub(super) fn retire(&mut self)->std::io::Result<()> {
        self.closing=true;self.finish.get_or_insert(self.now.saturating_add(FINISH));
        let kept=if self.finish.is_some_and(|until|self.now<until){self.finishing()}else{BTreeSet::new()};
        if let Some(queues)=&mut self.queues{queues.close()?;}for pending in self.written.values_mut().filter(|pending|!kept.contains(&pending.call)){pending.settle=0;pending.drain=None;pending.wait=None;}let cancelled=self.cancel(None);let closed=self.preparation.as_mut().map_or(Ok(()),super::attachments::Preparation::close);if let Some(reader)=&mut self.subagents{reader.close()}let sealed=self.usages.values_mut().try_for_each(|usage|usage.worker.close());cancelled?;closed?;sealed?;if let Some(history)=&mut self.history{history.close();}if let Some(summaries)=&mut self.summaries{summaries.close();}
        let connections=self.questions.keys().copied().collect();
        self.fallback(&connections)
    }
    pub(super) fn delivered(&self)->bool {self.questions.is_empty()&&self.answered.is_empty()&&self.preparing.is_empty()&&self.controls.is_empty()&&self.written.is_empty()}

    pub(super) fn reduce(&mut self,owner:u64,call:u64,removed:&[String],phase:crate::parts::Reduction,now:u64)->std::io::Result<bool> {
        use crate::parts::{permission,Reduction as Phase};
        let withdrawn=|method|removed.iter().any(|capability|capability==permission::required(method));
        if self.reductions.get(&owner).is_none_or(|(id,_)|*id!=call) {
            let interactions=withdrawn("chat.send")||withdrawn("chat.open");
            let connections=if interactions {self.questions.keys().chain(self.answered.keys()).copied().collect()}else{BTreeSet::new()};
            let calls=self.requests.iter().filter_map(|(&id,(_,_,capability))|removed.iter().any(|removed|removed==capability).then_some(id)).collect();
            self.reductions.insert(owner,(call,Reduction{connections,calls}));
        }
        let cap_withdrawn=|cap:&str|removed.iter().any(|name|name==cap);
        let side_withdrawn=withdrawn("chat.open")||withdrawn("chat.send")||cap_withdrawn(api::permission_capability_names::AGENT_SIDE);
        if side_withdrawn{
            self.sides.close()?;
            if let Some(codex)=&mut self.codex{codex.close_sides()?;}
        }
        if withdrawn("chat.open")||withdrawn("chat.send")||cap_withdrawn(api::permission_capability_names::AGENT_QUEUE){if let Some(queues)=&mut self.queues{queues.revoke()?;}}
        let connections=self.reductions[&owner].1.connections.clone();
        self.fallback(&connections)?;
        self.step(now)?;
        if connections.iter().any(|id|self.questions.contains_key(id)||self.answered.contains_key(id))
            ||self.reductions[&owner].1.calls.iter().any(|id|self.requests.contains_key(id)){return Ok(false)}
        if side_withdrawn&&(!self.sides.finished()||!self.codex.as_mut().map_or(Ok(true),|codex|codex.sides_finished())?){return Ok(false)}
        if matches!(phase,Phase::Release)&&withdrawn("chat.open")&&let Some(agy)=&mut self.agy {
            if !agy.close()?{return Ok(false)}
        }
        if matches!(phase,Phase::Release)&&withdrawn("chat.open")&&let Some(grok)=&mut self.grok {
            if !grok.close()?{return Ok(false)}
        }
        if matches!(phase,Phase::Release)&&withdrawn("chat.open")&&let Some(claude)=&mut self.claude {
            claude.close();if !claude.finished()?{return Ok(false)}
        }
        if matches!(phase,Phase::Release)&&withdrawn("chat.open")&&let Some(history)=&mut self.history {
            history.close();if !history.finish()?{return Ok(false)}
        }
        if matches!(phase,Phase::Release)&&withdrawn("chat.open")&&let Some(summaries)=&mut self.summaries {
            summaries.close();if !summaries.finish()?{return Ok(false)}
        }
        if matches!(phase,Phase::Release)&&(withdrawn("chat.open")||cap_withdrawn(api::permission_capability_names::AGENT_PI)) {
            let pi_processes:Vec<_>=self.live.values().filter(|live|live.value.key=="pi").map(|live|live.binding.process.clone()).collect();
            if !pi_processes.is_empty(){
                self.forget("pi",&pi_processes);
                if let Some(pi)=&mut self.pi{let failed=pi.forget(&pi_processes);self.deliver(failed);}
                self.listed();
            }
            if let Some(pi)=&mut self.pi && !pi.pause()?{return Ok(false)}
        }
        if matches!(phase,Phase::Release)&&withdrawn("chat.open")
            &&let Some(codex)=&mut self.codex {
                codex.pause()?;
                if !codex.finished()?{return Ok(false)}
                let events=codex.end()?;
                for event in events {let _terminal=self.receive(event);}
            }
        Ok(true)
    }

    fn rebuild_questions(&mut self,chat:u32) {
        if let Some(live)=self.live.get_mut(&chat) {
            let owned=self.interactions.entry(chat).or_default();
            live.value.interactions.retain(|interaction|!owned.contains(&interaction.id));
            owned.clear();
            if let Some(prompt)=&live.prompt{live.value.interactions.retain(|form|form.id!=prompt.id);live.value.interactions.push(prompt.clone());}
            for (_,interaction) in self.questions.values().filter(|(id,_)|*id==chat) {
                owned.insert(interaction.id.clone());live.value.interactions.push(interaction.clone());
            }
        }
        self.rebuild(chat);
    }

    pub(super) fn disconnect(&mut self,connection:u64) {
        if let Some((chat,_))=self.questions.remove(&connection) {self.rebuild_questions(chat);}
        if let Some(Some((client,call)))=self.answered.remove(&connection)
            &&let Some(client)=self.clients.get_mut(&client) {
                client.replies.push_back((call,Outcome::Ok(api::ChatSent{written:false,uncertain:true,reason:Some("The native hook disconnected.".into())}.encoded())));
            }
    }

    pub(super) fn ingest(&mut self,connection:u64,pane:u16,source:&api::SshProcess,owner:&api::SshProcess,
        capability:&[u8],params:api::ChatIngestParams,now:u64)->std::io::Result<Option<Outcome>> {
        use std::{io,path::PathBuf,os::unix::ffi::OsStringExt};
        let valid=params.capability.len()==capability.len()&&params.capability.iter().zip(capability).fold(0u8,|difference,(a,b)|difference|(a^b))==0;
        if !valid||params.source!=*source||!self.enabled(&params.harness)
            ||!crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.open")) {return Err(io::ErrorKind::PermissionDenied.into())}
        if params.conversation.as_ref().is_some_and(|session|!hooks::uuid(session)) {return Err(io::ErrorKind::InvalidInput.into())}
        if let api::ChatHook::Limits(limits)=&params.event {return self.status_line(params.conversation.clone(),params.directory.clone(),limits.windows.clone()).map(Some)}
        let mut owners=Vec::new();let mut bindings=Vec::new();
        if params.harness=="codex"{for grant in self.owners().into_iter().filter(|grant|grant.binding.terminal==pane&&grant.binding.session==params.conversation){
            if self.live[&grant.binding.chat].standalone==Ok(true){
                self.codex.as_ref().ok_or(io::ErrorKind::NotConnected)?.verify(&grant.binding)?;
                self.owner(&grant.binding,None)?;
            }
            owners.extend(grant.sources.into_iter().map(|owner|(owner,grant.binding.process.clone())));bindings.push(grant.binding);
        }}
        let args=crate::value::map(vec![("source",crate::value::bytes(&source.encoded())),("owner",crate::value::bytes(&owner.encoded())),
            ("agent",params.agent.as_ref().map_or_else(crate::value::null,|p|crate::value::bytes(&p.encoded()))),("harness",crate::value::text(&params.harness))]).encoded();
        let process=self.tape.call(&format!("chat/hook/{connection}"),"agent",args,
            ||hooks::process(source,owner,&params.harness,params.agent.as_ref(),&owners).map(|p|p.encoded()))?;
        let process=api::SshProcess::decode(&process).ok_or(io::ErrorKind::InvalidData)?;
        if params.harness=="agy" {
            if !matches!(&params.event,api::ChatHook::Observed(event) if matches!(event.kind,api::ChatHookKind::SessionStart|api::ChatHookKind::UserPromptSubmit|api::ChatHookKind::Stop)){
                return Err(io::ErrorKind::InvalidInput.into())
            }
            let live=self.live.values().find(|live|!live.retired&&live.value.key=="agy"&&live.binding.terminal==pane&&live.binding.process==process&&live.binding.session==params.conversation).ok_or(io::ErrorKind::NotFound)?;
            bindings.push(live.binding.clone());
        }
        let chat=if let Some((&id,_))=self.live.iter().find(|(_,live)|live.binding.process==process&&live.binding.session==params.conversation){id}
            else{self.serial=self.serial.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;u32::try_from(self.serial).map_err(|_|io::ErrorKind::InvalidData)?};
        let mut value=self.live.get(&chat).map(|live|live.value.clone()).unwrap_or_else(||api::ChatValue {
            harness:match params.harness.as_str(){"claude"=>"Claude Code","codex"=>"Codex",_=>""}.into(),key:params.harness.clone(),
            owner:process.encoded(),conversation:params.conversation.clone(),process:Some(api::ChatProcess{pid:process.pid,
                start:vec![process.seconds,process.microseconds],executable:process.executable.clone()}),..Default::default()});
        // A Claude session discovery lists keeps discovery's binding: it is its lease's grant, and the hook's own spelling
        // of its folder or transcript re-keying it would end the lease and close this hook (publish).
        let listed=self.hooked.iter().find(|binding|binding.chat==chat&&binding.process==process&&binding.session==params.conversation).cloned();
        let binding=if let Some(binding)=bindings.into_iter().find(|binding|binding.process==process).or(listed){binding}else{
            let path=|bytes:Vec<u8>|->io::Result<PathBuf>{let path=PathBuf::from(std::ffi::OsString::from_vec(bytes));
                if !path.is_absolute()||path.as_os_str().as_encoded_bytes().contains(&0){Err(io::ErrorKind::InvalidInput.into())}else{Ok(path)}};
            let directory=path(params.directory.ok_or(io::ErrorKind::InvalidInput)?)?;
            let transcript=params.transcript.map(path).transpose()?;
            crate::chat::Binding{chat,terminal:pane,process,session:params.conversation,transcript,directory}
        };
        match params.event {
            api::ChatHook::Question(mut question)=>{
                if !crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.send")){return Err(io::ErrorKind::PermissionDenied.into())}
                question.interaction.id=format!("hook/{connection}/{}",question.interaction.id);
                // One a client shows waits for its answer until its time; one whose chat no client has open goes to its terminal
                // at once, as 0.1.9's (claude interactions.rs:388-390, "Claude chat is closed").
                if self.shown(chat) {
                    self.expires.insert(connection,now.saturating_add(if question.interaction.approval{45_000}else{180_000}));
                    self.questions.insert(connection,(chat,question.interaction));
                }
            }
            api::ChatHook::Observed(event)=>{
                use api::ChatHookKind as K;
                match event.kind {
                    K::SessionStart|K::SessionEnd=>{self.agents.remove(&chat);if value.key!="claude"{value.busy=false;value.activity=None;}}
                    K::UserPromptSubmit|K::PreToolUse=>{value.busy=true;value.activity=event.activity;}
                    K::Stop|K::Interrupt=>{value.busy=false;value.activity=None;}
                    K::PreCompact=>value.compacting=true,K::PostCompact=>value.compacting=false,
                    K::SubagentStart=>{if let (Some(id),Some(kind))=(event.agent_id,event.agent_type){
                        let agents=self.agents.entry(chat).or_default();
                        if let Some(agent)=agents.iter_mut().find(|agent|agent.0==id){agent.1=kind}else{agents.push((id,kind));}
                    }},
                    K::SubagentStop=>{if let Some(id)=event.agent_id&&let Some(agents)=self.agents.get_mut(&chat){agents.retain(|agent|agent.0!=id);}},
                    K::PostToolUse|K::PermissionRequest=>{},K::Unknown(..)=>return Err(io::ErrorKind::InvalidInput.into()),
                }
            }
            api::ChatHook::Limits(_)|api::ChatHook::Unknown(..)=>return Err(io::ErrorKind::InvalidInput.into()),
        }
        if value.key=="claude"{(value.agents,value.subagents)=self.claude_agents(chat);}else{value.agents=self.running_agents(chat);}
        let _connected=self.bind(binding,value,now);
        self.listed=true;self.rebuild_questions(chat);
        if self.questions.contains_key(&connection){Ok(None)}else{
            self.answered.insert(connection,None);
            Ok(Some(Outcome::Ok(api::ChatIngested{answers:None}.encoded())))
        }
    }

    /// The chat's records or value changed: it is built again before its states are next read (`flush`), once however
    /// many changes a pass brings (a stream's deltas).
    fn rebuild(&mut self, chat: u32) { self.dirty.insert(chat); }

    /// Builds every chat that changed since the last flush: what Chat reads before it tells a client anything.
    pub(super) fn flush(&mut self) {
        for chat in std::mem::take(&mut self.dirty) { self.build(chat); }
    }

    fn build(&mut self, chat: u32) {
        let Some(live) = self.live.get_mut(&chat) else { return };
        if live.value.key!="codex"&&let Some(queues)=&self.queues{live.value.queue=queues.snapshot(&live.binding);}
        live.value.transcript=live.binding.transcript.as_ref().map(|path|path.as_os_str().as_encoded_bytes().to_vec());
        let (items, digests): (Vec<_>, Vec<_>) = shown_records(live).into_iter().unzip();
        // An earlier record that changed after it froze: the sender starts over (its blocks never change).
        let reset = live.frozen.len() > items.len() || live.frozen.iter().zip(&digests).any(|(held, digest)| held != digest);
        if reset {
            live.sender = Default::default();
            live.frozen.clear();
        }
        let from = live.frozen.len();
        let to = from + (from..items.len()).take_while(|&i| items[i].record.completed ||
            items[i+1..].iter().any(|later| later.record.turn != items[i].record.turn)).count();
        live.frozen.extend_from_slice(&digests[from..to]);
        let shown = live.attention().filter(|_| live.value.attention.is_none())
            .map(|attention| api::ChatValue { attention: Some(attention.into()), ..live.value.clone() });
        let changed = live.sender.set(&items[from..to], &items[to..], shown.as_ref().unwrap_or(&live.value));
        let (preview, time) = last(&items);
        live.row = (preview, time, reply_ms(&items));
        if reset || !changed.is_empty() {
            self.stamps += 1;
            live.stamp = self.stamps;
        }
    }

    /// A number that changes whenever the value `key` names may have: for a chat's states, its sender's last change
    /// and whether it is retired; for the list, its contents. None: no number tells (read it again).
    pub(super) fn stamp(&self, key: &api::ChatKey) -> Option<u64> {
        let chat = match key {
            api::ChatKey::List => return Some(self.listing().0),
            api::ChatKey::Chat(k) => k.chat, api::ChatKey::Open(k) => k.chat, api::ChatKey::Block(k) => k.chat,
            api::ChatKey::Output(k) => k.chat, api::ChatKey::Diff(k) => k.chat,
            _ => return None,
        };
        Some(self.live.get(&chat).map_or(0, |live| 1 + 2 * live.stamp + u64::from(live.retired)))
    }

    /// Each chat's terminal that needs the user, and why (the list's rows that name both).
    pub(super) fn needs(&self) -> BTreeMap<u16, String> {
        self.live.values().filter(|live| !live.retired && live.binding.terminal != 0)
            .filter_map(|live| Some((live.binding.terminal, live.attention()?.to_owned()))).collect()
    }

    /// The chat list encoded, with a number that changes when the list or its chats' start times do.
    pub(super) fn listing(&self) -> (u64, std::rc::Rc<Vec<u8>>) {
        let (list, starts) = (self.list(), self.starts());
        let mut kept = self.listing.borrow_mut();
        if let Some((version, held, told, bytes)) = kept.as_ref() && *held == list && *told == starts { return (*version, bytes.clone()) }
        let version = kept.as_ref().map_or(1, |(version, ..)| version + 1);
        let bytes = std::rc::Rc::new(list.encoded());
        *kept = Some((version, list, starts, bytes.clone()));
        (version, bytes)
    }

    /// Each 019 chat.list calls overview and waits for its result (dispatch/list.rs:126-157).
    /// A retained summary is not the answer to a new open: refresh before Chat::changed can publish it.
    pub(super) fn list_open(&mut self)->std::io::Result<()> {
        let keys=self.live.values().filter(|live|!live.retired&&live.binding.terminal!=0&&matches!(live.value.key.as_str(),"claude"|"codex"))
            .filter_map(transcript_key).collect::<Vec<_>>();
        if let Some(summaries)=&mut self.summaries&&summaries.resume()? {
            for key in keys {if let Err(error)=summaries.select(&api::ChatKeyTranscript{key:key.harness,path:key.path,session:key.session,earlier:None,child:api::ChatChild::Listing},None){crate::hooks::noted(&SUMMARY,&format!("dispatch-helper: a chat summary was not read: {error}"));}}
        }
        Ok(())
    }

    /// The first list waits for its summaries, just as 019 chat.list answers after its harness reads.
    pub(super) fn list_ready(&self)->bool {
        self.listed&&self.live.values().filter(|live|!live.retired&&live.binding.terminal!=0).all(|live| {
            let Some(key)=transcript_key(live)else{return true};
            let manager=if matches!(live.value.key.as_str(),"pi"|"agy"|"grok"){self.history.as_ref()}else{self.summaries.as_ref()};
            manager.is_none_or(|manager|manager.ready(&key))
        })
    }
    pub(super) fn starts(&self)->BTreeMap<u32,Option<i64>> {
        self.live.iter().filter_map(|(&chat,live)|Some((chat,self.summaries.as_ref()?.row(&transcript_key(live)?)?.started_ms))).collect()
    }
    pub(super) fn list(&self) -> api::ChatList {
        use std::os::unix::ffi::OsStrExt;
        let mut chats=self.live.iter().filter(|(_,live)|!live.retired&&live.binding.terminal!=0).map(|(&chat,live)| {
            let key=transcript_key(live);
            let summary=key.as_ref().and_then(|key|self.summaries.as_ref()?.row(key));
            let (preview,time_ms,reply)=match summary {Some(row)=>(row.preview.clone(),row.time_ms,row.reply_ms),None=>live.row.clone()};
            let manager=if matches!(live.value.key.as_str(),"pi"|"agy"|"grok"){self.history.as_ref()}else{self.summaries.as_ref()};
            let history_error=key.as_ref().and_then(|key|manager?.error(key)).or_else(||(live.value.key=="claude"&&live.binding.transcript.is_none()).then(||"transcript: Claude has no transcript path".into()));
            api::ChatRow {
                chat,terminal:Some(live.binding.terminal),harness:live.value.harness.clone(),
                title:live.value.title.clone().or_else(||summary.and_then(|row|row.title.clone())),cwd:Some(live.binding.directory.as_os_str().as_bytes().to_vec()),
                busy:live.value.busy,attention:live.attention().map(str::to_owned),preview,time_ms,activity:live.value.activity.clone(),
                waiting:live.value.interactions.iter().any(|interaction|interaction.approval||interaction.blocking),reply_ms:reply,
                state_error:live.value.setup.clone(),history_error,
            }
        }).collect::<Vec<_>>();
        chats.sort_by_key(|row|row.terminal);
        api::ChatList{chats}
    }

}

/// The newest page a live chat reads of its transcript, if it reads one.
fn transcript_key(live: &Live) -> Option<super::transcript::Key> {
    use std::os::unix::ffi::OsStrExt;
    if live.retired || !["claude","pi","codex","agy","grok"].contains(&live.value.key.as_str()) { return None }
    Some(super::transcript::Key{harness:live.value.key.clone(),path:live.binding.transcript.as_ref()?.as_os_str().as_bytes().to_vec(),
        session:live.binding.session.clone()?,earlier:None,leaf:(live.value.key=="pi").then(||live.value.leaf.clone())})
}

/// Where a Codex rollout has each record, by its turn and id, and each turn's first start and last end, which its App
/// Server names in its own way (a review ends inside its turn).
#[derive(Default)]
struct Places{records:BTreeMap<(Option<String>,String),usize>,starts:BTreeMap<Option<String>,usize>,ends:BTreeMap<Option<String>,usize>}
fn place(record:&api::ChatRecord)->(Option<String>,String){(record.turn.clone(),record.id.clone())}
impl Places {
    fn new(rollout:&[std::rc::Rc<chat::Item>])->Self {
        let mut places=Self::default();
        for (at,item) in rollout.iter().enumerate() {
            places.records.entry(place(&item.record)).or_insert(at);
            match item.record.kind.0 {0=>{places.starts.entry(item.record.turn.clone()).or_insert(at);},1=>{places.ends.insert(item.record.turn.clone(),at);},_=>{}}
        }
        places
    }
    fn of(&self,record:&api::ChatRecord)->Option<usize> {
        self.records.get(&place(record)).or_else(||match record.kind.0 {0=>self.starts.get(&record.turn),1=>self.ends.get(&record.turn),_=>None}).copied()
    }
}
fn compaction(record:&api::ChatRecord)->bool{record.kind==api::ChatKind(6)&&record.text==codex::records::COMPACTED}

/// The records a chat shows, shared with its merge, each with its digest: a Codex native channel's rollout with the
/// records only the transcript has (it omits reasoning and the tool card/answer named by its forms), else the
/// transcript's. The rollout's part is merged again only when the rollout or the forms it keeps changed.
/// The rollout orders them. A record of the App Server's it does not have (its page starts inside a long turn, whose
/// prompt is above it, or the record was not written yet) goes before the next one it has, else last; the first ones of
/// the turn the page starts in, above the page.
fn shown_records(live: &mut Live) -> Vec<(std::rc::Rc<chat::Item>, messages::sha256::Hash)> {
    #[cfg(test)]
    SHOWN.with(|count| count.set(count.get() + 1));
    if live.value.key=="codex"&&!live.rollout.turns().is_empty() {
        let key=(live.rollout.generation(),live.wanted.len());
        if live.base.as_ref().is_none_or(|(made,..)|*made!=key) {
            let mut records=live.rollout.shared().into_iter().map(|(item,_)|item).collect::<Vec<_>>();
            let places=Places::new(&records);
            records.retain(|item|!matches!(item.record.kind.0,0|1|2|3|5)||live.wanted.contains(&item.record.id));
            let mut base=crate::chat::Chat::default();base.receive_shared(&records,true,false);
            live.base=Some((key,base,places));
        }
        let (_,base,places)=live.base.as_ref().expect("made above");
        let mut turn=live.merge.shared().into_iter().map(|(item,_)|item).collect::<Vec<_>>();
        // Both say that the conversation was compacted, under identities of their own: a turn's are paired from its
        // newest, and the rollout's shows.
        let mut compacted=BTreeMap::<Option<String>,usize>::new();
        for (item,_) in base.shared(){if compaction(&item.record){*compacted.entry(item.record.turn.clone()).or_default()+=1;}}
        for at in (0..turn.len()).rev(){
            if compaction(&turn[at].record)&&let Some(left)=compacted.get_mut(&turn[at].record.turn)&&*left>0{*left-=1;turn.remove(at);}
        }
        let (mut order,mut next)=(BTreeMap::new(),(usize::MAX,0));
        for item in turn.iter().rev(){
            let at=places.of(&item.record);
            if let Some(at)=at{next=(at,0);}
            order.insert(place(&item.record),at.map_or(next,|at|(at,1)));
        }
        let first=live.rollout.first().map(|item|item.record.turn.clone());
        if next.0!=usize::MAX{
            for item in turn.iter().take_while(|item|places.of(&item.record).is_none()&&Some(&item.record.turn)==first.as_ref()){order.insert(place(&item.record),(0,0));}
        }
        let mut merged=base.clone();
        merged.receive_shared(&turn,false,false);
        let mut shown=merged.shared();
        // Stable: records that go before the same one keep the App Server's order.
        shown.sort_by_cached_key(|(item,_)|order.get(&place(&item.record)).copied().or_else(||places.of(&item.record).map(|at|(at,1))).unwrap_or((usize::MAX,0)));
        shown
    }else{live.merge.shared()}
}

#[cfg(test)]
thread_local! {
    /// How many times a chat's shown records were made on this thread.
    pub(super) static SHOWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A chat list row's preview: the newest agent message, shortened (`preview`); and the newest record's time
/// (upstream helper/core dispatch/list.rs `last`).
pub(super) fn last<I: std::borrow::Borrow<chat::Item>>(items: &[I]) -> (Option<String>, Option<i64>) {
    let preview = items.iter().map(I::borrow).rev()
        .find(|item| super::answers(&item.record))
        .map(|item| super::preview(&super::said(&item.record)));
    (preview, items.iter().map(I::borrow).rev().find_map(|item| item.record.time_ms))
}

/// When the agent last answered (019 chat.list `reply_ms`): the newest non-empty assistant text's time, or the newest
/// turn end's when that is later (an interrupt); None when neither is known. What a client compares with its seen marker.
pub(super) fn reply_ms<I: std::borrow::Borrow<chat::Item>>(items: &[I]) -> Option<i64> {
    let said = items.iter().map(I::borrow).rev()
        .find(|item| super::answers(&item.record))
        .and_then(|item| item.record.time_ms);
    let ended = items.iter().map(I::borrow).rev().find(|item| item.record.kind == api::ChatKind::TURN_ENDED).and_then(|item| item.record.time_ms);
    said.max(ended)
}

/// Every attachment as a file, for the text fallback's path lines (`attachments::fallback` leaves images out).
fn as_files(attachments:&[api::ChatAttachment])->Vec<api::ChatAttachment> {
    attachments.iter().map(|attachment|api::ChatAttachment{image:false,..attachment.clone()}).collect()
}

pub(super) fn fence(text:&str)->String {
    if !matches!(text.trim_start().chars().next(),Some('/'|'!')){return text.into()}
    let longest=['`','~'].map(|c|text.split(|v|v!=c).map(str::len).max().unwrap_or(0));
    let index=usize::from(longest[0]>longest[1]);let mark=['`','~'][index].to_string().repeat(3.max(longest[index]+1));
    format!("{mark}\n{text}{}{mark}",if text.ends_with('\n'){""}else{"\n"})
}

enum Menu {Pi{text:String,command:super::pi::screen::Command},Reading{reading:codex::native::menu::Reading,session:Option<String>},Catalog(Option<String>),Select(api::ChatModelParams),Input(claude::menu::Goal),Card{form:api::ChatInteraction,reply:api::ChatReply},Choice{form:api::ChatInteraction,choice:Option<u32>,turn:Option<String>,entered:bool}}
impl Menu {
    fn goal(&self)->claude::menu::Goal {
        use claude::menu::Goal;
        match self {
            Menu::Catalog(None)=>Goal::Models,
            Menu::Catalog(Some(model))=>Goal::Efforts{model:model.clone()},
            Menu::Select(params)=>Goal::Select{model:params.model.clone(),effort:params.effort.clone()},
            Menu::Input(goal)=>goal.clone(),
            Menu::Card{..}|Menu::Choice{..}|Menu::Reading{..}|Menu::Pi{..}=>unreachable!(),
        }
    }
}
pub(super) struct Navigation {agy:agy::screen::Walk,grok:grok::screen::Walk,menu:Menu,walk:claude::menu::Walk,submitted:bool,typed:bool,identifying:bool}
fn selected(text:&str)->Vec<String> {
    claude::menu::read(text).map(|view|vec![view.selected,view.effort.unwrap_or_default()])
        .or_else(||claude::menu::confirmation(text).map(|view|vec![view.selected])).unwrap_or_default()
}
impl Backend {
    pub(super) fn catalog_open(&mut self,key:&api::ChatKeyCatalog,now:u64)->std::io::Result<()> {
        if self.sides.contains(key.chat){return Err(std::io::Error::new(std::io::ErrorKind::Unsupported,"A Claude side has no terminal model menu."))}
        let live=self.live.get(&key.chat).filter(|live|!live.retired).ok_or(std::io::ErrorKind::NotFound)?;
        if !matches!(live.value.key.as_str(),"claude"|"agy"|"grok") {let standalone=*live.standalone.as_ref().map_err(|bytes|crate::value::failure(bytes).unwrap_or_else(|error|error))?;return self.codex.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.catalog_open(live.binding.clone(),live.value.clone(),standalone,now)}
        if self.closing||!self.active(&live.value.key)||!crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.models")){return Err(std::io::ErrorKind::PermissionDenied.into())}
        if self.controls.contains_key(&key.chat){return Err(std::io::ErrorKind::WouldBlock.into())}
        let binding=live.binding.clone();self.serial=self.serial.checked_add(1).ok_or(std::io::ErrorKind::InvalidData)?;
        let walk=std::mem::take(&mut self.live.get_mut(&key.chat).unwrap().walk);
        self.controls.insert(key.chat,Control::new(self.serial,binding,Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Catalog(key.model.clone()),walk,submitted:false,typed:false,identifying:false},now));
        self.catalogs.remove(&(key.chat,key.model.clone()));Ok(())
    }
    pub(super) fn catalog(&self,key:&api::ChatKeyCatalog)->Option<api::ChatCatalog> {
        if self.live.get(&key.chat).is_some_and(|live|matches!(live.value.key.as_str(),"claude"|"agy"|"grok")) {return self.catalogs.get(&(key.chat,key.model.clone())).cloned()}
        self.codex.as_ref()?.catalog(key.chat,key.model.as_deref())
    }
    fn model(&mut self,call:u64,params:&api::ChatModelParams,now:u64)->std::io::Result<()> {
        let live=self.live.get(&params.chat).filter(|live|!live.retired&&matches!(live.value.key.as_str(),"claude"|"agy"|"grok")).ok_or(std::io::ErrorKind::NotFound)?;
        if self.controls.contains_key(&params.chat){return Err(std::io::ErrorKind::WouldBlock.into())}
        let binding=live.binding.clone();let walk=std::mem::take(&mut self.live.get_mut(&params.chat).unwrap().walk);
        self.controls.insert(params.chat,Control::new(call,binding,Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Select(params.clone()),walk,submitted:false,typed:false,identifying:false},now));Ok(())
    }
    fn reading(&mut self,call:u64,chat:u32,reading:codex::native::menu::Reading,now:u64)->std::io::Result<()> {
        let live=self.live.get(&chat).filter(|live|!live.retired&&live.value.key=="codex"&&live.standalone.is_ok()).ok_or(std::io::ErrorKind::NotConnected)?;
        if self.closing||!self.active("codex")||!crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.send")){return Err(std::io::ErrorKind::PermissionDenied.into())}
        if self.controls.contains_key(&chat)||self.written.values().any(|pending|pending.chat==chat){return Err(std::io::ErrorKind::WouldBlock.into())}
        self.owner(&live.binding,None)?;
        if live.standalone==Ok(true){self.codex.as_ref().ok_or(std::io::ErrorKind::NotConnected)?.verify(&live.binding)?;}
        let binding=live.binding.clone();let session=binding.session.clone();
        // A TUI with no private server holds the parent's rollout beside the fork's: until /status shows where it is,
        // it stays the session it was bound to (0.1.9 harness.rs identify(): the confirmed session selects the rollout).
        if live.standalone==Ok(true)&&reading.replacement()&&binding.transcript.is_some()&&let Some(session)=session.clone()&&let Some(codex)=self.codex.as_mut(){codex.select(&binding.process,Some((session,true)));}
        self.controls.insert(chat,Control::new(call,binding,Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Reading{reading,session},walk:Default::default(),submitted:false,typed:false,identifying:false},now));Ok(())
    }
    fn navigate(&mut self,call:u64,chat:u32,goal:claude::menu::Goal,now:u64)->std::io::Result<()> {
        let live=self.live.get(&chat).filter(|live|!live.retired&&matches!(live.value.key.as_str(),"claude"|"agy"|"grok")).ok_or(std::io::ErrorKind::NotFound)?;
        if self.closing||!self.active(&live.value.key)||!crate::parts::permission::permits(&self.policy,crate::parts::permission::required("chat.send")){return Err(std::io::ErrorKind::PermissionDenied.into())}
        if self.controls.contains_key(&chat)||self.written.values().any(|pending|pending.chat==chat){return Err(std::io::ErrorKind::WouldBlock.into())}
        let binding=live.binding.clone();let walk=std::mem::take(&mut self.live.get_mut(&chat).unwrap().walk);
        self.controls.insert(chat,Control::new(call,binding,Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Input(goal),walk,submitted:false,typed:false,identifying:false},now));Ok(())
    }
    fn choose(&mut self,call:u64,params:&api::ChatAnswerParams,now:u64)->std::io::Result<()> {
        use std::io;
        let live=self.live.get(&params.chat).filter(|live|!live.retired&&matches!(live.value.key.as_str(),"codex"|"agy"|"grok")).ok_or(io::ErrorKind::NotFound)?;
        if self.controls.contains_key(&params.chat)||self.written.values().any(|pending|pending.chat==params.chat){return Err(io::ErrorKind::WouldBlock.into())}
        let form=live.prompt.as_ref().filter(|form|form.id==params.interaction).ok_or(io::ErrorKind::NotFound)?.clone();
        let [answer]=params.answers.as_slice()else{return Err(io::ErrorKind::InvalidInput.into())};
        if answer.question!="prompt"{return Err(io::ErrorKind::InvalidInput.into())}
        if live.value.key=="grok" {
            self.controls.insert(params.chat,Control::new(call,live.binding.clone(),Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Card{form,reply:answer.reply.clone()},walk:Default::default(),submitted:false,typed:false,identifying:false},now));return Ok(())
        }
        let choice=match &answer.reply {api::ChatReply::Options(value)=>{let [index]=value.indices.as_slice()else{return Err(io::ErrorKind::InvalidInput.into())};if usize::from(*index)>=form.questions[0].options.len(){return Err(io::ErrorKind::InvalidInput.into())}Some(u32::from(*index))},api::ChatReply::Skip=>None,_=>return Err(io::ErrorKind::InvalidInput.into())};
        let turn=live.merge.records().last().and_then(|item|item.record.turn.clone()).or_else(||live.rollout.records().last().and_then(|item|item.record.turn.clone()));
        self.controls.insert(params.chat,Control::new(call,live.binding.clone(),Navigation{agy:Default::default(),grok:Default::default(),menu:Menu::Choice{form,choice,turn,entered:false},walk:Default::default(),submitted:false,typed:false,identifying:false},now));Ok(())
    }
    fn model_answer(&mut self,call:u64,params:&api::ChatAnswerParams,now:u64)->std::io::Result<()> {
        let control=self.controls.get_mut(&params.chat).filter(|control|control.asked).ok_or(std::io::ErrorKind::NotFound)?;
        if let Menu::Reading{reading,..}=&mut control.state.menu {
            if !control.forms.contains(&params.interaction){return Err(std::io::Error::other("question: The command changed."))}
            let answers=params.answers.iter().map(|answer|match &answer.reply{api::ChatReply::Text(value)=>Ok((answer.question.clone(),codex::native::menu::Answer::Text(value.text.clone()))),api::ChatReply::Options(value)=>Ok((answer.question.clone(),codex::native::menu::Answer::Options(value.indices.iter().map(|n|usize::from(*n)).collect()))),_=>Err(std::io::ErrorKind::InvalidInput)}).collect::<Result<Vec<_>,_>>()?;
            reading.answer(&answers)?;control.waiting=false;control.asked=false;control.screen=None;control.next=now;control.at=now;control.answers.push(call);return Ok(())
        }
        if params.interaction!=format!("menu:{}",control.binding.session.as_deref().unwrap_or_default()){return Err(std::io::Error::other("question: Claude's confirmation changed."))}
        let answers=params.answers.iter().map(|answer|Ok((answer.question.clone(),match &answer.reply {
            api::ChatReply::Text(text)=>codex::native::menu::Answer::Text(text.text.clone()),
            api::ChatReply::Options(options)=>codex::native::menu::Answer::Options(options.indices.iter().map(|n|usize::from(*n)).collect()),
            api::ChatReply::Skip=>codex::native::menu::Answer::Options(vec![1]),
            _=>return Err(std::io::ErrorKind::InvalidInput),
        }))).collect::<Result<Vec<_>,_>>()?;
        let keys=control.state.walk.answer(answers)?;control.keys(keys,now,selected);control.waiting=false;control.asked=false;control.screen=None;control.next=now;control.answers.push(call);Ok(())
    }
    fn model_finished(&mut self,chat:u32,control:Control<Navigation>,result:Result<codex::native::menu::Menu,api::Outcome>) {
        let success=result.is_ok();
        let outcome=match &control.state.menu {
            Menu::Reading{reading,session}=>Some(match result {
                Ok(menu)=>{
                    // 0.1.9 harness.rs menu(): the session the replacing command's /status shows is the TUI's from now.
                    if reading.replaces()&&self.live.get(&chat).is_some_and(|live|live.standalone==Ok(true)&&live.binding.process==control.binding.process)
                        &&let Some(status)=reading.reported().cloned().or_else(||control.screen.as_deref().and_then(codex::native::menu::status)).filter(|status|Some(&status.session)!=session.as_ref()) {
                        let codex=self.codex.as_mut().unwrap();codex.select(&control.binding.process,Some((status.session,false)));
                        if let Ok((session,transcript))=codex.current(&control.binding) {
                            let live=&self.live[&chat];let mut value=live.value.clone();value.conversation=session.clone();
                            let binding=crate::chat::Binding{session,transcript,..live.binding.clone()};let _binding=self.bind(binding,value,self.now);
                        }
                    }
                    if let Some(live)=self.live.get_mut(&chat){if let Some(fast)=menu.fast{live.value.fast=fast;}if reading.clears(){live.clear_goal();}if let Some(status)=reading.reported().cloned().or_else(||control.screen.as_deref().and_then(codex::native::menu::status)).filter(|status|live.binding.session.as_deref().is_none_or(|session|session==status.session)){live.value.title=status.name;live.value.mode=status.mode;}}
                    if let Some(status)=reading.reported()
                        &&self.codex.as_ref().is_some_and(|codex|codex.unidentified().iter().any(|binding|binding.chat==chat)){self.reported.insert(chat,status.session.clone());}
                    let outcome=match menu.result{Some((title,text))=>api::ChatOutcome::Result(api::ChatOutcomeResult{title,text,rejected:false}),None=>api::ChatOutcome::Sent(api::ChatSent{written:true,uncertain:false,reason:None})};let mut bytes=Vec::new();outcome.write(&mut bytes);api::Outcome::Ok(bytes)
                },Err(outcome)=>{
                    // Typed and unconfirmed: where the TUI is now is not known.
                    if reading.replacement()&&control.state.typed&&let Some(codex)=self.codex.as_mut(){codex.select(&control.binding.process,None);}
                    outcome
                },
            }),
            Menu::Catalog(model)=>{
                let catalog=match result {
                    Ok(menu)=>api::ChatCatalog{models:if model.is_none(){menu.choices.iter().cloned().map(|choice|api::ChatModel{choice,efforts:Vec::new(),default:None}).collect()}else{Vec::new()},
                        default:menu.default,current:menu.current.or_else(||self.live.get(&chat).and_then(|live|if model.is_none(){live.value.model.clone()}else{live.value.effort.clone()})),
                        efforts:if model.is_some(){menu.choices}else{Vec::new()},error:None},
                    Err(outcome)=>api::ChatCatalog{error:Some(match outcome{api::Outcome::Error(error)=>error,_=>"The agent's native menu did not complete.".into()}),..Default::default()},
                };self.catalogs.insert((chat,model.clone()),catalog);None
            }
            Menu::Select(params)=>{
                let outcome=match result {
                    Ok(menu)=>{
                        if !control.state.walk.cancelled&&let Some(live)=self.live.get_mut(&chat)&&live.value.key=="claude"{
                            let model=menu.current.unwrap_or_else(||params.model.clone());
                            live.chosen=Some((live.configured.clone(),model.clone(),params.effort.clone()));
                            live.value.model=Some(model);live.value.model_label=Some(params.model.clone());live.value.effort=params.effort.clone();
                        }
                        api::Outcome::Ok(api::ChatSent{written:true,uncertain:false,reason:None}.encoded())
                    },Err(outcome)=>outcome,
                };
                Some(outcome)
            }
            Menu::Card{..}|Menu::Choice{..}=>Some(match result {Ok(_)=>api::Outcome::Ok(api::ChatSent{written:true,uncertain:false,reason:None}.encoded()),Err(api::Outcome::Error(reason)) if control.state.typed=>api::Outcome::Ok(api::ChatSent{written:false,uncertain:true,reason:Some(reason)}.encoded()),Err(outcome)=>outcome}),
            Menu::Pi{..}=>{
                let result=match result {
                    Ok(menu)=>Ok(match menu.result{Some((title,text))=>api::ChatOutcome::Result(api::ChatOutcomeResult{title,text,rejected:false}),None=>api::ChatOutcome::Sent(api::ChatSent{written:true,uncertain:false,reason:None})}),
                    Err(api::Outcome::Error(reason)) if control.state.typed&&!reason.starts_with("attention:")=>Ok(api::ChatOutcome::Sent(api::ChatSent{written:false,uncertain:true,reason:Some(reason)})),
                    Err(outcome)=>Err(outcome),
                };
                Some(match result{Ok(outcome)=>{let mut bytes=Vec::new();outcome.write(&mut bytes);api::Outcome::Ok(bytes)},Err(outcome)=>outcome})
            }
            Menu::Input(goal)=>{
                // A command whose report was read from the screen (Claude's `/usage`) answers with it.
                let report=result.as_ref().ok().and_then(|menu|menu.result.clone()).filter(|_|!self.queues.as_ref().is_some_and(|q|q.native(control.call)));
                let outcome=match result {
                    Ok(_)=>api::Outcome::Ok(api::ChatSent{written:true,uncertain:false,reason:None}.encoded()),
                    Err(api::Outcome::Error(reason)) if control.state.typed=>api::Outcome::Ok(api::ChatSent{written:false,uncertain:true,reason:Some(reason)}.encoded()),
                    Err(outcome)=>outcome,
                };
                Some(match outcome {
                    api::Outcome::Ok(_) if let Some((title,text))=report=>{let mut encoded=Vec::new();api::ChatOutcome::Result(api::ChatOutcomeResult{title,text,rejected:false}).write(&mut encoded);api::Outcome::Ok(encoded)},
                    api::Outcome::Ok(bytes) if matches!(goal,claude::menu::Goal::Send{command:true,..})&&!self.queues.as_ref().is_some_and(|q|q.native(control.call))=>{let mut encoded=Vec::new();api::ChatOutcome::Sent(api::ChatSent::decode(&bytes).expect("native input receipt")).write(&mut encoded);api::Outcome::Ok(encoded)},
                    outcome=>outcome,
                })
            }
        };
        if let Some(outcome)=outcome{self.deliver(vec![crate::chat::Event::Reply{call:control.call,outcome}]);}
        if let Some(live)=self.live.get_mut(&chat){control.clear(&mut live.value);}
        let answer=api::ChatSent{written:success,uncertain:false,reason:(!success).then(||"The agent's model selection did not complete.".into())};
        for event in control.answered(&answer){if let Some((id,outcome))=self.receive(event)&&let Some((client,call,_))=self.requests.remove(&id)&&let Some(client)=self.clients.get_mut(&client){client.replies.push_back((call,outcome));}}
        if let Some(live)=self.live.get_mut(&chat)&&!live.retired&&live.value.key=="claude"&&live.binding==control.binding{live.walk=control.state.walk;}
        self.rebuild(chat);
    }
    fn model_written(&mut self,call:u64,mut result:api::ChatSent)->bool {
        let Some(chat)=self.controls.iter().find_map(|(&chat,control)|(control.call==call).then_some(chat))else{return false};
        let control=self.controls.get_mut(&chat).unwrap();
        if matches!(control.state.menu,Menu::Reading{..}|Menu::Pi{..}){
            control.state.typed|=result.written;result.uncertain|=!result.written&&control.state.typed;
            if result.written{control.waiting=false;}
            else{let control=self.controls.remove(&chat).unwrap();let mut bytes=Vec::new();api::ChatOutcome::Sent(result).write(&mut bytes);self.model_finished(chat,control,Err(api::Outcome::Ok(bytes)));}return true
        }
        if matches!(control.state.menu,Menu::Input(_)|Menu::Card{..}|Menu::Choice{..}) {result.uncertain|=!result.written&&control.state.typed;control.state.typed|=result.written;}
        if result.written&&!(control.state.submitted&&control.keys.is_empty()) {control.waiting=false;}
        else {let control=self.controls.remove(&chat).unwrap();self.model_finished(chat,control,if result.written{Ok(Default::default())}else{Err(api::Outcome::Ok(result.encoded()))});}
        true
    }
    fn menus(&mut self,now:u64)->std::io::Result<()> {
        use codex::native::menu::Step;
        for (chat,mut control) in std::mem::take(&mut self.controls) {
                let capability=crate::parts::permission::required(match &control.state.menu{Menu::Catalog(_)=>"chat.models",Menu::Select(_)|Menu::Input(_)|Menu::Card{..}|Menu::Choice{..}|Menu::Reading{..}|Menu::Pi{..}=>"chat.send"});
            let is_agy=self.live.get(&chat).is_some_and(|live|live.value.key=="agy");let is_grok=self.live.get(&chat).is_some_and(|live|live.value.key=="grok");
            // A walk started before agy's first conversation goes on in it once discovery names it: the same chat
            // (`discover_agy`; `write` checks the process and its lock before each key).
            if is_agy&&control.binding.session.is_none()&&let Some(live)=self.live.get(&chat)&&!live.retired&&live.binding.session.is_some()
                &&live.binding.process==control.binding.process&&live.binding.terminal==control.binding.terminal{control.binding=live.binding.clone();}
            let pi=matches!(control.state.menu,Menu::Pi{..});let choice=matches!(control.state.menu,Menu::Choice{..});let reading=matches!(control.state.menu,Menu::Reading{..});
            if reading&&let Some(live)=self.live.get(&chat)&&let Menu::Reading{reading,..}=&control.state.menu&&reading.replaces()&&live.binding.process==control.binding.process&&live.binding.terminal==control.binding.terminal{control.binding=live.binding.clone();}
            let finishing=self.closing&&self.finishes(control.call)||self.closing&&control.state.typed&&self.finish.is_some_and(|until|now<until)&&matches!(control.state.menu,Menu::Input(claude::menu::Goal::Send{..}));
            let valid=(!self.closing||finishing)&&self.active(if is_agy{"agy"}else if is_grok{"grok"}else if pi{"pi"}else if choice||reading{"codex"}else{"claude"})&&crate::parts::permission::permits(&self.policy,capability)
                &&self.live.get(&chat).is_some_and(|live|!live.retired&&live.binding==control.binding)&&(!pi||self.enabled("pi")&&self.pi.as_ref().is_some_and(|pi|pi.owned(chat)));
            let input=matches!(control.state.menu,Menu::Input(_)|Menu::Card{..}|Menu::Choice{..}|Menu::Reading{..}|Menu::Pi{..});
            if input&&!valid&&self.written.values().any(|pending|pending.call==control.call){self.controls.insert(chat,control);continue}
            let identified=finishing||is_agy||is_grok||pi||choice||reading||self.hooked.iter().any(|binding|binding.process==control.binding.process&&binding.session==control.binding.session&&binding.terminal==control.binding.terminal)
                &&self.live.get(&chat).and_then(|live|live.value.activity.as_deref()).is_some_and(|status|status!="unknown");
            if valid&&!identified&&control.steps<64 {
                if !control.state.identifying {if let Some(claude)=&mut self.claude{claude.refresh()?;}control.state.identifying=true;}
                control.wait(now);control.next=control.at.saturating_add(1000);
                self.controls.insert(chat,control);continue
            }
            if control.state.identifying&&identified {control.state.identifying=false;control.next=now;control.at=now;}
            // Its turn comes before it reads the prompt: what it decides on stays as it is until it has typed.
            if valid&&!control.waiting&&!self.turn(&control.binding,now) {
                control.at=now;control.next=now.saturating_add(AGAIN);
                self.controls.insert(chat,control);continue
            }
            let selection=|text:&str|if input||is_agy||is_grok{vec![text.to_owned()]}else{selected(text)};
            let progress=self.native.as_ref().ok_or_else(||std::io::Error::from(std::io::ErrorKind::NotConnected)).and_then(|native|control.progress(&native.borrow(),valid,false,now,selection));
            let step=match progress {
                Ok(Progress::Wait)=>{self.controls.insert(chat,control);continue},
                Ok(Progress::Input(input))=>{
                    // A planned key is applied on the following reactor pass. A
                    // changed selection needs a new decision before that write.
                    if let Menu::Card{form,..}|Menu::Choice{form,..}=&control.state.menu && (is_agy||is_grok) {
                        if self.live[&chat].prompt.as_ref()!=Some(form) {
                            self.model_finished(chat,control,Err(api::Outcome::Error("question: The native prompt changed.".into())));
                            continue
                        }
                        if self.live[&chat].read.as_ref().map(|(screen,..)|screen.text.as_str())!=control.screen.as_deref() {
                            control.waiting=false;
                            control.state.submitted=false;
                            self.controls.insert(chat,control);
                            continue
                        }
                    }
                    match self.input(control.call,chat,input,Some(capability),now){Ok(())=>{self.controls.insert(chat,control);},Err(error)=>self.model_finished(chat,control,Err(api::Outcome::Error(error.to_string())))}continue
                },
                Ok(Progress::Screen(screen))=>{
                    if is_grok {
                        let shown=codex::native::menu::Screen{text:screen.text};
                        let live=&self.live[&chat];
                        control.state.grok.facts=grok_backend::facts(live);
                        match &control.state.menu {
                            Menu::Card{form,reply} if live.prompt.as_ref()==Some(form)=>control.state.grok.answer(form,reply,&shown,screen.settled),
                            Menu::Card{..}=>Step::Fail(std::io::Error::other("question: The native prompt changed.")),
                            // Nothing is typed until the screen proves it shows this conversation; what it typed itself stays its own.
                            _ if !control.state.typed&&!live.grok.proven(&shown,control.binding.session.as_deref())=>if screen.settled{Step::Fail(grok::screen::unproven())}else{Step::Wait},
                            _=>control.state.grok.next(&control.state.menu.goal(),&shown,screen.settled),
                        }
                    } else if is_agy {
                        let shown=codex::native::menu::Screen{text:screen.text};
                        match &control.state.menu {
                            Menu::Catalog(_)|Menu::Select(_)|Menu::Input(_)=>control.state.agy.next(&control.state.menu.goal(),&shown,screen.settled),
                            Menu::Choice{form,choice,..} if self.live[&chat].prompt.as_ref()==Some(form)=>control.state.agy.choose(form,*choice,&shown,screen.settled),
                            _=>Step::Fail(std::io::Error::other("question: The native prompt changed.")),
                        }
                    } else if let Menu::Pi{text,command}=&mut control.state.menu {command.step(text,&screen,screen.settled)}
                    else if let Menu::Reading{reading,session}=&mut control.state.menu {
                        reading.step(&codex::native::menu::Binding{session:session.clone().unwrap_or_default()},&codex::native::menu::Screen{text:screen.text},self.live.get(&chat).and_then(|live|live.value.goal.as_ref()),None)
                    }else if let Menu::Choice{form,choice,turn,entered}=&mut control.state.menu {
                        let step=codex::native::menu::choose(control.binding.session.as_deref().unwrap_or_default(),form,*choice,&codex::native::menu::Screen{text:screen.text});
                        if matches!(&step,Step::Keys(keys) if keys.iter().any(|key|matches!(key,codex::native::menu::Input::Key(term::Key::Enter|term::Key::Escape)))){*entered=true;}
                        if matches!(step,Step::Done(_)) {
                            if !*entered{Step::Fail(std::io::Error::other("question: The native prompt changed."))}
                            else {let starts=choice.is_some()&&(form.questions[0].header=="Select a review preset"||(*choice==Some(0)&&form.questions[0].header.contains("Implement this plan?")));
                                let live=&self.live[&chat];let current=live.merge.records().last().and_then(|item|item.record.turn.clone()).or_else(||live.rollout.records().last().and_then(|item|item.record.turn.clone()));
                                if starts&&*turn==current{Step::Wait}else{step}}
                        }else{step}
                    }else{
                    control.state.walk.settled=Some(screen.settled);
                    let name=self.live.get(&chat).and_then(|live|live.value.title.as_deref());
                    let goal=control.state.menu.goal();
                    control.state.walk.next(control.binding.session.as_deref().unwrap_or_default(),self.live.get(&chat).and_then(|live|live.value.activity.as_deref()).unwrap_or("unknown"),name,&goal,&claude::menu::Screen{text:screen.text,cursor:screen.cursor,faint_tail:screen.faint_tail})
                    }
                },Err(error)=>Step::Fail(error),
            };
            let submitted=matches!(&step,Step::Submit(_));
            match step {
                Step::Keys(keys)|Step::Submit(keys)=>{control.state.submitted=submitted;control.keys(keys,now,selection)},
                Step::Done(menu)=>{self.model_finished(chat,control,Ok(menu));continue},
                Step::Ask(mut interaction)=>{
                    if self.queues.as_ref().is_some_and(|q|q.automatic(control.call)){self.model_finished(chat,control,Err(Outcome::Error("attention: The queued message needs a decision in Terminal.".into())));continue}
                    if reading{interaction.id=format!("command:{}/{}",self.source,control.call);}
                    control.steps+=1;control.waiting=true;control.asked=true;control.forms.insert(interaction.id.clone());
                    if let Some(live)=self.live.get_mut(&chat){live.value.interactions.retain(|old|old.id!=interaction.id);live.value.interactions.push(interaction);self.rebuild(chat);}
                },
                Step::Fail(error)=>{self.model_finished(chat,control,Err(api::Outcome::Error(error.to_string())));continue},
                Step::Wait=>control.wait(now),
            }
            if let Some(input)=control.keys.pop_front(){control.waiting=true;match self.input(control.call,chat,input,Some(capability),now){Ok(())=>{},Err(error)=>{self.model_finished(chat,control,Err(api::Outcome::Error(error.to_string())));continue}}}
            self.controls.insert(chat,control);
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "capture"))]
#[path = "backend.test.rs"]
mod tests;
#[cfg(test)]
#[path = "backend.exit.test.rs"]
mod exit;
#[cfg(test)]
#[path = "backend.queue.test.rs"]
mod queue_tests;
#[cfg(test)]
#[path = "backend.turn.test.rs"]
mod turn_tests;

/// Longest quote of the prompt's text in a `terminal_draft` refusal.
const DRAFT_QUOTE: usize = 80;

/// A send refused only because the agent's own prompt already holds `text`: pasted after it, Chat's message would
/// arrive as one message nobody wrote. The client offers a way out (Clear, Open in terminal) for this code.
pub(crate) fn terminal_draft(agent: &str, text: &str) -> String {
    let quote: String = text.chars().take(DRAFT_QUOTE).collect();
    let more = if text.chars().nth(DRAFT_QUOTE).is_some() { "…" } else { "" };
    format!("terminal_draft: {agent}'s prompt in Terminal already has “{quote}{more}”. Clear it or send it there first.")
}

/// A typed input's answer: a command's names its kind.
fn sent(command:bool,result:api::ChatSent)->Vec<u8> {
    if command{let mut bytes=Vec::new();api::ChatOutcome::Sent(result).write(&mut bytes);bytes}else{result.encoded()}
}

/// The helpers' typing lock could not be asked for (said once a helper).
static TYPING:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
/// The hook registry's publish failed (said once a helper: `hooks::noted`).
static PUBLISH:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
/// A transcript summary could not be read (said once a helper).
static SUMMARY:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
