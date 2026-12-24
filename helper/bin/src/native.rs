//! Local PTYs executed against the current mux model. Native owns processes; each client owns its views.
use crate::parts::pty::view::{Reflow,Shown};
mod tmux;
mod capture;
#[path="native/io.rs"] pub(crate) mod resource;
pub(crate) mod startup;
pub(crate) use startup::Startup;
mod herdr;
pub(crate) use herdr::Input as HerdrInput;
pub(crate) use herdr::prepare as prepare_herdr;
use messages::api;
use mux::{Adapter, Body, Channel, Command as Action};
use std::{collections::{BTreeMap,BTreeSet,VecDeque}, fs::File, io::{self,Read,Write}, os::{fd::{AsRawFd,RawFd},unix::{net::UnixStream,ffi::OsStringExt,fs::{DirBuilderExt,OpenOptionsExt,PermissionsExt,MetadataExt}}}, path::PathBuf, process::{Child,Command,Stdio}};

pub(crate) struct Pane {
    pub term: term::Term,
    /// The last DEC 2026 begin and the deadline all viewers of this pane share.
    sync_hold: Option<(u64,u64)>,
    pub reflow: Reflow,
    pub queue: VecDeque<u8>,
    pub read: BTreeMap<u64,u64>,
    pub ended: Option<Option<i32>>,
    /// Terminal readiness ends independently of the retained child's exit status.
    pub eof: bool,
    pub busy:Option<bool>,
    pub identity:Option<api::SshProcess>,
    pub creator:Option<u64>,
    checking:Option<u64>,
    /// The sample and the (screen version, program generation, process) its last idle inspection was asked at.
    checked:Option<(u64,(u64,u64,api::SshProcess))>,
    /// A busy display may depend on a job that exits without writing to the terminal.
    job_exit:Option<JobExit>,
    pub gate: Option<crate::io::Descriptor>,
    pub tty: String,
    /// The program it runs, as upstream 2dc162c9 native mux.rs titles a terminal: its pane's title, and its window's name
    /// until a rename (an empty one restores it). The screen's own title does not change it.
    title: String,
    /// Its id as upstream numbers its nodes (the workspace 1, then each terminal; its key native/N); none for another
    /// backend's pane shown here.
    pub number: Option<u64>,
    pub written: BTreeMap<u64,u64>,
    pub programs: Vec<api::MuxProgram>,
    pub generation: u64,
    /// What its last foreground sample saw: its screen's version, its foreground group and that group's leader (an exec
    /// keeps the pid, not the program). Upstream's discovery is output-driven: a pane that printed nothing and runs the
    /// same job is not sampled again.
    sampled: Option<(u64,i32,api::SshProcess)>,
    /// When that sample was, for `PACE`.
    pub(crate) sampled_at: u64,
    /// The queue in chunks: their size, the typed input's source and call (0: none), and for the terminal's answers to a
    /// program's queries the foreground group that asked (none: input).
    tags: VecDeque<(usize,u64,u64,Option<i32>)>,
    pub leases: usize,
    alerts: u8,
    /// Typed into, or its program rang or notified, since the last pass (`Shown::follow`).
    raised: bool,
    process: Option<resource::Terminal>,
    output:Vec<u8>,
    /// Hung up (closed, or its I/O failed): its program's end is reaped later.
    stopping:bool,
    /// Retired since (its client or the helper left for good): ended once `RETIREMENT` has passed.
    retiring:Option<u64>,
    pub(crate) master: Option<crate::io::Descriptor>,
    adapter: Option<mux::native::Native>,
    /// None: it scrolls here. Its backend keeps its history (herdr renders the pane).
    pub scrolls: Option<Scrolls>,
    /// Its screen as text at a version of `term` (`Pane::screen`): read again only once the terminal changed.
    screen: std::cell::RefCell<Option<(u64,std::rc::Rc<Screen>)>>,
}
/// What a terminal shows, as the native menus read it: its text, cursor and whether the rest of the cursor's row is faint.
#[derive(Debug,PartialEq,Eq)]
pub(crate) struct Screen {pub text:String,pub cursor:(u16,u16),pub faint_tail:bool}
/// What a terminal shows, as the native menus read it (`Screen`).
pub(crate) fn shown(term:&term::Term)->Screen{
    let snapshot=term.snapshot();let display=&snapshot.frame.display;let rows=&snapshot.buffers[usize::from(display.alt)];
    let text=rows.iter().map(|row|row.line.cells.iter().filter(|cell|cell.wide!=term::Wide::Tail).map(|cell|if cell.text==0 {" ".into()}else{row.line.text(*cell)}).collect::<String>()).collect::<Vec<_>>().join("\n");
    let faint_tail=rows.get(usize::from(display.y)).is_some_and(|row|{
        let mut cells=row.line.cells.iter().skip(usize::from(display.x)).filter(|cell|cell.wide!=term::Wide::Tail&&!row.line.text(**cell).trim().is_empty()).peekable();
        cells.peek().is_some()&&cells.all(|cell|row.line.attr(*cell).style.flags&term::flag::FAINT!=0)
    });
    Screen{text,cursor:(display.x,display.y),faint_tail}
}

// A backend-scrolled pane's queue lives with the view that fills it (not feature-gated: the remote build has views too).
pub(crate) use crate::parts::pty::view::{Scrolls, Step};

/// How long a retired pane's hung-up program may take to end on its own (ms), as upstream's RETIREMENT_GRACE (2dc162c9
/// core/src/system.rs): a shell saves its history, a login says its bye.
const RETIREMENT:u64=700;
/// How often a pane not yet ended is checked for its program's end (ms).
const REAP:u64=100;
/// The least between two reads of the processes on a terminal whose foreground job is the same and that only printed,
/// ms: a program that job started may have printed it (a launcher's child, in its own group), and an agent's spinner
/// prints all the time. Another job in front is read at the next sample.
pub(crate) const PACE:u64=1000;
/// An abandoned synchronized redraw must not freeze the terminal (same as the Swift renderer).
const SYNC_HOLD:u64=1_000;
// A UDP viewer waits this long for its server's cleanup (non-local builds, the iPhone's, have no panes of their own).
const _:()=assert!(crate::udp::CLEANUP==RETIREMENT+REAP);

pub(crate) struct Native {
    pub hooks:crate::hooks::Hub,
    pub startup_failure:Option<api::MuxStartupFailure>,
    pub(crate) tmux:tmux::Tmux,
    pub(crate) herdr:Option<herdr::Herdr>,
    pub(crate) idle:Option<crate::process::idle::Worker>,
    pub events:VecDeque<(u64,u64,usize,u64,api::PtyHappened)>,
    pub event:u64,
    eventbytes:usize,
    pub model: mux::Model,
    pub panes: BTreeMap<u16,Pane>,
    pub shown: Shown,
    pub focus: Option<u16>,
    pub backend: u16,
    pub detached: BTreeMap<u16,u64>,
    /// Each client's login terminal, by its source (spec "Server over server": clients use this helper at once).
    logins: BTreeMap<u64,u16>,
    /// Logins whose client ended: the next client (a reconnect) takes one.
    orphans: Vec<u16>,
    /// The clients that made or took a login: each has one only.
    login_used: BTreeSet<u64>,
    root:u16,
    pub(crate) startup: std::rc::Rc<Startup>,
    tape:crate::tape::Tape,
    serial: u64,
    /// The last native id given (Pane::number), the workspace's (1) first.
    terminals: u64,
    sample: u64,
    /// What a process sample looks at, at the last sample (`changes`), and how often it changed: what discovery samples
    /// by (`observation`).
    seen: u64,
    observed: u64,
    /// Discovery must revisit a display answer superseded by terminal activity or a job exit.
    recheck_idle: bool,
    /// Whether a client views this helper (`Timing::attended`, set by the mux part): unviewed, nothing is sampled and the
    /// herdr terminals views held are let go.
    pub attended: bool,
    remote: bool,
    pub(crate) programs: crate::assemble::Programs,
    advanced: bool,
    search:Option<crate::parts::work::Worker<io::Result<(std::ffi::OsString,Option<std::ffi::OsString>)>>>,
    searched:bool,
    /// Its helper's grants (parts::helper::Helper's own), which name the shell integration (parts::helper::integration).
    pub(crate) grants: crate::parts::permission::Grants,
    /// Slow connection mode (`local.output`): the panes each client's views hold, by its source (`hold`).
    held: BTreeMap<u64,std::collections::BTreeSet<u16>>,
    /// Whether `PACE` holds (`paced`), once asked.
    paced: Option<bool>,
}

impl Native {
    pub fn new(remote:bool,tape:&crate::tape::Tape)->io::Result<Self> {
        Self::on(remote,tape,Startup::new(tape.clone()))
    }
    pub fn on(remote:bool,tape:&crate::tape::Tape,startup:std::rc::Rc<Startup>)->io::Result<Self>{
        let mut model=mux::Model::new();
        let backend=model.backend("native",mux::Backend{kind:"native".into(),label:"native".into(),..Default::default()});
        let root=model.create("native/session",Body::Session(mux::Session{name:"Native".into(),..Default::default()}));
        model.edit(backend,|b:&mut mux::Backend|{b.sessions.push(root);b.active=Some(root);});
        model.commit();
        Ok(Self{programs:crate::assemble::TYPED.iter().map(|(_,key)|*key).collect(),startup_failure:None,events:VecDeque::new(),event:0,eventbytes:0,tmux:Default::default(),herdr:None,idle:None,hooks:crate::hooks::Hub::new(startup.clone()),model,panes:BTreeMap::new(),shown:Shown::default(),focus:None,backend,detached:BTreeMap::new(),logins:BTreeMap::new(),orphans:Vec::new(),login_used:BTreeSet::new(),root,serial:0,terminals:1,sample:0,seen:0,observed:0,recheck_idle:false,attended:true,startup,tape:tape.clone(),remote,advanced:false,search:None,searched:false,grants:Default::default(),held:BTreeMap::new(),paced:None})
    }
    pub fn initialize(&mut self,tape:crate::tape::Tape,home:PathBuf,storage:PathBuf){
        if self.idle.is_none(){self.idle=Some(crate::process::idle::Worker::new(tape.clone(),"native/idle".into()));}
        if self.herdr.is_none(){self.herdr=Some(herdr::Herdr::new(self.startup.clone(),home,tape,storage));}
    }
    /// Each descriptor, whether it is read, whether it is written: a pane the window holds (`reading`) is not read.
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)> {
        self.panes.values().filter_map(|p|p.job_exit.as_ref()?.descriptor()).map(|fd|(fd,true,false)).chain(
        self.panes.iter().filter(|(_,p)|!p.eof).filter_map(|(id,p)|p.master.as_ref().map(|f|(f.clone(),self.reading(*id),(!p.queue.is_empty()&&!self.tmux.holds(*id))||self.tmux.writing(*id)))).chain(self.hooks.descriptors().into_iter()
            .chain(self.tmux.descriptors()).chain(self.herdr.as_ref().into_iter().flat_map(|herdr|herdr.descriptors())).chain(self.idle.as_ref().into_iter().flat_map(|idle|idle.descriptors())).chain(self.search.as_ref().and_then(|worker|worker.descriptor())).map(|(fd,write)|(fd,true,write)))).collect()
    }
    /// Slow connection mode (`local.output`, parts/pty.rs): the panes client `source`'s views hold now (their newest state
    /// not taken by its link for a round trip), in place of those it held before; none once it ends. A pane any client
    /// holds has its program paused where its source can pause it, nothing of its output lost and its keys still going
    /// in: a native terminal is not read (its program blocks on its writes), tmux pauses the pane for its control client
    /// and repaints it when it continues (Tmux::step). herdr is left alone: its server cannot pause a program for a client
    /// and already keeps one frame per slow client (herdr client_transport.rs ClientWriter.render, capacity one), so not
    /// reading its stream would pause nothing and only deliver stale frames later.
    pub fn hold(&mut self,source:u64,panes:std::collections::BTreeSet<u16>){if panes.is_empty(){self.held.remove(&source);}else{self.held.insert(source,panes);}}
    /// Whether any client holds `pane` (`hold`).
    pub fn holding(&self,pane:u16)->bool{self.held.values().any(|panes|panes.contains(&pane))}
    /// Whether native pane `pane`'s terminal is read: not while it is held, unless a tmux control client runs in it (its
    /// stream carries every pane of that client, which tmux pauses one by one).
    fn reading(&self,pane:u16)->bool{!self.holding(pane)||self.tmux.holds(pane)||self.tmux.live(pane)}
    pub fn search(&mut self)->io::Result<()>{
        use std::os::unix::ffi::{OsStrExt,OsStringExt};
        if self.searched{return Ok(())}
        let context=self.startup.context()?;let home=context.home.clone().ok_or(io::ErrorKind::NotFound)?;
        let shell=context.shell.clone().unwrap_or_else(||"/bin/sh".into());let tape=self.tape.clone();
        let mut worker=crate::parts::work::Worker::new(1,1,tape.clone(),"permission/path".into())?;
        worker.submit(1,move||tape.fact("permission/path/result","path",Vec::new(),||{
            let (path,home)=crate::launch::search::resolve(shell.as_os_str(),&home,crate::launch::search::DEADLINE);
            Ok(crate::value::map(vec![("path",crate::value::bytes(path.as_bytes())),("home",home.as_ref().map_or_else(crate::value::null,|home|crate::value::bytes(home.as_bytes())))]).encoded())
        },|bytes|{let value=crate::value::read(bytes)?;let value=crate::value::view(&value);
            let path=value.get("path").and_then(crate::value::View::bytes).ok_or(io::ErrorKind::InvalidData)?;
            let home=value.get("home").ok_or(io::ErrorKind::InvalidData)?;
            Ok((std::ffi::OsString::from_vec(path.to_vec()),if home.is_null(){None}else{Some(std::ffi::OsString::from_vec(home.bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec()))}))}))?;
        self.search=Some(worker);self.searched=true;self.startup.search_pending(true);Ok(())
    }
    fn search_step(&mut self)->io::Result<()>{
        let Some(worker)=self.search.as_mut()else{return Ok(())};let mut result=None;
        worker.drain(|done|{if let Some(value)=done.value{result=Some(value)}})?;
        if let Some(result)=result{let (path,home)=result?;self.tmux.searched(&self.tape,&path)?;self.startup.searched(path,home);worker.close()?;}
        if worker.finish()?{self.search=None;self.startup.search_pending(false);}
        Ok(())
    }
    pub fn source(&mut self)->u64 {self.serial=self.serial.checked_add(1).expect("native identity exhausted");self.serial}
    /// Whether output alone reads a terminal's processes at most once in `PACE`: always live. A recording from before
    /// that holds a read for every sample that found output, and replays them.
    pub fn paced(&mut self)->io::Result<bool>{
        if let Some(paced)=self.paced{return Ok(paced)}
        let section="native/programs";let paced=!self.tape.replaying()||self.tape.holds(section);
        if paced{self.tape.call(section,"paced",Vec::new(),||Ok(Vec::new()))?;}
        self.paced=Some(paced);Ok(paced)
    }
    /// Discovery samples by this epoch: the inputs changed, or an older idle answer was superseded.
    pub fn observation(&self)->u64 {self.observed}
    /// The tree, every pane's screen and foreground programs, tmux's notifications, herdr's shells.
    fn changes(&self)->u64 {
        use std::hash::{Hash,Hasher};
        let mut hash=std::collections::hash_map::DefaultHasher::new();
        (self.model.version(),self.tmux.revision).hash(&mut hash);
        for (id,pane) in &self.panes {
            (id,pane.term.version(),pane.generation,pane.ended.is_some()).hash(&mut hash);
            if let Some((server,shell))=self.herdr.as_ref().and_then(|herdr|herdr.process(*id)){(server.pid,server.seconds,shell.process.pid,shell.process.seconds,shell.foreground).hash(&mut hash);}
        }
        hash.finish()
    }
    pub fn deadline(&self,now:u64)->Option<u64> {
        self.panes.values().any(|p|p.ended.is_none()).then_some(now.saturating_add(REAP)).into_iter().chain(self.hooks.deadline().map(|at|now.saturating_add(at.saturating_duration_since(std::time::Instant::now()).as_millis().try_into().unwrap_or(u64::MAX))))
            .chain(self.panes.values().filter_map(|p|p.sync_hold.map(|(_,at)|at)))
            .chain(self.herdr.as_ref().and_then(|herdr|herdr.deadline())).chain(self.tmux.deadline(now)).min()
    }
    pub fn inspect(&mut self,id:u16,identity:api::SshProcess)->io::Result<()> {
        let Some(pane)=self.panes.get_mut(&id).filter(|pane|pane.pid()==Some(identity.pid)&&pane.ended.is_none())else{return Ok(())};
        if pane.identity.as_ref()!=Some(&identity){pane.identity=Some(identity.clone());pane.busy=None;}
        // Keep a valid answer for the unchanged terminal. A failed read is only an attempt for this sample;
        // the next sample may have a stable process to inspect, even if its screen and identity did not change.
        let seen=(pane.term.version(),pane.generation,identity.clone());
        if pane.checking.is_some()||pane.checked.as_ref().is_some_and(|(sample,checked)|*sample==self.sample||(pane.busy.is_some()&&*checked==seen)){return Ok(())}
        let idle=self.idle.as_mut().ok_or(io::ErrorKind::NotConnected)?;let token=idle.id();idle.sample(token,identity)?;
        pane.checked=Some((self.sample,seen));pane.checking=Some(token);Ok(())
    }
    /// The owned child's identity now (it may have exec'd since the last scan), kept as the pane's.
    pub fn current(&mut self,id:u16)->io::Result<api::SshProcess> {
        let pane=self.panes.get_mut(&id).ok_or(io::ErrorKind::NotFound)?;
        let pid=pane.pid().ok_or(io::ErrorKind::NotFound)?;
        let identity=pane.process.as_ref().ok_or(io::ErrorKind::NotConnected)?.identity(pid)?;
        if pane.identity.as_ref()!=Some(&identity){pane.identity=Some(identity.clone());pane.busy=None;}
        Ok(identity)
    }
    /// What the app started this local helper with for every shell it starts (startup::INTEGRATION); a host's helper
    /// passes nothing of its parent's on.
    pub fn environment(&self)->io::Result<Vec<(String,String)>>{
        let mut environment=if self.remote{Vec::new()}else{self.startup.context()?.environment.clone()};
        if let Some(path)=self.startup.search_path(){environment.push(("PATH".into(),path.to_string_lossy().into_owned()));}
        Ok(environment)
    }
    /// What a shell Herdr starts here gets, as a native shell has it: the app's integration (environment), this
    /// helper's shell integration entered again (startup::reentry) from what a native shell starts with (prepare), and
    /// this helper's hook endpoint (hooks::Hub::shared), so a typed agent's launch configures its hooks there too.
    pub fn herdr(&self)->io::Result<Vec<(String,String)>>{
        let prepared=self.prepare(None,&crate::parts::helper::integration(&self.grants,self.remote,&self.programs))?;
        // The shell's whole environment, as its tmux function sees it: what prepare sets over what it inherits (this
        // helper's own, as recorded startup inputs), for the names reentry reads.
        let inputs=self.startup.inputs();
        let inherited=["DISPATCH_SSH_HELPER","DISPATCH_SSH_STARTUP","DISPATCH_SSH_ZDOTDIR","ZDOTDIR","HOME","XDG_DATA_DIRS"].into_iter()
            .map(|name|Ok((name,inputs.input(name,||Ok(std::env::var_os(name)))?))).collect::<io::Result<Vec<_>>>()?;
        let read=|key:&str|inherited.iter().find(|(name,_)|*name==key).and_then(|(_,value)|value.clone());
        Ok(self.environment()?.into_iter().chain(crate::startup::reentry(&crate::startup::started(&prepared,&read),&self.startup.get()?.home))
            .chain(self.hooks.shared().into_iter().flatten()).collect())
    }
    /// The login shell an ordinary new terminal on an external Herdr server starts, as Herdr launches it (herdr::launch).
    pub fn herdr_shell(&self,integration:&crate::startup::Integration)->io::Result<(Vec<String>,Vec<(String,String)>)>{Ok(herdr::launch(&self.prepare(None,integration)?))}
    pub fn prepare(&self,original:Option<&str>,integration:&crate::startup::Integration)->io::Result<Command>{
        let startup=self.startup.get()?;
        let prepared=startup.prepare(original,integration,&self.environment()?)?;
        if !self.remote&&original.is_some()&&startup.os.is_none(){return Err(io::Error::new(io::ErrorKind::Unsupported,"native explicit-program startup has no recorded producer OS"))}
        if startup.os.as_deref()==Some("macos")&&!self.remote&&let Some(original)=original{
            let directory=prepared.get_envs().find(|(key,_)|*key=="DISPATCH_SSH_STARTUP").and_then(|(_,value)|value).map(PathBuf::from).ok_or(io::ErrorKind::InvalidData)?;
            let relative=directory.strip_prefix(&startup.path).map_err(io::Error::other)?;
            for (name,script) in &integration.wrappers{startup.install(&relative.join("bin").join(name).to_string_lossy(),script.as_bytes(),true)?;}
            let path=self.startup.inputs().input("PATH",||Ok(std::env::var_os("PATH")))?.unwrap_or_else(||"/usr/bin:/bin".into());
            let path=std::env::join_paths(std::iter::once(directory.join("bin")).chain(std::env::split_paths(&path))).map_err(io::Error::other)?;
            let mut command=Command::new("/bin/bash");
            command.args(["--noprofile","--norc","-c",&format!("exec -l {original}")]);
            for (key,value) in prepared.get_envs(){if let Some(value)=value{command.env(key,value);}else{command.env_remove(key);}}
            command.env("PATH",path);
            Ok(command)
        }else{Ok(prepared)}
    }
    pub fn create(&mut self,p:&api::MuxCreateParams,source:u64,integration:&crate::startup::Integration)->Result<api::MuxCreated,String> {
        let mut p=p.clone();
        // An authentication terminal this helper makes itself (a Reconnect's: a detached, waited command, parts/ssh Auth)
        // carries its login's session environment so too, never in its command's arguments. The app's and a viewer's
        // detached creations are refused theirs before this (parts/mux.rs).
        let authentication=p.detached&&p.wait&&p.command.is_some()&&p.axis.is_none()&&p.login.is_none();
        if p.environment.is_some()&&!authentication&&(!self.remote||p.login!=Some(true)||p.parent!=0||p.detached||p.axis.is_some()){
            return Err("only the SSH viewer's own login accepts its session environment".into())
        }
        if p.login==Some(true){
            if self.login_used.contains(&source)||p.parent!=0||p.detached||p.axis.is_some(){return Err("a client can create only its one native login terminal".into())}
            p.parent=self.root;
        }
        if self.model.node(p.parent).is_none() { return Err("the native parent is not known".into()) }
        // Its three nodes leave room for the helper's own (mux Model::create: never its last ids, however many terminals
        // a client made and let end).
        if self.model.free() < 3 + mux::native::ROOM { return Err("too many terminals are open here".into()) }
        if p.axis.is_some() { return Err("a native split is not supported".into()) }
        if p.wait && p.command.is_none() { return Err("waiting for a view requires an explicit native command".into()) }
        let startup=self.startup.get().map_err(|error|error.to_string())?;
        let reservation=match self.hooks.reserve(){Ok(reservation)=>Some(reservation),Err(error)=>{note!("dispatch-helper: native hook endpoint unavailable: {:?}",error.kind());None}};
        let prepared=self.prepare(p.command.as_deref(),integration).map_err(|e|e.to_string())?;
        let title=prepared.get_program().to_string_lossy().into_owned();
        // A Mac's own new terminal: login(1) first, then its shell as the pane's own process, as 0.1.9's (startup::login).
        let tested=self.startup.context().is_ok_and(|context|context.root.is_some());
        let prepared=if logs_in(startup.os.as_deref(),self.remote,p.command.is_some(),tested){crate::startup::login(prepared,"/usr/bin/login".as_ref())}else{prepared};
        let helper=&startup.image;
        let command=|read:Option<&crate::io::Descriptor>|->io::Result<Command>{
            let mut command=if let Some(read)=read{
                let mut command=Command::new(helper);
                command.arg("wait").arg(read.id().to_string()).arg(prepared.get_program()).args(prepared.get_args());
                for (key,value) in prepared.get_envs(){if let Some(value)=value{command.env(key,value);}else{command.env_remove(key);}}
                command
            }else{prepared};
            command.current_dir(p.directory.as_ref().map(|d|PathBuf::from(std::ffi::OsString::from_vec(d.clone()))).unwrap_or_else(||startup.cwd.clone()));
            for word in p.environment.iter().flatten() {
                let (name, value) = word.split_once('=').ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "native environment needs NAME=value"))?;
                if name.is_empty() || !name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric()) {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid native environment name"));
                }
                command.env(name, value);
            }
            command.env_remove("TMUX").env_remove("TMUX_PANE").env_remove(crate::hooks::ENDPOINT).env_remove(crate::hooks::CAPABILITY);
            if let Some(reservation)=&reservation{reservation.environment(&mut command);}
            Ok(command)
        };
        let project=|key:&std::ffi::OsStr,actual:&std::ffi::OsStr|match &reservation{Some(reservation)=>reservation.project(key,actual),None=>Ok(None)};
        let mut process=resource::Terminal::open(self.tape.clone(),format!("native/pty/{}",self.serial.checked_add(1).ok_or("native identity exhausted")?),p.encoded(),p.wait,command,project).map_err(|e|e.to_string())?;
        let master=process.descriptor().ok_or("the native PTY resource has no descriptor")?;
        let gate=process.gate_descriptor();let tty=String::from_utf8(process.tty.clone()).map_err(|e|e.to_string())?;
        self.serial=self.serial.checked_add(1).expect("native identity exhausted");
        self.terminals+=1;
        let key=format!("pty:{}",self.serial);
        let active=self.model.node(self.root).and_then(|node|if let Body::Session(session)=&node.body{session.active}else{None});
        let mut adapter=mux::native::Native::new(self.backend,Some(self.root),&key,80,24);
        adapter.start(&mut self.model,&mut Vec::new());
        let pane=self.model.nodes().iter().find_map(|(id,n)|(n.key==key && matches!(n.body,Body::Pane(_))).then_some(*id)).expect("native adapter created its pane");
        let window=self.model.nodes().iter().find_map(|(id,n)|(n.key==format!("{key}/window")).then_some(*id)).expect("native adapter created its window");
        if p.detached {self.detached.insert(pane,source);self.model.edit(self.root,|session:&mut mux::Session|session.active=active);}
        self.model.edit(pane,|p:&mut mux::Pane|{p.tty=tty.clone();p.title=title.clone();});
        self.model.edit(window,|w:&mut mux::Window|w.name=title.clone());self.model.commit();
        let mut identity=None;
        if let Some(reservation)=reservation {if let Some(owner)=process.child.clone(){identity=Some(owner.clone());if let Err(error)=self.hooks.insert(pane,owner,reservation){let _=process.kill();let _=process.wait();let _=process.close();let _=adapter.command(&mut self.model,Action::Close(pane),&mut Vec::new());self.detached.remove(&pane);return Err(error.to_string())}}}
        self.panes.insert(pane,Pane{term:term::Term::new(term::Config{cols:80,rows:24,events:4096,..Default::default()}),sync_hold:None,reflow:Reflow::default(),queue:VecDeque::new(),read:BTreeMap::new(),ended:None,eof:false,busy:None,identity,creator:Some(source),checking:None,checked:None,job_exit:None,gate,tty,title,number:Some(self.terminals),process:Some(process),output:Vec::new(),stopping:false,retiring:None,master:Some(master),adapter:Some(adapter),scrolls:None,screen:Default::default(),written:BTreeMap::new(),tags:VecDeque::new(),programs:Vec::new(),generation:0,sampled:None,sampled_at:0,leases:0,alerts:0,raised:false});
        if p.login==Some(true){self.logins.insert(source,pane);self.login_used.insert(source);}
        Ok(api::MuxCreated{node:window,pane})
    }
    /// A detached terminal is reaped before its client's close acknowledges it.
    /// Hung up, it ends on its own; retired (`Some(now)`: its client leaves for good), it is ended after `RETIREMENT`.
    pub fn retire(&mut self,id:u16,retired:Option<u64>)->io::Result<bool>{
        let Some(pane)=self.panes.get_mut(&id)else{self.detached.remove(&id);return Ok(true)};
        if pane.process.is_none()&&pane.ended.is_none(){return Err(io::ErrorKind::InvalidInput.into())}
        let ended=match retired{Some(now)=>pane.retire(now),None=>{pane.hangup();pane.reap()}};if !ended{return Ok(false)}
        if self.model.node(id).is_some(){self.close(id).map_err(io::Error::other)?;}
        self.detached.remove(&id);Ok(true)
    }
    /// Closed now, as upstream's close (2dc162c9 multiplexers/native/src/mux.rs `close`: hung up, then answered): out of
    /// the tree and of its client's detached terminals at once; its program's end is reaped later (`Pane::pass`).
    pub fn hangup(&mut self,id:u16)->Result<(),String>{
        if self.model.node(id).is_some(){self.close(id)?;}
        else if let Some(pane)=self.panes.get_mut(&id){pane.hangup();self.ended_login(id);}
        self.detached.remove(&id);Ok(())
    }
    pub fn pane(&self,node:u16)->Option<u16> {
        // A hung-up pane is gone: only its program's end is left to see.
        self.panes.iter().filter(|(_,p)|!p.stopping).map(|(id,_)|*id).find(|pane| {
            let mut at=Some(*pane);
            for _ in 0..4 { if at==Some(node){return true} at=at.and_then(|id|self.model.node(id)).and_then(|n|n.parent); }
            false
        })
    }
    pub fn action(&mut self,value:api::command::Mux,idle:Option<bool>)->Result<Vec<u8>,String> {
        use api::command::Mux as C;
        let (node,action)=match &value {
            C::Rename(p)=>(p.node,Action::Rename{id:p.node,name:&p.name}),
            C::Resize(p)=>{let (cols,rows)=crate::parts::pty::grid(p.cols,p.rows);(p.node,Action::Resize{id:p.node,cols,rows})},
            C::Kill(p)=>(p.node,Action::Close(p.node)),
            C::Detach(p)=>(p.node,Action::Detach(p.node)),
            C::Dismiss(p)=> {
                let pane=self.pane(p.node).ok_or("the native node is not known")?;
                let terminal=&self.panes[&pane];
                let _pid=terminal.pid().ok_or("the terminal has no verified local process")?;
                let busy=!idle.ok_or("the native idle inspection has not completed")?;
                // A check changes nothing: never closed.
                if p.check || (busy && !p.force) {return Ok(api::MuxDismissed{closed:false,confirmation:busy,detached:false}.encoded())}
                self.close(pane)?;
                return Ok(api::MuxDismissed{closed:true,confirmation:false,detached:false}.encoded());
            }
            C::Process(p)=> {
                let id=self.pane(p.pane).ok_or("the native pane is not known")?;
                // The login's identity: the child the native mux started, whatever job holds its foreground.
                let pane=&self.panes[&id];
                let process=pane.pid().map(|pid|pane.process.as_ref().ok_or_else(||io::Error::from(io::ErrorKind::NotConnected)).and_then(|terminal|terminal.identity(pid))).transpose().map_err(|e|e.to_string())?;
                return Ok(api::MuxProcessResult{process}.encoded());
            }
            C::Show(p)=> {
                let pane=self.panes.get_mut(&p.pane).ok_or("the native pane is not known")?;
                let answers=pane.term.set_visible(p.shown);pane.answer(answers);
                self.shown.show(p.pane,p.shown,p.at);
                self.model.visit(p.pane,p.at.try_into().unwrap_or(u32::MAX));
                if p.shown {pane.alerts=0;pane.term.visit();self.model.flag(p.pane,mux::BELL|mux::ATTENTION|mux::ACTIVITY,false)}
                self.model.commit();return Ok(Vec::new());
            }
            C::Focus(p)=> {
                for (id,on) in [(self.focus,false),(p.pane,true)] {if let Some(pane)=id.and_then(|id|self.panes.get_mut(&id)) {pane.queue.extend(term::focus(on,&pane.term.frame().display.modes));}}
                self.focus=p.pane;return Ok(Vec::new());
            }
            C::Command(_)=>return Err("unsupported: a native space has no multiplexer".into()),
            _=>return Err("the native multiplexer does not support this operation".into()),
        };
        let ids=self.panes.iter().filter_map(|(&id,pane)|pane.adapter.is_some().then_some(id)).filter(|id| {
            let mut at=Some(*id);for _ in 0..4{if at==Some(node){return true}at=at.and_then(|id|self.model.node(id)).and_then(|n|n.parent);}false
        }).collect::<Vec<_>>();
        if ids.is_empty()&&node!=self.root{return Err("the native node is not known".into())}
        if let Action::Rename{id,name}=action {
            if id==self.root{self.model.edit(id,|session:&mut mux::Session|session.name=name.into());}
            // A terminal is one node upstream: its pane's rename names its window, as the window's does.
            else if let Some(window)=self.model.node(id).and_then(|node|match node.body{Body::Window(_)=>Some(id),Body::Pane(_)=>node.parent,_=>None})
                .filter(|window|self.model.node(*window).is_some_and(|node|matches!(node.body,Body::Window(_)))){
                let title=self.panes[&ids[0]].title.clone();
                self.model.edit(window,|window:&mut mux::Window|{window.name=if name.is_empty(){title}else{name.into()};window.renamed=!name.is_empty();});
                self.model.commit();return Ok(Vec::new())
            }
        }
        for id in ids {let p=self.panes.get_mut(&id).expect("resolved pane");
        let mut out=Vec::new();p.adapter.as_mut().expect("native pane adapter").command(&mut self.model,action,&mut out).map_err(|e|format!("native: {e:?}"))?;
        for output in out {match output {
            mux::Out::Resize{pane:_,cols,rows}=> {if p.master.is_some() {p.process.as_ref().ok_or("the native terminal ended")?.resize(cols,rows,interop::sys::resize).map_err(|e|e.to_string())?;}p.queue.extend(p.reflow.resize(&mut p.term,cols,rows));}
            mux::Out::Write(Channel::Pane(_),bytes)=>p.queue.extend(bytes),
            mux::Out::Close(_)=>{p.hangup();self.logins.retain(|_,pane|*pane!=id);self.orphans.retain(|pane|*pane!=id);},
            _=>unreachable!("native adapter emits only native PTY operations"),
        }}
        }
        self.model.commit();Ok(Vec::new())
    }
    fn close(&mut self,id:u16)->Result<(),String> {
        let p=self.panes.get_mut(&id).ok_or("the native pane is not known")?;
        let mut out=Vec::new();p.adapter.as_mut().expect("native pane adapter").command(&mut self.model,Action::Close(id),&mut out).map_err(|e|format!("native: {e:?}"))?;
        p.hangup();self.ended_login(id);self.model.commit();Ok(())
    }
    /// The client `source`'s login terminal.
    pub fn login(&self,source:u64)->Option<u16>{self.logins.get(&source).copied()}
    /// Whether terminal `id` was hung up (or retired), for tests.
    #[cfg(test)]
    pub(crate) fn hung_up(&self,id:u16)->bool{self.panes.get(&id).is_none_or(|pane|pane.stopping||pane.retiring.is_some())}
    /// A new client takes a login whose client ended (a reconnect), if there is one.
    pub fn adopt(&mut self,source:u64)->Option<u16>{let pane=self.orphans.pop()?;self.logins.insert(source,pane);self.login_used.insert(source);Some(pane)}
    /// A client ended: its login waits for the next client.
    pub fn orphan(&mut self,source:u64){if let Some(pane)=self.logins.remove(&source){self.orphans.push(pane);}}
    fn ended_login(&mut self,id:u16){self.logins.retain(|_,pane|*pane!=id);self.orphans.retain(|pane|*pane!=id);}
    /// Controllers have closed; only End releases the shared physical owner (Reset retains it).
    pub fn release(&mut self,now:u64)->io::Result<bool>{
        if let Some(worker)=&mut self.search{worker.close()?;self.search_step()?;if self.search.is_some(){return Ok(false)}}
        if !self.tmux.finished(){return Ok(false)}
        // Each owner's own cleanup failure is its end: it is reported, and release goes on.
        let ended=|what:&str,result:io::Result<bool>|result.unwrap_or_else(|error|{note!("dispatch-helper: {what} did not close cleanly: {error}");true});
        if let Some(idle)=&mut self.idle{idle.close();if !ended("the idle inspector",idle.finished()){return Ok(false)}}
        if let Some(herdr)=&mut self.herdr{if !ended("Herdr control",herdr.close().and_then(|()|herdr.finished())){return Ok(false)}}
        self.hooks.clear();if !ended("the hook endpoint",self.hooks.finished()){return Ok(false)}let mut done=true;
        for pane in self.panes.values_mut(){done&=pane.retire(now);}
        if done{self.startup.close()?;}
        Ok(done)
    }
    pub fn begin(&mut self){self.advanced=false;}
    pub fn step(&mut self,now:u64)->io::Result<()> {
        if std::mem::replace(&mut self.advanced,true){return Ok(())}
        self.search_step()?;
        // A pane a tmux control client reads takes only its commands: what the app sent the pane waits for whoever reads
        // it after that client (Tmux::holds), as upstream's pane input waits for the end of its control session.
        let reading=self.panes.keys().map(|id|(*id,self.reading(*id))).collect::<BTreeMap<_,_>>();
        let releasing=|id|self.herdr.as_ref().is_some_and(|herdr|herdr.releasing_replies(id));
        for (id,p) in &mut self.panes{if let Err(error)=p.pass(now,self.tmux.holds(*id),self.tmux.ending(*id),reading[id],releasing(*id)){p.fail(*id,error);}}
        let output=self.panes.iter_mut().filter_map(|(&id,p)|(!p.output.is_empty()).then(||(id,std::mem::take(&mut p.output)))).collect::<Vec<_>>();
        for (id,bytes) in output{
            match self.tmux.input(id,&bytes,&mut self.model,&mut self.panes){
                Ok(plain)=>if let Some(pane)=self.panes.get_mut(&id){let answers=pane.term.feed(&plain);if !releasing(id){pane.answer(answers);}},
                Err(why)=>self.tmux.fail(Some(id),why),
            }
        }
        // The idle inspector answers each request it fails itself; its failure ends no one else.
        if let Some(idle)=&mut self.idle&&let Err(error)=idle.step(){note!("dispatch-helper: an idle inspection failed: {error}");}
        if let Some(idle)=&mut self.idle{self.tmux.idle(&self.model,&mut self.panes,idle);}
        if let Err(error)=self.tmux.versions(self.startup.clone(),now){note!("dispatch-helper: tmux version query failed: {error}");}
        self.tmux.window(self.held.values().flatten().copied().collect());
        if let Err(why)=self.tmux.step(self.sample,&mut self.model,&mut self.panes,self.logins.values().next().copied()){self.tmux.fail(None,why);}
        for (source,what) in self.tmux.events.drain(..){
            let size=match &what{api::PtyHappened::Copy(copy)=>copy.contents.iter().map(|v|v.data.len()).sum(),_=>0};
            self.event=self.event.checked_add(1).expect("native event position exhausted");self.eventbytes+=size;
            self.events.push_back((self.event,now,size,source,what));
        }
        // The terminal event policy also applies to events owned by the multiplexer, without a pane.
        for _ in 0..{if !self.events.front().is_some_and(|(_,read,_,_,what)|now.saturating_sub(*read)>crate::parts::pty::view::limit(what)||self.eventbytes>8*1024*1024||self.events.len()>4096){break}let (_,_,size,_,_)=self.events.pop_front().expect("oldest native event");self.eventbytes-=size;}

        if let Some(mut herdr)=self.herdr.take(){
            // Not known whose: Herdr's control ends, the helper goes on.
            if let Err(error)=herdr.step(now,self){note!("dispatch-helper: Herdr control ended: {error}");let _=herdr.close();}
            self.herdr=Some(herdr);
        }
        let paced=self.paced()?;
        for (id,p) in &mut self.panes {
            p.synchronized_output(now);
            if p.process.is_none()&&self.model.node(*id).is_none(){p.ended=Some(None);}
            if now>=self.sample && self.attended && !p.eof&&p.ended.is_none()&&p.owned() {
                // Its foreground job is read again only once its screen changed, another group took the terminal or its
                // leader ran another program (upstream: output-driven discovery, never a timer's): an idle shell costs
                // a group read and its leader's identity a sample, not every process's.
                let seen=p.process.as_ref().and_then(|process|{let group=process.group().ok()?;Some((p.term.version(),group,process.identity(u32::try_from(group).ok()?).ok()?))});
                // The same job that only printed waits for its pace; the pass after it looks (`REAP` wakes the loop).
                let printed=matches!((&seen,&p.sampled),(Some((_,group,leader)),Some((_,last,led))) if group==last&&leader==led);
                let waits=paced&&printed&&now<p.sampled_at.saturating_add(PACE);
                if !waits && (seen.is_none()||seen!=p.sampled) && let Ok(programs)=p.foreground() {
                    // A live leader is a member of its group: a sample without one read the shared process table from
                    // before the program started (process::table), and the next sample reads it again.
                    if !programs.is_empty(){p.sampled=seen;p.sampled_at=now;}
                    p.programs_observed(programs);
                }
            }
            self.recheck_idle|=p.idle_job_exited(*id,&self.tape)?;
            if let Some(idle)=&mut self.idle{self.recheck_idle|=p.finish_idle(idle);}
            if let Some(node)=self.model.node(*id).filter(|n|matches!(n.body,Body::Pane(_))) {
                let _=node;
                if p.process.is_some(){let directory=p.term.meta().directory().unwrap_or_default();let d=p.term.display();self.model.edit(*id,|v:&mut mux::Pane| {v.directory=directory;v.cols=d.cols;v.rows=d.rows;});}
                self.model.flag(*id,p.alerts,true);
                if std::mem::take(&mut p.raised){self.shown.follow(*id,now);}
                if p.ended.is_some()&&p.adapter.is_some() {let mut out=Vec::new();let _=p.adapter.as_mut().expect("native pane adapter").command(&mut self.model,Action::Close(*id),&mut out);}
            }
        }
        if now>=self.sample {
            let changes=self.changes();
            let recheck_idle=std::mem::take(&mut self.recheck_idle);
            if changes!=self.seen||recheck_idle{self.seen=changes;self.observed=self.observed.wrapping_add(1);}
            self.sample=now.saturating_add(350);
        }
        self.model.commit();
        self.panes.retain(|id,p|p.ended.is_none()||p.leases>0||self.model.node(*id).is_some());
        self.hooks.retain(|pane,owner,token|self.panes.get(&pane).is_some_and(|p|p.ended.is_none())||self.tmux.live(pane)||self.herdr.as_ref().is_some_and(|herdr|herdr.hook(pane,owner,token)));
        let owners=self.panes.iter().filter(|(_,pane)|!pane.eof&&pane.ended.is_none()).filter_map(|(&id,pane)|pane.identity.clone().map(|owner|(id,owner))).collect::<Vec<_>>();
        // The hook endpoint ends alone: launchers lose their hooks, nothing else.
        if let Err(error)=self.hooks.step(&owners){note!("dispatch-helper: the hook endpoint ended: {error}");self.hooks.pause();}
        Ok(())
    }
}
struct JobExit {
    pid:u32,
    watch:Option<(crate::reactor::Reactor,crate::reactor::Exit)>,
}
impl JobExit {
    fn new(pid:u32,replaying:bool)->Option<Self>{
        if replaying{return Some(Self{pid,watch:None})}
        let reactor=crate::reactor::Reactor::new().ok()?;
        let watch=match reactor.child(pid){
            Ok(exit)=>Some((reactor,exit)),
            // The product sampled a real job, but it exited before we could subscribe.
            Err(error) if error.raw_os_error()==Some(3)=>None,
            Err(_)=>return None,
        };
        Some(Self{pid,watch})
    }
    fn descriptor(&self)->Option<crate::io::Descriptor>{
        self.watch.as_ref().map(|(reactor,_)|crate::io::Descriptor::Live(reactor.fd()))
    }
    fn exited(&self)->io::Result<bool>{
        let Some((reactor,exit))=&self.watch else{return Ok(true)};
        Ok(reactor.poll()?.is_some_and(|ready|exit.exited(ready)))
    }
}
impl Pane {
    fn idle_job_exited(&mut self,id:u16,tape:&crate::tape::Tape)->io::Result<bool>{
        if self.ended.is_some()||self.eof||self.busy!=Some(true){self.job_exit=None;}
        let Some(job)=&self.job_exit else{return Ok(false)};
        // Unlike the pane's PTY stream, a silent exit does not change screen version or foreground generation.
        let ready=tape.ready(&format!("native/idle/exit/{id}"),"exited",||match job.exited(){
            Ok(false)=>None,
            result=>Some((crate::value::unsigned(job.pid.into()).encoded(),result.map(|_|Vec::new()))),
        })?;
        let Some((pid,result))=ready else{return Ok(false)};
        if pid!=crate::value::unsigned(job.pid.into()).encoded(){return Err(io::ErrorKind::InvalidData.into())}
        self.job_exit=None;
        result?;
        // Keep displaying busy until the fresh answer. A pending observation already replaces the old one.
        if self.checking.is_some(){return Ok(false)}
        self.checked=None;
        Ok(true)
    }
    /// True if discovery needs to replace an observation overtaken by output or a foreground change.
    fn finish_idle(&mut self, idle: &mut crate::process::idle::Worker) -> bool {
        let Some(result) = self.checking.and_then(|token| idle.take_display(token)) else { return false };
        self.checking = None;
        let live = self.ended.is_none() && !self.eof && self.identity.is_some();
        let current = live && self.checked.as_ref().is_some_and(|(_, (version, generation, owner))| {
            self.term.version() == *version && self.generation == *generation && self.identity.as_ref() == Some(owner)
        });
        let reply=result.ok().filter(|reply|current&&self.identity.as_ref()==Some(&reply.sample.process));
        self.busy=reply.as_ref().map(|reply|!reply.idle);
        self.job_exit=reply.and_then(|reply|reply.job).and_then(|pid|JobExit::new(pid,idle.replaying()));
        live && !current
    }

    pub(crate) fn synchronized_output(&mut self, now: u64) {
        let Some(id) = self.term.synchronized_output_id().filter(|_| self.ended.is_none()) else {
            self.sync_hold = None;
            return;
        };
        match self.sync_hold {
            Some((held, at)) if held == id => {
                if now >= at {
                    self.term.expire_synchronized_output();
                    self.sync_hold = None;
                }
            }
            _ => self.sync_hold = Some((id, now.saturating_add(SYNC_HOLD))),
        }
    }

    pub fn remaining(&self,source:u64,call:u64)->Option<usize>{self.tags.iter().find(|(_,s,c,_)|*s==source&&*c==call).map(|(n,_,_,_)|*n)}
    /// A retired view leaves accepted input queued, but has no reply or prediction consumer left.
    pub fn forget_input(&mut self,source:u64){for (_,owner,call,_) in &mut self.tags{if *owner==source{*owner=0;*call=0;}}self.written.remove(&source);}
    /// The bytes still to be taken before this input is: its own and all queued before it (None: none of it is queued here).
    pub fn ahead(&self,source:u64,call:u64)->Option<usize>{
        let at=self.tags.iter().position(|(_,s,c,_)|*s==source&&*c==call)?;Some(self.tags.iter().take(at+1).map(|(n,_,_,_)|*n).sum())
    }
    /// Takes back an input none of which was taken yet (`length`: all of it is still queued): true if it is gone.
    pub fn withdraw(&mut self,source:u64,call:u64,length:usize)->bool {
        let Some(at)=self.tags.iter().position(|(n,s,c,_)|*s==source&&*c==call&&*n==length)else{return false};
        let start:usize=self.tags.iter().take(at).map(|(n,_,_,_)|*n).sum();
        drop(self.queue.drain(start..start+length));self.tags.remove(at);true
    }
    pub(crate) fn external(tty:String,cols:u16,rows:u16)->Self{
        let (cols,rows)=crate::parts::pty::grid(cols,rows);
        Self{term:term::Term::new(term::Config{cols,rows,events:4096,..Default::default()}),sync_hold:None,reflow:Reflow::default(),queue:VecDeque::new(),read:BTreeMap::new(),ended:None,eof:false,busy:None,identity:None,creator:None,checking:None,checked:None,job_exit:None,gate:None,tty,title:String::new(),number:None,written:BTreeMap::new(),programs:Vec::new(),generation:0,sampled:None,sampled_at:0,tags:VecDeque::new(),leases:0,alerts:0,raised:false,process:None,output:Vec::new(),stopping:false,retiring:None,master:None,adapter:None,scrolls:None,screen:Default::default()}
    }
    pub fn owned(&self)->bool{self.process.is_some()}
    /// The rows a view that opens this terminal shows above it (pty.open's above: another terminal's, which its tab
    /// showed until now) become its top rows, as one terminal that went on from them (0.1.9: ssh typed in a local tab ran
    /// in the tab's one local terminal): what its program has drawn moves below them, its cursor with it; rows that no
    /// longer fit scroll into its history, oldest first. Only on its primary screen, at the rows' width, with no history
    /// yet (a login's terminal just made); otherwise nothing changes.
    pub(crate) fn above(&mut self,above:&[api::PtyLine]){
        let shown=self.term.snapshot();let d=&shown.frame.display;let (cols,rows)=(usize::from(d.cols),usize::from(d.rows));
        if above.is_empty()||above.len()>rows||d.alt||shown.frame.scrollback.1!=0||above.iter().any(|line|line.cols!=d.cols){return}
        let Ok(mut all)=above.iter().map(crate::view::line).collect::<io::Result<Vec<_>>>()else{return};
        for line in &mut all{line.cells.resize(cols,term::Cell::default());}
        let blank=|line:&term::Line|crate::parts::pty::view::line(line).text.iter().all(|b|matches!(b,0|b' '));
        let used=shown.buffers[0].iter().rposition(|row|!blank(&row.line)).map_or(0,|y|y+1).max(usize::from(d.y)+1);
        let (x,y)=(usize::from(d.x),all.len()+usize::from(d.y));
        all.extend(shown.buffers[0][..used].iter().map(|row|row.line.clone()));
        // Rows from `at` down as `lines`: the bytes that turn what the terminal shows into that. Its answers are no one's.
        let put=|term:&mut term::Term,at:usize,lines:&[term::Line]|{
            let now=term.snapshot();let mut next=now.clone();
            for (row,line) in next.buffers[0][at..].iter_mut().zip(lines){row.line=line.clone();}
            let _=term.feed(&term::render(Some(&now),&next,&term::Target::FULL,&term::Config::default()));
        };
        let fit=all.len().min(rows);
        put(&mut self.term,0,&all[..fit]);
        // The rest come in at the bottom, one by one: each sends the top row into the history.
        for line in &all[fit..]{let _=self.term.feed(format!("\x1b[{rows};1H\n").as_bytes());put(&mut self.term,rows-1,std::slice::from_ref(line));}
        let _=self.term.feed(format!("\x1b[{};{}H",y-(all.len()-fit)+1,x+1).as_bytes());
    }
    /// Its screen as text; the same one (`Rc::ptr_eq`) until the terminal changes, so readers of it parse a screen once.
    pub(crate) fn screen(&self)->std::rc::Rc<Screen>{
        let version=self.term.version();
        let mut cached=self.screen.borrow_mut();
        if let Some((at,screen))=cached.as_ref()&&*at==version{return screen.clone()}
        let screen=std::rc::Rc::new(shown(&self.term));
        *cached=Some((version,screen.clone()));screen
    }
    /// A pane showing `term` and running nothing here, as a backend's pane is: a test's view source.
    #[cfg(test)]
    pub(crate) fn showing(term:term::Term)->Self{let d=term.frame().display;let mut pane=Self::external(String::new(),d.cols,d.rows);pane.term=term;pane}
    pub fn programs_observed(&mut self,programs:Vec<api::MuxProgram>){
        if programs!=self.programs{self.generation=self.generation.checked_add(1).expect("program generation exhausted");self.programs=programs;self.busy=None;}
    }
    pub fn pid(&self)->Option<u32> {self.ended.is_none().then(||self.process.as_ref().map(resource::Terminal::id).or_else(||self.identity.as_ref().map(|identity|identity.pid))).flatten()}
    /// The physical backend supplies an actual pane root, with recorded account and tty facts.
    /// This observation never creates a child owner or grants permission to signal a server process.
    pub fn unobserve(&mut self){if !self.owned(){self.identity=None;self.busy=None;self.checked=None;self.programs_observed(Vec::new());}}
    pub fn observe(&mut self,sample:&crate::process::Snapshot,uid:u32,tty:u64)->io::Result<()> {
        if sample.process.pid<=1||sample.uid!=uid||tty==0||tty==u32::MAX as u64||sample.tty!=tty{return Err(io::ErrorKind::PermissionDenied.into())}
        if self.process.as_ref().is_some_and(|child|child.id()!=sample.process.pid){return Err(io::ErrorKind::PermissionDenied.into())}
        if self.identity.as_ref()!=Some(&sample.process){self.busy=None;}
        self.identity=Some(sample.process.clone());Ok(())
    }
    pub fn foreground(&self)->io::Result<Vec<api::MuxProgram>> {self.process.as_ref().ok_or_else(||io::Error::other("the native pane has ended"))?.foreground()}
    fn tag(&mut self) {let count:usize=self.tags.iter().map(|t|t.0).sum();assert!(self.queue.len()>=count,"native input tags stay within their queue");if self.queue.len()>count {self.tags.push_back((self.queue.len()-count,0,0,None));}}
    /// The terminal's answers to its program's queries (colours, device attributes, reports): for the foreground group
    /// that asked, written only while it is still the foreground (`pass`).
    pub fn answer(&mut self,bytes:Vec<u8>) {
        if bytes.is_empty(){return}
        // Group zero marks an internal reply whose foreground is not known (never a real group).
        self.tag();let asker=Some(self.process.as_ref().and_then(|process|process.group().ok()).unwrap_or(0));
        self.tags.push_back((bytes.len(),0,0,asker));self.queue.extend(bytes);
    }
    pub fn unread(&self)->io::Result<usize>{self.process.as_ref().ok_or(io::ErrorKind::NotFound)?.unread()}
    pub fn input(&mut self,source:u64,call:u64,bytes:Vec<u8>) {self.raised=true;self.tag();self.tags.push_back((bytes.len(),source,call,None));self.queue.extend(bytes);}
    /// Confirm only the queue prefix actually written by its physical transport.
    pub fn consume(&mut self,count:usize)->io::Result<()> {self.settle(count,true)}
    /// Drop a queue prefix no transport will write; its calls are never confirmed as written.
    pub fn discard(&mut self,count:usize)->io::Result<()> {self.settle(count,false)}
    fn settle(&mut self,mut count:usize,written:bool)->io::Result<()> {
        if count>self.queue.len(){return Err(io::ErrorKind::InvalidInput.into())}
        self.tag();drop(self.queue.drain(..count));
        for _ in 0..self.tags.len(){
            let &(size,source,call,_)=self.tags.front().expect("listed input tag");
            if size>count{self.tags.front_mut().expect("partial input tag").0-=count;break}
            count-=size;self.tags.pop_front();if written&&source!=0{self.written.insert(source,call);}
        }
        Ok(())
    }
    /// The same physical write boundary serves typed input and its borrowed controller's private queue.
    fn transmit(master:&mut resource::Terminal,queue:&mut VecDeque<u8>,count:usize)->io::Result<usize>{master.write(&queue.make_contiguous()[..count])}
    /// Reaps its program: true once it ended. A wait that fails is its end too.
    fn reap(&mut self)->bool{
        let Some(process)=self.process.as_mut().filter(|_|self.ended.is_none())else{self.master=None;self.gate=None;return true};
        match process.try_wait(){
            Ok(Some(status))=>{self.ended=Some(status.code());if let Err(error)=process.close(){note!("dispatch-helper: a native terminal did not close: {error}");}},
            Ok(None)=>return false,
            Err(error)=>{note!("dispatch-helper: a native terminal's end could not be observed: {error}");self.ended=Some(None);},
        }
        self.master=None;self.gate=None;true
    }
    /// Its own I/O or a terminal call on it failed (its program ended or was killed, its terminal went away): it ends,
    /// alone; the helper goes on.
    fn fail(&mut self,id:u16,error:io::Error){
        note!("dispatch-helper: native terminal {id} ended: {error}");
        self.eof=true;self.queue.clear();self.hangup();
    }
    /// Closed, as upstream's terminal close (2dc162c9 multiplexers/native terminal.rs:253): its terminal is hung up
    /// (once), unless its program has already ended. Never killed: a hung-up program does its exit work (a login says its
    /// bye, a shell saves its history), and its end is reaped later, the helper serving meanwhile.
    fn hangup(&mut self){
        if self.stopping||self.reap(){return}
        self.stopping=true;
        if let Err(error)=self.process.as_mut().expect("unreaped native terminal").hangup(){note!("dispatch-helper: a native terminal could not be hung up: {error}");}
        self.master=None;self.gate=None;
    }
    /// Retired at `now`: hung up, and ended if still running once `RETIREMENT` has passed (upstream retirement,
    /// 2dc162c9 core/src/system.rs `drop`). True once it ended.
    fn retire(&mut self,now:u64)->bool{
        self.hangup();if self.reap(){return true}
        if now<self.retiring.get_or_insert(now).saturating_add(RETIREMENT){return false}
        if let Err(error)=self.end(){note!("dispatch-helper: a native terminal could not be ended: {error}");}
        true
    }
    fn end(&mut self)->io::Result<()> {let status=if let Some(process)=&mut self.process{let _=process.kill();let status=process.wait()?;process.close()?;status.code()}else{None};self.master=None;self.gate=None;self.ended=Some(status);Ok(())}
    pub fn resume(&mut self)->io::Result<()> {if self.gate.is_none(){return Ok(())}let process=self.process.as_mut().ok_or(io::ErrorKind::NotConnected)?;let mut at=0;for _ in 0..{if at==1{break}let n=process.gate(&[1][at..])?;if n==0{return Err(io::ErrorKind::WriteZero.into())}at+=n;}process.release()?;self.gate=None;Ok(())}
    /// `held`: its input waits (Tmux::holds); `ending`: for a client that ended its control stream and has not exited, which
    /// gets an empty line typed first (a bare line end: what a wait-exit client waits for), the rest still waiting.
    /// `reading`: its output is read (not while Slow connection mode holds it, `Native::hold`, unless its program ended).
    fn pass(&mut self,now:u64,held:bool,ending:bool,reading:bool,releasing:bool)->io::Result<()> {
        if self.stopping || self.eof {self.reap();return Ok(())}
        self.tag();
        if self.master.is_none(){return Ok(())}
        let master=self.process.as_mut().expect("owned native child");
        if let Some(password)=master.password()?{self.term.set_password_input(password);}
        let status=master.try_wait()?;
        let mut bytes=[0;1<<16];let mut eof=status.is_some();
        for _ in 0..if reading||eof {16} else {0} {match master.read(&mut bytes) {Ok(0)=>{eof=true;break},Ok(n)=>self.output.extend_from_slice(&bytes[..n]),Err(e) if e.kind()==io::ErrorKind::WouldBlock=>break,Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,Err(e) if e.raw_os_error()==Some(5)=>{eof=true;break},Err(e)=>{self.eof=true;return Err(e)}}}
        let (floor,end)=self.term.frame().events;let from=self.read.last_key_value().map_or(floor,|(p,_)|p+1);
        let alerts=self.term.events(from).fold(0,|flags,unit|match unit{term::Unit::Event{event:term::Event::Bell,..}=>flags|mux::BELL,term::Unit::Event{event:term::Event::Notify{..},..}=>flags|mux::ATTENTION,_=>flags});
        self.alerts|=alerts;self.raised|=from<end;
        self.read.extend((from..end).map(|p|(p,now)));self.read.retain(|p,_|*p>=floor);
        let count:usize=self.tags.iter().map(|t|t.0).sum();if self.queue.len()>count {self.tags.push_back((self.queue.len()-count,0,0,None));}
        if !eof&&held&&ending {
            let empty=match (self.queue.front(),self.queue.get(1)) {(Some(b'\r'),Some(b'\n'))=>2,(Some(b'\r'|b'\n'),_)=>1,_=>0};
            if empty>0 {match Self::transmit(self.process.as_mut().expect("live native terminal"),&mut self.queue,empty) {Ok(0)=>self.eof=true,Ok(n)=>self.consume(n)?,Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{},Err(e)=>return Err(e)}}
        }
        for _ in 0..if eof||held {0}else{self.queue.len().saturating_add(self.tags.len())} {
            let Some(&(size,source,call,asker))=self.tags.front() else{break};
            if size==0 {self.tags.pop_front();if source!=0 {self.written.insert(source,call);}continue}
            // Even while a departing Herdr client is still foreground, a reply can remain unread and become shell
            // input once that client exits. The app's tagged typing is not a terminal reply.
            if (releasing&&asker.is_some())||stale(asker.filter(|group|*group!=0),self.process.as_ref().map(resource::Terminal::group)) {
                let count=size.min(self.queue.len());self.discard(count)?;continue
            }
            let count=size.min(self.queue.make_contiguous().len());
            match Self::transmit(self.process.as_mut().expect("live native terminal"),&mut self.queue,count) {Ok(0)=>{self.eof=true;break},Ok(n)=>self.consume(n)?,Err(e) if e.kind()==io::ErrorKind::WouldBlock=>break,Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,Err(e)=>{self.eof=true;return Err(e)}}
        }
        if eof {self.eof=true;if status.is_some(){self.reap();}}
        Ok(())
    }
}
/// Whether a terminal answer is for no one: its asker is known to be no longer the foreground (it ended, or went to the
/// background), so written, the next reader would take it as typed input. A foreground that cannot be read keeps it: a
/// program still waiting for its answer (device attributes, a cursor report) would wait forever without it, while a
/// stale answer written is only junk input.
/// Whether a new terminal runs login(1) before its shell (startup::login): a Mac's own one with no command of its own,
/// unless a test started this helper (the startup context's recorded test root, DISPATCH_TEST_ROOT). login sets nothing
/// of the shell's, but writes the account's login records and prints a "Last login" line naming the machine; a test's
/// terminal is the same login shell (`-l`), as with a quiet login, and leaves the account alone.
pub(crate) fn logs_in(os:Option<&str>,remote:bool,command:bool,tested:bool)->bool{os==Some("macos")&&!remote&&!command&&!tested}
fn stale(asker:Option<i32>,foreground:Option<io::Result<i32>>)->bool {matches!((asker,foreground),(Some(asker),Some(Ok(group))) if group!=asker)}
impl Drop for Pane {fn drop(&mut self){if self.ended.is_none(){let _=self.end();}}}
impl Drop for Native {fn drop(&mut self){self.hooks.clear();self.panes.clear();}}
#[cfg(test)]
#[path="native.test.rs"]
mod tests;
