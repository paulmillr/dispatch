//! Current typed Chat subscriptions over one retained native backend.
use crate::{parts::Part, surface::{Out, Peer}};
use messages::api::{self, Call, ChatKey, Outcome, commands};
use chat::Child;
#[cfg(feature = "local")]
use std::{collections::{BTreeMap, BTreeSet, VecDeque}, cell::RefCell, rc::Rc};

#[cfg(feature = "local")]
pub(crate) mod attachments;
#[cfg(feature = "local")]
pub(crate) mod pi;
#[cfg(feature = "local")]
pub(crate) use chat_core::limits;
#[cfg(feature="local")]
pub(crate) mod date;
#[cfg(feature="local")]
mod agy;
#[cfg(feature="local")]
mod grok;
#[cfg(feature="local")]
pub(crate) mod claude;
#[cfg(feature="local")]
pub(crate) use chat_core::tool;
#[cfg(feature="local")]
pub(crate) mod transcript;
#[cfg(feature="local")]
mod paging;
#[cfg(feature = "local")]
pub(crate) use chat_core::json;
#[cfg(feature = "local")]
pub(crate) mod hooks;
#[cfg(feature = "local")]
pub(crate) use chat_core::write;
#[cfg(feature = "local")]
pub(crate) mod codex;
#[cfg(feature="local")]
mod install;
#[cfg(feature="local")]
mod projects;
#[cfg(feature="local")]
pub(crate) use chat_core::window;
#[cfg(feature="local")]
mod overview;
mod udp;
#[cfg(all(test, feature = "local"))]
#[path = "chat/udp.test.rs"]
mod udp_tests;

const PART: u16 = commands::ChatOpen::PART;

#[cfg(feature="local")]
mod backend;
#[cfg(feature="local")]
pub(crate) mod queue;
#[cfg(feature="local")]
pub(crate) use backend::Backend;

#[cfg(feature="local")]
#[derive(Clone,Copy)]
enum Destination { App(u64), Hook(u64) }

#[cfg(feature="local")]
/// `then`: the install a typed launch's audit leads to (upstream 2dc162c9 helper.rs setup: audit, then install).
struct Installation { target:Destination, harness:String, enabled:Option<bool>, before:Vec<crate::chat::Binding>, then:Option<(api::ChatSetupParams,api::SshProcess)> }

#[cfg(feature = "local")]
/// `made`: the backend's stamp of the value last made for it (`Backend::stamp`): while it stands, nothing is made again.
/// `paced`: before then, a chat's records or a tool's text wait (`PACE`), told as they are then.
struct Opened { key: ChatKey, version: u64, sent: Option<Option<Vec<u8>>>, window: window::Window, due: Option<u64>, made: Option<u64>, paced: Option<u64> }

/// Bytes a second one open chat's records (or one tool's text) may take of the app's link or an SSH one. Each change
/// goes whole, so a long reply streamed fast re-sent itself thousands of times (a Pi reply of 150 KB in 2 ms deltas:
/// 181 MB in 14 s), more than an SSH link carries, and every terminal and chat on that host waited behind it. After a
/// value of B bytes (at least `PACED`) the next waits B / PACE; the changes meanwhile go together. Shorter values go at
/// once, as before: an ordinary reply is never slowed, and only a long one pays (16 KiB: 64 ms, 150 KB: 0.6 s). No wait
/// is longer than `PACING` (a value past 256 KiB goes once a second): the chat's state is not paced, so a long wait
/// showed a turn ended for seconds before its last text. A UDP link paces by its own budget.
#[cfg(feature = "local")]
const PACE: u64 = 256 << 10;
#[cfg(feature = "local")]
const PACED: u64 = 16 << 10;
#[cfg(feature = "local")]
const PACING: u64 = 1000;

#[cfg_attr(not(feature = "local"), derive(Default))]
pub struct Chat {
    #[cfg(feature = "local")]
    helper: crate::parts::helper::Helper,
    #[cfg(feature = "local")]
    backend: Rc<RefCell<Backend>>,
    #[cfg(feature = "local")]
    opened: BTreeMap<u32, Opened>,
    #[cfg(feature = "local")]
    version: u64,
    #[cfg(feature = "local")]
    client: u64,
    #[cfg(feature = "local")]
    closing: bool,
    #[cfg(feature="local")]
    failure: Option<std::io::Error>,
    #[cfg(feature="local")]
    installer: install::Installer,
    #[cfg(feature="local")]
    installing: BTreeMap<u64,Installation>,
    #[cfg(feature="local")]
    cancelled: BTreeSet<u64>,
    #[cfg(feature="local")]
    reduction: Option<(u64,bool)>,
    #[cfg(feature="local")]
    transcripts:transcript::Manager,
    #[cfg(feature="local")]
    uploads:attachments::Uploads,
    #[cfg(feature="local")]
    uploading:BTreeMap<u64,u64>,
    #[cfg(feature="local")]
    uploadreduction:Option<(u64,bool)>,
    #[cfg(feature="local")]
    inspectreduction:Option<(u64,bool)>,
    /// Each chat's terminal and why it needs the user, as last seen (a new need raises the terminal's priority).
    #[cfg(feature="local")]
    needs:BTreeMap<u16,String>,
    udp: udp::Udp,
    /// Its recovery calls on hosts' routes, by object: how many are open (at most `relay::RECOVERIES`) and the newest
    /// reply waiting for one's answer; and each open call's object.
    recovering: std::collections::BTreeMap<(u64, u32), (usize, Option<api::Command>)>,
    recoveries: std::collections::BTreeMap<u64, (u64, u32)>,
    #[cfg(feature = "local")]
    projects: projects::Projects,
}

/// A command refused before anything of it ran, as the apps read it: an error of the operating system's kind alone gets
/// a code of its own (they took "would block" for a failure and "not connected" for a message that may have gone).
#[cfg(feature = "local")]
pub(crate) fn refusal(error: &std::io::Error) -> String {
    use std::io::ErrorKind as K;
    if error.get_ref().is_none() {
        match error.kind() {
            K::WouldBlock => return "busy: Another input to this agent is still being typed.".into(),
            K::NotConnected => return "not_ready: The agent is not connected yet.".into(),
            K::PermissionDenied => return "permission_denied: This is not allowed for the agent's host.".into(),
            K::InvalidInput => return "invalid_input: The agent cannot take this input.".into(),
            _ => {}
        }
    }
    error.to_string()
}
#[cfg(all(test, feature = "local"))]
#[test]
fn a_refusal_of_a_kind_alone_has_a_code() {
    use std::io::{Error, ErrorKind};
    for (kind, code) in [(ErrorKind::WouldBlock, "busy: "), (ErrorKind::NotConnected, "not_ready: "),
        (ErrorKind::PermissionDenied, "permission_denied: "), (ErrorKind::InvalidInput, "invalid_input: ")] {
        assert!(refusal(&kind.into()).starts_with(code));
        assert_eq!(refusal(&Error::new(kind, "own: words")), "own: words", "an error's own words stay");
    }
}

/// The largest attachment size a host may state (the apps convert it to a native integer).
pub(crate) const SIZE: u64 = 1 << 53;
/// The title of the notice that says why an agent's response failed, whichever agent: the apps draw it as an error.
pub(crate) const ERROR: &str = "Error";
/// What a turn said last, for a list's preview: the agent's words, or the error in their place.
pub(crate) fn answers(record: &api::ChatRecord) -> bool {
    (record.kind == api::ChatKind::ASSISTANT || record.kind == api::ChatKind::NOTICE && record.title == ERROR) && !record.text.trim().is_empty()
}
/// Before an error in a list's preview: the app reads what follows as one (`ChatConversationSummary.preview`).
pub(crate) const ERROR_MARK: &str = "⚠ ";
/// `record`'s words for a preview, marked where they are an error.
pub(crate) fn said(record: &api::ChatRecord) -> String {
    format!("{}{}", if record.kind == api::ChatKind::NOTICE { ERROR_MARK } else { "" }, record.text.trim())
}
/// A preview's length. An error is cut further on: it may be JSON, which the app reads whole for what it says.
pub(crate) fn preview(text: &str) -> String {
    let length = if text.starts_with(ERROR_MARK) { 4096 } else { 280 };
    match text.char_indices().nth(length) { Some((end, _)) => format!("{}…", &text[..end]), None => text.to_owned() }
}
/// The furthest time from the epoch, either way, a host may state in milliseconds: well inside what the apps convert
/// to and from a date (a time near `Int64.max` traps the iPhone at every connection).
pub(crate) const TIME: i64 = 1 << 53;
/// The most bytes of a tool's output or a diff told whole (well inside the link's 12 MB).
const TEXT: usize = 8 << 20;
/// The most added or deleted lines a host may state for one patch.
const COUNT: u64 = 1 << 31;
/// The most queued messages a host may state for one chat: what the apps take. A helper's own queue holds at most 50
/// (queue/store.rs `ITEMS`), a Codex queue it reads at most 1,000 rows (codex/native.rs `Pages`).
pub(crate) const QUEUED: usize = 1000;

/// Question IDs are scoped to one interaction. Display text may repeat.
pub(crate) fn valid_questions(questions: &[api::ChatQuestion]) -> bool {
    let mut ids = std::collections::BTreeSet::new();
    questions.iter().all(|q| !q.id.is_empty() && ids.insert(&q.id))
}

/// Validate whole and reconstructed values at the same boundary. A malformed
/// interaction is omitted independently of its siblings and the host's terminals.
/// Returns whether the original encoded notification needs replacing.
pub(crate) fn filter_forms(notify: &mut api::notify::Chat) -> bool {
    let api::notify::Chat::Listing(state) = notify else { return false };
    let Some(listing) = &mut state.listing else { return false };
    let forms = &mut listing.value.interactions;
    let before = forms.len();
    forms.retain(|form| valid_questions(&form.questions));
    before != forms.len()
}

pub(crate) fn hosted(notify: &api::notify::Chat) -> Result<(), String> {
    use api::notify::Chat as N;
    let version = |version: u64| if version < super::pty::POSITION { Ok(()) } else { Err(format!("version {version} is out of range")) };
    let time = |ms: Option<i64>| if ms.is_none_or(|ms| (-TIME..=TIME).contains(&ms)) { Ok(()) } else { Err("a time is out of range".to_string()) };
    match notify {
        N::List(v) => {
            version(v.version)?;
            let mut chats = std::collections::BTreeSet::new();
            for row in v.list.iter().flat_map(|list| &list.chats) {
                if !chats.insert(row.chat) { return Err(format!("chat {} repeats", row.chat)) }
                time(row.time_ms)?; time(row.reply_ms)?;
            }
            Ok(())
        }
        N::Records(v) => {
            version(v.version)?;
            // Every record, its subagents' records too, iteratively (the wire's nesting bounds how deep they go).
            let mut records: Vec<&api::ChatRecord> = v.records.iter().flat_map(|records| &records.records).collect();
            while let Some(record) = records.pop() {
                time(record.time_ms)?; time(record.activity_ms)?;
                // The apps sum a patch's counts; this helper counts them as lines of the patch's text, which a
                // transcript line holds whole (at most tens of MiB), so far below COUNT.
                if let Some(tool) = &record.tool {
                    if tool.additions > COUNT || tool.deletions > COUNT { return Err("a patch's line counts are out of range".into()) }
                    records.extend(&tool.children);
                }
            }
            Ok(())
        }
        N::Listing(v) => {
            version(v.version)?;
            if v.listing.as_ref().is_some_and(|listing| listing.value.queue.len() > QUEUED) { return Err(format!("more than {QUEUED} queued messages")) }
            Ok(())
        }
        N::Catalog(v) => version(v.version),
        N::Text(v) => version(v.version),
        N::Root(r) => super::sync::hosted_root(r, <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64),
        N::Chunk(c) => super::sync::hosted_chunk(c, <Vec<Vec<u8>> as state::Store>::MAX_CHUNKS as u64),
        N::Gone(g) => version(g.version),
        _ => Ok(()),
    }
}

#[cfg(feature="local")]
fn drained(first:&mut Option<std::io::Error>,result:std::io::Result<bool>)->bool {
    match result {Ok(done)=>done,Err(error)=>{first.get_or_insert(error);true}}
}

fn child(key: &ChatKey) -> Option<Child> {
    Some(match key {
        ChatKey::Chat(_) => Child::Top,
        ChatKey::Open(_) => Child::Open,
        ChatKey::Block(k) => Child::Block(k.index as usize),
        ChatKey::Output(k) => Child::Output(k.record.clone()),
        ChatKey::Diff(k) => Child::Diff(k.record.clone(), k.document as usize),
        ChatKey::Transcript(k) => match &k.child {
            api::ChatChild::Listing => Child::Top,
            api::ChatChild::Open => Child::Open,
            api::ChatChild::Block(k) => Child::Block(k.index as usize),
            api::ChatChild::Output(k) => Child::Output(k.record.clone()),
            api::ChatChild::Diff(k) => Child::Diff(k.record.clone(), k.document as usize),
            _ => return None,
        },
        _ => return None,
    })
}


#[cfg(feature = "local")]
impl Chat {
    pub fn new(helper: crate::parts::helper::Helper) -> Self {
        let backend=helper.chat();
        let client=helper.native().borrow_mut().source();
        {
            let mut backend=backend.borrow_mut();
            backend.attach(helper.clone());
            backend.clients.insert(client,Default::default());
        }
        let installer=install::Installer::new(helper.clone());
        let projects=projects::Projects::new(helper.tape(),format!("chat/{client}/projects"),helper.home());
        let transcripts=transcript::Manager::new(helper.io(),attachments::root(&helper.storage()),helper.tape(),format!("chat/{client}/transcripts/watch"));
        let uploads=attachments::Uploads::new(attachments::root(&helper.storage()),helper.tape(),format!("chat/{client}/uploads"));
        Self { backend, helper, opened:BTreeMap::new(),version:0,client,closing:false,failure:None,
            installer,installing:BTreeMap::new(),cancelled:BTreeSet::new(),reduction:None,transcripts,uploads,uploading:Default::default(),uploadreduction:None,inspectreduction:None,needs:BTreeMap::new(),udp:Default::default(),recovering:BTreeMap::new(),recoveries:BTreeMap::new(),projects }
    }

    fn incoming(&mut self,now:u64)->std::io::Result<()> {
        let incoming=self.helper.native().borrow_mut().hooks.take(commands::ChatOpen::PART);
        for request in incoming {
            if let api::Envelope::Cancel(_)=request.envelope {
                self.backend.borrow_mut().disconnect(request.connection);
                if let Some(job)=self.installing.iter().find_map(|(&job,target)|matches!(target.target,Destination::Hook(connection) if connection==request.connection).then_some(job)) {
                    self.installer.cancel(job);self.cancelled.insert(job);
                }
                continue;
            }
            let outcome=if self.closing {Some(Outcome::Error("the chat client is closing".into()))}
            else if let api::Envelope::Call(call)=request.envelope {
                match api::Command::read(call.part,call.command,&call.params) {
                    Some(api::Command::Chat(api::command::Chat::Setup(mut params)))=>{
                        if !self.allowed(&params.harness) {
                            Some(Outcome::Ok(api::ChatSetup::default().encoded()))
                        }else{
                            // The helper decides: an audit first; on a remote helper the launcher's own config root is then installed.
                            params.chat=None;params.terminal=Some(request.pane);params.enabled=None;
                            let key=(request.pane,params.harness.clone());
                            let then=self.helper.remote().then(||(api::ChatSetupParams{enabled:Some(true),..params.clone()},request.source.clone()));
                            match self.install(Destination::Hook(request.connection),params,Some(request.source.clone()),then) {
                                Ok(())=>{self.backend.borrow_mut().launches.insert(key,(request.owner,request.source));None},
                                Err(error)=>Some(install::launched(&key.1,Outcome::Error(error.to_string()))),
                            }
                        }
                    }
                    Some(api::Command::Chat(api::command::Chat::Ingest(params)))=>{
                        match self.backend.borrow_mut().ingest(request.connection,request.pane,&request.source,&request.owner,&request.capability,params,now) {
                            Ok(outcome)=>outcome,Err(error)=>Some(Outcome::Error(error.to_string())),
                        }
                    }
                    _=>Some(Outcome::Unsupported),
                }
            }else{Some(Outcome::Unsupported)};
            if let Some(outcome)=outcome {
                match self.helper.native().borrow_mut().hooks.reply(request.connection,outcome) {
                    Ok(())=>self.backend.borrow_mut().queued(request.connection),
                    Err(error) if error.kind()==std::io::ErrorKind::NotFound=>{},
                    Err(error)=>return Err(error),
                }
            }
        }
        Ok(())
    }

    fn setup(&mut self,call:u64,params:api::ChatSetupParams)->std::io::Result<()> {
        if params.chat.is_some()&&params.terminal.is_some() { return Err(std::io::ErrorKind::InvalidInput.into()) }
        let process=if let Some(chat)=params.chat {
            let backend=self.backend.borrow();
            let live=backend.live.get(&chat).ok_or(std::io::ErrorKind::NotFound)?;
            if live.value.key!=params.harness { return Err(std::io::ErrorKind::PermissionDenied.into()) }
            Some(live.binding.process.clone())
        } else if let Some(terminal)=params.terminal {
            let native=self.helper.native(); let native=native.borrow();
            let id=native.pane(terminal).ok_or(std::io::ErrorKind::NotFound)?;
            let pane=native.panes.get(&id).ok_or(std::io::ErrorKind::NotFound)?;
            let agent={
                let backend=self.backend.borrow();
                let mut agents=backend.live.values().filter(|live|self.helper.remote()&&!live.retired&&live.binding.terminal==id
                    &&live.value.key==params.harness&&pane.programs.iter().any(|program|program.pid==live.binding.process.pid));
                let agent=agents.next().map(|live|live.binding.process.clone());
                if agents.next().is_some(){return Err(std::io::ErrorKind::InvalidData.into())}
                agent
            };
            let pid=agent.as_ref().map(|agent|agent.pid).or_else(||pane.pid()).ok_or_else(||std::io::Error::new(std::io::ErrorKind::NotFound,
                "The terminal has no verified local process for installation"))?;
            let args=crate::value::unsigned(u64::from(pid)).encoded();
            let process=self.helper.tape().call(&format!("chat/{}/scope",self.client),"process",args,
                ||crate::process::identity(pid).map(|p|p.encoded()))?;
            let owner=api::SshProcess::decode(&process).ok_or(std::io::ErrorKind::InvalidData)?;
            let launch=self.backend.borrow().launches.get(&(id,params.harness.clone())).cloned();
            Some(if let Some(agent)=agent {
                if owner!=agent{return Err(std::io::ErrorKind::NotFound.into())}agent
            }else if let Some((expected,source))=launch {
                if owner!=expected{return Err(std::io::ErrorKind::NotFound.into())}source
            }else{owner})
        } else { None };
        self.install(Destination::App(call),params,process,None)
    }

    fn allowed(&self,harness:&str)->bool {
        crate::parts::permission::permits(&self.helper.policy(),crate::parts::permission::required("installation.install")) && self.backend.borrow().enabled(harness)
    }

    /// Confine remote `ChatKey::Transcript` opens to the harness's configured transcript roots or live sessions,
    /// and enforce `agent.pi` on Pi transcripts. Local `Peer::App` (`policy == None`) remains unrestricted.
    fn transcript_allowed(&self, key: &api::ChatKeyTranscript) -> Result<(), &'static str> {
        use std::os::unix::ffi::OsStrExt;
        use std::path::{Component, Path, PathBuf};
        let policy = self.helper.policy();
        if policy.borrow().is_none() { return Ok(()) }
        if key.key == "pi" && !crate::parts::permission::permits(&policy, api::permission_capability_names::AGENT_PI) {
            return Err("permission_denied: This SSH feature is disabled");
        }
        let raw = Path::new(std::ffi::OsStr::from_bytes(&key.path));
        if !raw.is_absolute() || key.path.contains(&0) {
            return Err("invalid_input: transcript path must be absolute");
        }
        // Allow exact transcript paths already verified for a live discovered session of the same harness.
        if self.backend.borrow().live.values().any(|live| {
            live.value.key == key.key && live.binding.transcript.as_deref() == Some(raw)
        }) {
            return Ok(());
        }
        if raw.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            return Err("permission_denied: transcript path must be a .jsonl file inside an agent session directory");
        }
        let normalize = |path: &Path, allow_parent: bool| -> Option<PathBuf> {
            let mut out = PathBuf::new();
            for c in path.components() {
                match c {
                    Component::RootDir => out.push(c.as_os_str()),
                    Component::CurDir => {}
                    Component::ParentDir if allow_parent => { out.pop(); }
                    Component::ParentDir | Component::Prefix(_) => return None,
                    Component::Normal(p) => out.push(p),
                }
            }
            Some(out)
        };
        let candidate = normalize(raw, false).ok_or("invalid_input: invalid transcript path")?;
        // The helper's environment as its startup read it, kept on the tape: a replay judges the path as live did.
        let inputs = self.helper.native().borrow().startup.inputs();
        let variable = |key: &'static str| inputs.input(key, || Ok(std::env::var_os(key))).ok().flatten().filter(|v| !v.is_empty());
        let home = variable("HOME").map(PathBuf::from).unwrap_or_else(|| self.helper.home());
        let env_root = |var: &'static str, default: &str| -> Vec<PathBuf> {
            let mut roots = vec![home.join(default), self.helper.home().join(default)];
            if let Some(val) = variable(var) {
                let p = PathBuf::from(val);
                roots.push(match p.strip_prefix("~") { Ok(rel) => home.join(rel), Err(_) => p });
            }
            roots
        };
        let roots = match key.key.as_str() {
            "claude" => env_root("CLAUDE_CONFIG_DIR", ".claude"),
            "codex" | "nanocodex" => env_root("CODEX_HOME", ".codex"),
            "agy" => vec![home.join(".gemini/antigravity-cli/brain"),self.helper.home().join(".gemini/antigravity-cli/brain")],
            "pi" => env_root("PI_CODING_AGENT_DIR", ".pi/agent"),
            "grok" => env_root("GROK_HOME", ".grok").into_iter().map(|root| root.join("sessions")).collect(),
            _ => return Err("unsupported: unknown transcript harness"),
        };
        for root in roots {
            let Some(norm_root) = normalize(&root, true) else { continue };
            if candidate.starts_with(&norm_root) { return Ok(()) }
        }
        Err("permission_denied: transcript path is outside the agent's session directory")
    }

    fn install(&mut self,target:Destination,params:api::ChatSetupParams,process:Option<api::SshProcess>,then:Option<(api::ChatSetupParams,api::SshProcess)>)->std::io::Result<()> {
        let job=self.helper.native().borrow_mut().source();
        let pending=Installation {target,harness:params.harness.clone(),enabled:params.enabled,before:if params.enabled==Some(false){Vec::new()}else{self.backend.borrow().installation(&params.harness)?},then};
        self.installer.start(job,params,process)?;
        self.installing.insert(job,pending);
        Ok(())
    }

    /// chat.projects' answers, as its worker reads them.
    fn listed(&mut self,out:&mut Out)->std::io::Result<()> {
        for (call,result) in self.projects.step()? {
            out.result(0,call,match result {Ok(value)=>Outcome::Ok(value.encoded()),Err(error)=>Outcome::Error(error.to_string())});
        }
        Ok(())
    }

    fn installed(&mut self,out:&mut Out)->std::io::Result<()> {
        for (job,result) in self.installer.step()? {
            let pending=self.installing.remove(&job).ok_or(std::io::ErrorKind::InvalidData)?;
            let result=result.and_then(|mut value|{self.backend.borrow_mut().installed(&pending.harness,pending.enabled,pending.before,&mut value)?;Ok(value)});
            let target=pending.target;
            // An optional harness is installed only once this helper was told its state (upstream: audit.optional).
            let then=pending.then.filter(|_|!self.cancelled.contains(&job)&&self.allowed(&pending.harness)).filter(|_|result.as_ref()
                .is_ok_and(|value|!value.optional||self.backend.borrow().installs.contains_key(&pending.harness)));
            let result=match then {Some((params,process))=>match self.install(target,params,Some(process),None) {Ok(())=>continue,Err(error)=>Err(error)},None=>result};
            let outcome=if self.cancelled.remove(&job) {Outcome::Error("cancelled".into())}
                else { match result {Ok(value)=>Outcome::Ok(value.encoded()),Err(error)=>Outcome::Error(error.to_string())} };
            match target {
                Destination::App(call)=>out.result(0,call,outcome),
                Destination::Hook(connection)=>{
                    self.backend.borrow_mut().queued(connection);
                    if let Err(error)=self.helper.native().borrow_mut().hooks.reply(connection,install::launched(&pending.harness,outcome))
                        && error.kind()!=std::io::ErrorKind::NotFound {return Err(error)}
                }
            }
        }
        Ok(())
    }

    fn uploaded(&mut self,out:&mut Out)->std::io::Result<()> {
        for (job,result) in self.uploads.step()? {
            let call=self.uploading.remove(&job).ok_or(std::io::ErrorKind::InvalidData)?;
            let outcome=if self.cancelled.remove(&job){Outcome::Error("cancelled".into())}
                else {match result {Ok(value)=>Outcome::Ok(value.encoded()),Err(error)=>Outcome::Error(error.to_string())}};
            out.result(0,call,outcome);
        }
        Ok(())
    }

    fn value(&self, key: &ChatKey) -> (bool, Option<Vec<u8>>) {
        if let ChatKey::Transcript(key)=key {
            return match child(&ChatKey::Transcript(key.clone())) {
                Some(child)=>{let value=self.transcripts.value(key,&child);(value.is_some(),value)},
                None=>(false,None),
            }
        }
        let backend = self.backend.borrow();
        if matches!(key, ChatKey::List) { return (backend.list_ready(), Some(backend.listing().1.to_vec())) }
        if let ChatKey::Catalog(key)=key {
            return match backend.pi.as_ref().and_then(|pi|pi.catalog(key.chat,key.model.as_deref())).or_else(||backend.catalog(key)) {
                Some(catalog)=>(true,Some(catalog.encoded())),None=>(false,None),
            }
        }
        let id = match key {
            ChatKey::Chat(k) => k.chat, ChatKey::Open(k) => k.chat,
            ChatKey::Block(k) => k.chat, ChatKey::Output(k) => k.chat,
            ChatKey::Diff(k) => k.chat, _ => return (false, None),
        };
        let Some(live) = backend.live.get(&id) else { return (true, None) };
        if live.retired&&matches!(key,ChatKey::Chat(_)){return (true,None)}
        let Some(child) = child(key) else { return (false, None) };
        match live.sender.state(&child).and_then(|state| chat::value(&child, state)) {
            Some(chat::Value::Listing(value)) => (true, Some(value.encoded())),
            Some(chat::Value::Records(value)) => (true, Some(value.encoded())),
            // A tool's output or a diff at most `TEXT` bytes, cut where a character ends (a whole one larger than
            // the link carries left the app waiting for it).
            Some(chat::Value::Text(mut value)) => {
                if value.len() > TEXT { let mut at = TEXT; while !value.is_char_boundary(at) { at -= 1 } value.truncate(at); value.push_str("\n[cut: larger than Dispatch shows]"); }
                (true, Some(value.into_bytes()))
            }
            None => (false, None),
        }
    }

    /// Changed values go whole to the app/SSH, in recoverable pieces to a UDP parent.
    fn changed(&mut self, now: u64, out: &mut Out) {
        self.backend.borrow_mut().flush();
        let objects: Vec<u32> = self.opened.keys().copied().collect();
        for object in objects {
            // Over UDP a value's pieces are made only while the link has room for them (pieces wait for the pace, as
            // files do): one that would wait is made on a later pass, from what is there then.
            if out.peer == Peer::Udp && out.budget(crate::surface::Class::Files) == 0 { break }
            let key = self.opened[&object].key.clone();
            // Unchanged since its last value was made (and no row of a list held back is due): nothing to tell.
            let stamp = self.backend.borrow().stamp(&key);
            let opened = &self.opened[&object];
            if stamp.is_some() && opened.made == stamp && opened.due.is_none_or(|due| now < due) { continue }
            // Records and texts wait for their pace; what changed meanwhile is made once it ends (`due` wakes the loop).
            if out.peer != Peer::Udp && let Some(paced) = opened.paced.filter(|&paced| now < paced) {
                self.opened.get_mut(&object).expect("listed above").due = Some(paced);
                continue
            }
            let (made, mut value) = self.value(&key);
            let opened = self.opened.get_mut(&object).expect("listed above");
            // Looked at now, whatever comes of it: left set, a due time in the past would never let the loop wait.
            opened.due = None;
            // An unfinished snapshot was never told: it must not prime the activity window. The next pass looks again.
            if !made { opened.made = None; continue; }
            opened.made = stamp;
            // The list as this client may be told it now: each chat's row at most once per window (0.1.9 agents.activity).
            if let (ChatKey::List, Some(bytes)) = (&opened.key, &value) {
                let (told, due) = opened.window.tell_started(api::ChatList::decode(bytes).expect("encoded by value"), now, &self.backend.borrow().starts());
                (value, opened.due) = (Some(told.encoded()), due);
            }
            if opened.sent.as_ref() == Some(&value) {
                continue;
            }
            opened.version = opened.version.checked_add(1).expect("chat value version exhausted");
            self.version = self.version.max(opened.version);
            let (version, gone) = (opened.version, value.is_none());
            let bytes = value.clone().unwrap_or_default();
            let size = bytes.len() as u64;
            let update = match (&opened.key, child(&opened.key)) {
                (ChatKey::List, _) => api::ChatUpdate::List(api::ChatListState { object, version, list: (!gone).then(|| api::ChatList::decode(&bytes).expect("encoded above")) }),
                (_, Some(Child::Top)) => api::ChatUpdate::Listing(api::ChatListingState { object, version, listing: (!gone).then(|| api::ChatListing::decode(&bytes).expect("encoded above")) }),
                (_, Some(Child::Open | Child::Block(_))) => api::ChatUpdate::Records(api::ChatRecordsState { object, version, records: (!gone).then(|| api::ChatRecords::decode(&bytes).expect("encoded above")) }),
                (ChatKey::Catalog(_), _) => api::ChatUpdate::Catalog(api::ChatCatalogState { object, version, catalog: (!gone).then(|| api::ChatCatalog::decode(&bytes).expect("encoded above")) }),
                (_, Some(Child::Output(_) | Child::Diff(..))) => api::ChatUpdate::Text(api::ChatTextState { object, version, text: (!gone).then(|| String::from_utf8(bytes).expect("a text")) }),
                other => unreachable!("chat.open refused {other:?}"),
            };
            if !matches!(opened.key, ChatKey::List) {
                let paced = matches!(child(&opened.key), Some(Child::Open | Child::Block(_) | Child::Output(_) | Child::Diff(..)));
                opened.paced = (paced && out.peer != Peer::Udp && !gone && size >= PACED).then(|| now + (size * 1000 / PACE).min(PACING));
            }
            opened.sent = Some(value);
            if out.peer == Peer::Udp {
                udp::discard(object, out);
                for piece in self.udp.send(object, opened.key.clone(), update, now) { out.notify(0, &api::Notify::Chat(piece)); }
            } else {
                out.notify(0, &api::Notify::Chat(udp::notification(update).expect("made a whole chat update")));
            }
        }
    }

}

impl Part for Chat {
    #[cfg(feature="local")]
    fn ready(&self,command:u16,_params:&[u8])->bool{![commands::ChatLaunches::ID,commands::ChatSetup::ID,commands::ChatSide::ID].contains(&command)||!self.helper.native().borrow().startup.searching()}
    #[cfg(feature = "local")]
    fn objects(&self) -> usize { self.opened.len() }
    #[cfg(feature = "local")]
    fn new_object(&self, command: u16, params: &[u8]) -> bool {
        command == commands::ChatOpen::ID && api::ChatOpenParams::decode(params)
            .is_some_and(|p| !self.opened.contains_key(&p.object))
    }
    fn id(&self) -> u16 { PART }
    #[cfg(feature = "local")]
    fn owns_release(&self, command:u16, params:&[u8]) -> bool {
        command == commands::ChatClose::ID && api::ChatCloseParams::decode(params)
            .is_some_and(|p| self.opened.contains_key(&p.object))
    }
    #[cfg(feature = "local")]
    fn call(&mut self, call:u64, command:u16, params:&[u8], now:u64, out:&mut Out) {
        if self.closing { return out.error(0,call,"the chat client is closing") }
        let Some(api::Command::Chat(decoded)) = api::Command::read(PART, command, params) else {
            return out.error(0,call,"the params do not read")
        };
        self.udp.timing(&self.helper.timing());
        match command {
            commands::ChatHave::ID..=commands::ChatCancel::ID => {
                let request = udp::requested(decoded).ok().expect("the state commands");
                let object = state::Object::object(&request);
                let (replace,pieces) = self.udp.answer(request,now);
                if replace { udp::discard(object,out); }
                for piece in pieces { out.notify(0,&api::Notify::Chat(piece)); }
            }
            commands::ChatSetup::ID => {
                let params=api::ChatSetupParams::decode(params).expect("decoded above");
                if let Err(error)=self.setup(call,params) {out.error(0,call,error.to_string());}
                return;
            }
            commands::ChatAttachmentPut::ID => {
                let params=api::ChatAttachmentPutParams::decode(params).expect("decoded above");
                if params.bytes.is_empty(){return out.error(0,call,"invalid_input: The attachment is empty")}
                if params.bytes.len() as u64>attachments::LIMIT{return out.error(0,call,"invalid_input: The attachment is too large")}
                let job=self.helper.native().borrow_mut().source();
                if let Err(error)=self.uploads.start(job,params){return out.error(0,call,error.to_string())}
                self.uploading.insert(job,call);return;
            }
            commands::ChatIngest::ID => return out.error(0,call,"native hooks require their authenticated pane endpoint"),
            // 0.1.9 chat.limits.rows: a Pi chat's goes to its bridge (pi.rs Effect::Limits, through dispatch below).
            commands::ChatLimitsRows::ID if api::ChatLimitRowsParams::decode(params).is_some_and(|p|self.backend.borrow().live.get(&p.chat).is_none_or(|live|live.value.key!="pi")) => {
                let params=api::ChatLimitRowsParams::decode(params).expect("decoded above");
                if !self.backend.borrow().live.contains_key(&params.chat) {return out.error(0,call,"not_found: no such chat")}
                return out.result(0,call,Outcome::Unsupported)
            }
            commands::ChatProjects::ID => {
                let params=api::ChatProjectsParams::decode(params).expect("decoded above");
                if let Err(error)=self.projects.start(call,&params){return out.error(0,call,if error.kind()==std::io::ErrorKind::InvalidInput{"invalid_input: limit is 1..200".into()}else{error.to_string()})}
                return;
            }
            commands::ChatOpen::ID => {
                let p = api::ChatOpenParams::decode(params).expect("decoded above");
                if matches!(p.key,ChatKey::Unknown(..)) { return out.result(0,call,Outcome::Unsupported) }
                if let ChatKey::Transcript(key)=&p.key {
                    if let Err(why)=self.transcript_allowed(key){return out.error(0,call,why)}
                    if let Err(error)=self.transcripts.open(key){return out.error(0,call,error.to_string())}
                }else{
                    if let ChatKey::Catalog(key)=&p.key {
                        let mut backend=self.backend.borrow_mut();
                        let pi_allowed=crate::parts::permission::permits(&self.helper.policy(),api::permission_capability_names::AGENT_PI);
                        if backend.live.get(&key.chat).is_some_and(|live|live.value.key=="pi")&&!pi_allowed {
                            return out.error(0,call,"permission_denied: This SSH feature is disabled");
                        }
                        let result=match backend.pi.as_mut().filter(|_|pi_allowed).map_or(Ok(false),|pi|pi.catalog_open(key.chat,now)) {
                            Ok(true)=>Ok(()),Ok(false)=>backend.catalog_open(key,now),Err(error)=>Err(error),
                        };
                        if let Err(error)=result {return out.error(0,call,error.to_string())}
                    }
                    let backend=self.backend.borrow();
                    if !backend.listed&&!matches!(p.key,ChatKey::List){return out.error(0,call,"native chat discovery has not completed")}
                }
                if matches!(p.key,ChatKey::List) {
                    if let Err(error)=self.backend.borrow_mut().list_open(){return out.error(0,call,error.to_string())}
                }
                self.udp.open(p.object);
                udp::discard(p.object,out);
                self.opened.insert(p.object,Opened { key:p.key,version:self.version,sent:None,window:Default::default(),due:None,made:None,paced:None });
            }
            commands::ChatPace::ID => {
                let p=api::ChatPaceParams::decode(params).expect("decoded above");
                if p.ms>crate::pacing::MAX {return out.error(0,call,format!("invalid_input: ms is above {}",crate::pacing::MAX))}
                out.pace.push(crate::pacing::Pace::Interval(p.ms));
                return out.result(0,call,Outcome::Ok(Vec::new()))
            }
            commands::ChatBackground::ID => {
                let p=api::ChatBackgroundParams::decode(params).expect("decoded above");
                // Only an object this connection has open is marked (upstream pacing.rs `background`).
                out.pace.push(crate::pacing::Pace::Background(p.object,p.background&&self.opened.contains_key(&p.object)));
                return out.result(0,call,Outcome::Ok(Vec::new()))
            }
            commands::ChatClose::ID => {
                let p=api::ChatCloseParams::decode(params).expect("decoded above");
                out.pace.push(crate::pacing::Pace::Ended(p.object));
                self.opened.remove(&p.object);
                self.udp.close(p.object);
                udp::discard(p.object,out);
            }
            commands::ChatLaunches::ID => {
                let launches = [("Claude Code","claude"),("Pi","pi"),("Codex","codex"),("Antigravity","agy"),("Grok","grok")]
                    .into_iter().filter(|(_,key)|self.helper.programs.contains(*key)).map(|(label,key)| api::ChatLaunch {
                        key:key.into(),label:label.into(),program:crate::assemble::TYPED.iter()
                            .find(|(_,launch)| *launch == key).map(|(program,_)| (*program).into()),
                    }).collect();
                return out.result(0,call,Outcome::Ok(api::ChatLaunches { launches }.encoded()))
            }
            _ => match self.backend.borrow_mut().dispatch(self.client,call,&decoded,now) {
                Ok(true) => return,
                Ok(false) => return out.error(0,call,"this native harness command is not connected"),
                Err(error) => return out.error(0,call,refusal(&error)),
            },
        }
        let watching=self.opened.values().filter_map(|opened|match &opened.key {ChatKey::Chat(key)=>Some(key.chat),_=>None}).collect();
        if let Err(error)=self.backend.borrow_mut().watch(self.client,watching){return out.error(0,call,error.to_string())}
        self.backend.borrow_mut().clients.get_mut(&self.client).expect("registered client").listing=self.opened.values().any(|opened|matches!(opened.key,ChatKey::List));
        out.result(0,call,Outcome::Ok(Vec::new()));
        self.changed(now,out);
    }
    fn relay(&mut self, envelope: api::Envelope, _now: u64, _out: &mut Out) -> Option<api::Envelope> {
        let keep = self.udp.relay(&envelope);
        // The app's own call on an object (an open, a cancel, a close), or a reply of ours its pause drops: the object's
        // recovery starts afresh.
        if let api::Envelope::Call(c) = &envelope && c.route != 0 && c.part == PART && (!keep || c.call < crate::relay::RESERVED)
            && let Some(object) = api::Command::object(c.part, c.command, &c.params) {
            self.recovering.remove(&(c.route, object));
            self.recoveries.retain(|_, id| *id != (c.route, object));
        }
        keep.then_some(envelope)
    }

    fn heard(&mut self, route: u64, envelope: api::Envelope, _now: u64, out: &mut Out) -> Vec<api::Envelope> {
        // Results here belong to our own recovery calls; app call results bypass the part. Answered, the object's newest
        // reply that waited goes.
        if let api::Envelope::Result(r) = &envelope {
            if let Some(id) = self.recoveries.remove(&r.call) && let Some((open, queued)) = self.recovering.get_mut(&id) {
                *open = open.saturating_sub(1);
                if let Some(command) = queued.take() {
                    let call = out.call(route, PART, command.id().1, command.encoded());
                    *open += 1;
                    self.recoveries.insert(call, id);
                }
            }
            return Vec::new()
        }
        let api::Envelope::Notify(n) = &envelope else { return vec![envelope] };
        let Some(api::Notify::Chat(value)) = api::Notify::read(n.part, n.notify, &n.data) else { return vec![envelope] };
        let Ok(piece) = udp::carried(value) else { return vec![envelope] };
        let update = self.udp.receive(route, piece);
        for (route, command) in self.udp.reply() {
            let (part, id) = command.id();
            let Some(object) = api::Command::object(part, id, &command.encoded()) else { continue };
            let (open, queued) = self.recovering.entry((route, object)).or_default();
            if *open >= crate::relay::RECOVERIES { *queued = Some(command); } else {
                let call = out.call(route, PART, id, command.encoded());
                *open += 1;
                self.recoveries.insert(call, (route, object));
            }
        }
        let update = match update.and_then(udp::notification) {
            Some(mut value) => match hosted(&value) {
                Ok(()) => { filter_forms(&mut value); Some(value) },
                Err(why) => { out.fault(route, format!("the host's chat value: {why}")); None }
            },
            None => None,
        };
        update.into_iter().map(|value| {
            let value = api::Notify::Chat(value);
            let (part, notify) = value.id();
            api::Envelope::Notify(api::EnvelopeNotify { route, part, notify, data: value.encoded() })
        }).collect()
    }


    fn deadline(&self,now:u64)->Option<u64> {
        #[cfg(feature="local")]
        { return self.udp.deadline().into_iter().chain(self.backend.borrow().queue_deadline(now)).chain(self.backend.borrow().sides.deadline()).chain(self.backend.borrow().codex.as_ref().and_then(codex::Codex::deadline)).chain(self.backend.borrow().pi.as_ref().and_then(pi::Pi::deadline)).chain(self.backend.borrow().grok.as_ref().and_then(grok::discovery::Discovery::deadline)).chain(self.backend.borrow().controls.values().filter(|control|!control.waiting).map(|control|control.next).min()).chain(self.backend.borrow().guards.values().filter_map(|deadline|*deadline).min()).chain(self.backend.borrow().expires.values().copied().min()).chain(self.backend.borrow().written.values().filter_map(|write|write.wait).min()).chain(self.backend.borrow().stall()).chain((!self.backend.borrow().settled().is_empty()).then_some(now)).chain(self.backend.borrow().claude_limits.values().map(|reading|reading.deadline).min()).chain(self.backend.borrow().agy.as_ref().and_then(|agy|agy.worker.deadline())).chain(self.backend.borrow().claude.as_ref().and_then(|claude|claude.deadline())).chain({let backend=self.backend.borrow();backend.subagents.as_ref().and_then(|reader|reader.deadline(&backend.claude_running()))}).chain(self.transcripts.deadline(now)).chain(self.backend.borrow().history.as_ref().and_then(|history|history.deadline(now))).chain(self.backend.borrow().summaries.as_ref().and_then(|summaries|summaries.deadline(now))).chain(self.opened.values().filter_map(|opened|opened.due).min()).min() }
        #[cfg(not(feature="local"))]
        self.udp.deadline()
    }
    #[cfg(feature="local")]
    fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)> {
        let mut descriptors:Vec<_>=self.backend.borrow().codex.as_ref().map_or(Vec::new(),codex::Codex::descriptors);
        if let Some(agy)=&self.backend.borrow().agy { descriptors.extend(agy.worker.descriptors()); }
        if let Some(grok)=&self.backend.borrow().grok { descriptors.extend(grok.worker.descriptors()); }
        descriptors.extend(self.backend.borrow().subagents.iter().flat_map(claude::subagents::Reader::descriptors));
        descriptors.extend(self.backend.borrow().usages.values().filter_map(|usage|usage.worker.descriptor()));
        descriptors.extend(self.backend.borrow().claude.as_ref().map_or(Vec::new(),claude::discovery::Discovery::descriptors));
        descriptors.extend(self.backend.borrow().sides.descriptors());
        descriptors.extend(self.backend.borrow().preparation_descriptors());
        descriptors.extend(self.backend.borrow().queue_descriptors());
        descriptors.extend(self.installer.descriptors());
        descriptors.extend(self.projects.descriptors());
        descriptors.extend(self.uploads.descriptors());
        descriptors.extend(self.backend.borrow().pi.as_ref().map_or(Vec::new(),pi::Pi::descriptors));
        descriptors.extend(self.transcripts.descriptors());
        descriptors.extend(self.backend.borrow().history.as_ref().map_or(Vec::new(),transcript::Manager::descriptors));
        descriptors.extend(self.backend.borrow().summaries.as_ref().map_or(Vec::new(),transcript::Manager::descriptors));
        descriptors.into_iter().map(|(fd,write)|(fd,true,write)).collect()
    }
    #[cfg(feature="local")]
    fn cancel(&mut self,call:u64,_now:u64,_out:&mut Out)->bool {
        if let Some(job)=self.uploading.iter().find_map(|(&job,&id)|(id==call).then_some(job)) {
            self.uploads.cancel(job);self.cancelled.insert(job);return true;
        }
        let side=self.backend.borrow().requests.iter().find_map(|(&id,(owner,request,_))|(*owner==self.client&&*request==call).then_some(id));
        if let Some(id)=side{let mut backend=self.backend.borrow_mut();match backend.cancel(Some(id)){Ok(true)=>return true,Err(error)=>{self.failure.get_or_insert(error);return true},Ok(false)=>{}}if backend.sides.cancel(id).unwrap_or(false){backend.requests.remove(&id);return true}}
        if self.projects.cancel(call){return true}
        let job=self.installing.iter().find_map(|(&job,target)|matches!(target.target,Destination::App(id) if id==call).then_some(job));
        if let Some(job)=job {self.installer.cancel(job);self.cancelled.insert(job);true} else {false}
    }
    #[cfg(feature = "local")]
    fn step(&mut self,now:u64,_ready:&[(bool,bool)],out:&mut Out)->std::io::Result<()> {
        self.udp.timing(&self.helper.timing());
        self.incoming(now)?;
        self.installed(out)?;
        self.listed(out)?;
        self.uploaded(out)?;
        self.transcripts.step(now)?;
        self.backend.borrow_mut().step(now)?;
        // A chat that came to need the user (a dialog, an approval): its terminal follows a while (view::Shown).
        let needs=self.backend.borrow().needs();
        {let native=self.helper.native();let mut native=native.borrow_mut();for (pane,why) in &needs {if self.needs.get(pane)!=Some(why){native.shown.follow(*pane,now);}}}
        self.needs=needs;
        self.changed(now,out);
        let replies=self.backend.borrow_mut().clients.get_mut(&self.client).map(|client|std::mem::take(&mut client.replies)).unwrap_or_default();
        for (call,outcome) in replies { out.result(0,call,outcome); }
        for piece in self.udp.poll(now) { out.notify(0,&api::Notify::Chat(piece)); }
        Ok(())
    }
    #[cfg(feature="local")]
    fn reduce(&mut self,call:u64,removed:&[String],phase:crate::parts::Reduction,now:u64,out:&mut Out)->std::io::Result<bool> {
        let mut done=true;
        let installs=removed.iter().any(|capability|capability==crate::parts::permission::required("installation.install"));
        if installs {
            if self.reduction.is_none_or(|(id,_)|id!=call){self.reduction=Some((call,false));}
            if !self.reduction.unwrap().1 {
                self.cancelled.extend(self.installing.keys().copied());
                self.installer.close();
                let result=self.installed(out);drained(&mut self.failure,result.map(|()|true));
                let finished=drained(&mut self.failure,self.installer.finish());done&=finished;
                if finished && matches!(phase,crate::parts::Reduction::Release) {
                    self.installer=install::Installer::new(self.helper.clone());
                    self.reduction=Some((call,true));
                }
            }
        }
        if removed.iter().any(|capability|capability==crate::parts::permission::required("attachments.put")) {
            if self.uploadreduction.is_none_or(|(id,_)|id!=call){self.uploadreduction=Some((call,false));}
            if !self.uploadreduction.unwrap().1 {
                self.cancelled.extend(self.uploading.keys().copied());self.uploads.close();
                let result=self.uploaded(out);drained(&mut self.failure,result.map(|()|true));
                let finished=drained(&mut self.failure,self.uploads.finish());done&=finished;
                if finished && matches!(phase,crate::parts::Reduction::Release) {
                    self.uploads=attachments::Uploads::new(attachments::root(&self.helper.storage()),self.helper.tape(),format!("chat/{}/uploads",self.client));
                    self.uploadreduction=Some((call,true));
                }
            }
        }
        let inspect_revoked=removed.iter().any(|capability|capability==crate::parts::permission::required("chat.open"));
        let pi_revoked=removed.iter().any(|capability|capability==api::permission_capability_names::AGENT_PI);
        if inspect_revoked {
            let objects:Vec<u32>=self.opened.keys().copied().collect();
            for object in objects {
                self.opened.remove(&object);
                self.udp.close(object);
                udp::discard(object,out);
            }
            if let Some(client)=self.backend.borrow_mut().clients.get_mut(&self.client){client.listing=false;}
            let _=self.backend.borrow_mut().watch(self.client,BTreeSet::new());
            if self.inspectreduction.is_none_or(|(id,_)|id!=call){self.inspectreduction=Some((call,false));}
            if !self.inspectreduction.unwrap().1 {
                self.transcripts.close();
                self.projects.close();
                let t_step=self.transcripts.step(now).map(|_|true);drained(&mut self.failure,t_step);
                let p_step=self.listed(out).map(|()|true);drained(&mut self.failure,p_step);
                let finished=drained(&mut self.failure,self.transcripts.finish())&drained(&mut self.failure,self.projects.finish());
                done&=finished;
                if finished && matches!(phase,crate::parts::Reduction::Release) {
                    let _=self.transcripts.resume();
                    self.projects=projects::Projects::new(self.helper.tape(),format!("chat/{}/projects",self.client),self.helper.home());
                    self.inspectreduction=Some((call,true));
                }
            }
        } else if pi_revoked {
            let pi_objects:Vec<u32>=self.opened.iter().filter(|(_,opened)|match &opened.key {
                ChatKey::Transcript(k)=>k.key=="pi",
                ChatKey::Chat(k)=>self.backend.borrow().live.get(&k.chat).is_some_and(|l|l.value.key=="pi"),
                ChatKey::Catalog(k)=>self.backend.borrow().live.get(&k.chat).is_some_and(|l|l.value.key=="pi"),
                _=>false,
            }).map(|(&o,_)|o).collect();
            for object in pi_objects {
                self.opened.remove(&object);
                self.udp.close(object);
                udp::discard(object,out);
            }
            let keep:BTreeSet<_>=self.opened.values().filter_map(|o|match &o.key {ChatKey::Transcript(k)=>Some(transcript::Key::from(k)),_=>None}).collect();
            self.transcripts.retain(&keep);
        }
        done&=match self.backend.borrow_mut().reduce(self.client,call,removed,phase,now) {
            Ok(done)=>done,Err(error)=>{self.failure.get_or_insert(error);false},
        };
        if !done{return Ok(false)}
        self.failure.take().map_or(Ok(true),Err)
    }
    #[cfg(feature="local")]
    fn close(&mut self,reason:crate::parts::Close,now:u64,out:&mut Out)->std::io::Result<bool> {
        self.closing=true;
        self.backend.borrow_mut().queue_left(self.client);
        if let Some(client)=self.backend.borrow_mut().clients.get_mut(&self.client){client.listing=false;}
        let watching=self.backend.borrow_mut().watch(self.client,BTreeSet::new());drained(&mut self.failure,watching.map(|()|true));
        if matches!(reason,crate::parts::Close::End)&&let Some(codex)=&mut self.backend.borrow_mut().codex {codex.seal_discovery()}
        if matches!(reason,crate::parts::Close::End)&&let Some(agy)=&mut self.backend.borrow_mut().agy {agy.seal()}
        if matches!(reason,crate::parts::Close::End)&&let Some(grok)=&mut self.backend.borrow_mut().grok {grok.seal()}
        if matches!(reason,crate::parts::Close::End)&&let Some(claude)=&mut self.backend.borrow_mut().claude {claude.seal()}
        if matches!(reason,crate::parts::Close::End)&&let Some(pi)=&mut self.backend.borrow_mut().pi {pi.seal()}
        self.cancelled.extend(self.uploading.keys().copied());self.uploads.close();
        self.transcripts.close();
        self.cancelled.extend(self.installing.keys().copied());self.installer.close();
        self.projects.close();
        for result in [self.uploaded(out),self.transcripts.step(now).map(|_|()),self.incoming(now),self.installed(out),self.listed(out)] {
            drained(&mut self.failure,result.map(|()|true));
        }
        let mut done=true;
        for result in [self.uploads.finish(),self.transcripts.finish(),self.installer.finish(),self.projects.finish()] {
            done&=drained(&mut self.failure,result);
        }
        if !done{return Ok(false)}
        if !drained(&mut self.failure,self.backend.borrow_mut().queue_release(self.client,now)){return Ok(false)}
        if matches!(reason,crate::parts::Close::End) {
            let mut backend=self.backend.borrow_mut();
            drained(&mut self.failure,backend.retire().map(|()|true));
            drained(&mut self.failure,backend.step(now).map(|()|true));
            if !backend.delivered() && self.failure.is_none(){return Ok(false)}
            if !drained(&mut self.failure,backend.preparation_finished()){return Ok(false)}
            if let Some(history)=&mut backend.history {
                if !drained(&mut self.failure,history.finish()){return Ok(false)}
            }
            if let Some(summaries)=&mut backend.summaries {
                if !drained(&mut self.failure,summaries.finish()){return Ok(false)}
            }
            if let Some(agy)=&mut backend.agy {if !drained(&mut self.failure,agy.close()){return Ok(false)}}
            if let Some(grok)=&mut backend.grok {if !drained(&mut self.failure,grok.close()){return Ok(false)}}
            if let Some(reader)=&mut backend.subagents {if !drained(&mut self.failure,reader.finish()){return Ok(false)}}
            for usage in backend.usages.values_mut() {if !drained(&mut self.failure,usage.worker.finish()){return Ok(false)}}
            if let Some(claude)=&mut backend.claude {
                let finished=match claude.finished(){Ok(done)=>done,Err(error)=>{self.failure.get_or_insert(error);false}};
                if !finished{return Ok(false)}
            }
            if let Some(pi)=&mut backend.pi {if !drained(&mut self.failure,pi.close()){return Ok(false)}}
            if !backend.sides.finished(){return Ok(false)}
            if let Some(codex)=&mut backend.codex {
                let began=match codex.begin_close(){Ok(())=>true,Err(error)=>{self.failure.get_or_insert(error);false}};
                let finished=match codex.finished(){Ok(done)=>done,Err(error)=>{self.failure.get_or_insert(error);false}};
                if !began || !finished {return Ok(false)}
            }
            let events=match backend.codex.as_mut().map_or(Ok(Vec::new()),codex::Codex::end) {Ok(events)=>events,Err(error)=>{self.failure.get_or_insert(error);Vec::new()}};
            for event in events {
                if let Some((id,outcome))=backend.receive(event)
                    && let Some((client,call,_))=backend.requests.remove(&id)
                    && let Some(client)=backend.clients.get_mut(&client) {
                        client.replies.push_back((call,outcome));
                    }
            }
            drained(&mut self.failure,backend.step(now).map(|()|true));
            if (!backend.requests.is_empty()||!backend.written.is_empty()) && self.failure.is_none() {return Ok(false)}
        }
        self.failure.take().map_or(Ok(true),Err)
    }
    fn end(&mut self,_now:u64) {
        #[cfg(feature="local")]
        { self.closing=true; let mut backend=self.backend.borrow_mut();backend.queue_left(self.client);backend.clients.remove(&self.client);backend.reductions.remove(&self.client); }
        self.udp=Default::default();
    }
}
