//! Current typed Git work. The worker owns each read from config scan through child reaping.
use std::{collections::BTreeMap,ffi::OsString,io::{self,Read},os::unix::ffi::OsStrExt,path::{Path,PathBuf},process::Command,sync::{Arc,RwLock},time::{Duration,Instant}};
#[path="observed.rs"] mod observed;
#[path="../files/work.rs"] mod work;
#[path="policy.rs"] mod policy;
#[path="trusted.rs"] mod trusted;
include!("command.rs");

pub(super) enum Request { Branch(PathBuf), Run{path:PathBuf,args:Vec<String>,limit:u64} }
pub(super) enum Answer { Branch(Option<String>), Run(git::GitResult) }
pub(super) struct Error {pub code:&'static str,pub message:String}
pub(super) struct Event {pub call:u64,pub result:Result<Answer,Error>}
pub(super) struct Native {work:work::Worker<Event>,calls:BTreeMap<u64,crate::collect::Stop>,serial:u64,tape:crate::tape::Tape,section:String,access:Arc<RwLock<()>>,source:Arc<dyn super::source::Io>,events:Vec<Event>,closing:bool,close_error:Option<io::Error>}
impl Native {
    pub fn new(tape:crate::tape::Tape,section:String,access:Arc<RwLock<()>>,source:Arc<dyn super::source::Io>)->io::Result<Self>{Ok(Self{work:work::Worker::new(1,16,tape.clone(),format!("{section}/worker"))?,calls:BTreeMap::new(),serial:0,tape,section,access,source,events:Vec::new(),closing:false,close_error:None})}
    pub fn descriptor(&self)->Option<(crate::io::Descriptor,bool)>{self.work.descriptor()}
    pub fn run(&mut self,request:Request)->u64{
        assert!(!self.closing,"a closing Git worker cannot admit another read");
        self.serial+=1;let call=self.serial;let stop=match crate::collect::Stop::new(self.tape.clone(),format!("{}/stop/{call}",self.section)){Ok(stop)=>stop,Err(error)=>{self.events.push(Event{call,result:Err(native_error(error))});return call}};let worker_stop=stop.clone();let tape=self.tape.clone();let section=self.section.clone();let access=self.access.clone();let source=self.source.clone();
        match self.work.submit(call,move ||Event{call,result:recorded(request,&tape,&section,&access,&worker_stop,source)}){Ok(())=>{self.calls.insert(call,stop);},Err(_)=>self.events.push(Event{call,result:Err(native_error(io::ErrorKind::WouldBlock.into()))})}call
    }
    pub fn repository(&self, root: &Path, done: &[git::GitResult]) -> git::Read {
        let logical = self.source.logical(root);
        match git::repository(logical.to_str().expect("git.open took UTF-8"), done) {
            git::Read::At(path, runs) => git::Read::At(self.source.physical(root, Path::new(&path)).to_str().expect("a Git path is UTF-8").into(), runs),
            next => next,
        }
    }
    pub fn pending(&self)->bool{!self.events.is_empty()}
    pub fn drain(&mut self)->io::Result<Vec<Event>>{let mut events=std::mem::take(&mut self.events);self.work.drain(|done|{self.calls.remove(&done.id);if let Some(event)=done.value{events.push(event)}})?;Ok(events)}
    pub fn cancel(&mut self,id:u64){if let Some(stop)=self.calls.remove(&id){stop.cancel()}}
    pub fn clear(&mut self){for (_,stop) in std::mem::take(&mut self.calls){stop.cancel()}}
    pub fn close(&mut self)->io::Result<bool>{
        self.closing=true;self.clear();self.events.clear();self.work.close()?;
        // Native effects have already recorded their real observations. Retain the worker owner through EOF.
        if let Err(error)=self.work.drain_with(|_,_|{}){self.close_error.get_or_insert(error);}
        match self.work.finish(){Ok(false)=>Ok(false),Ok(true)=>self.close_error.take().map_or(Ok(true),Err),Err(error)=>Err(error)}
    }
}
impl Drop for Native {fn drop(&mut self){self.clear()}}
fn recorded(request:Request,tape:&crate::tape::Tape,section:&str,access:&RwLock<()>,stop:&crate::collect::Stop,source:Arc<dyn super::source::Io>)->Result<Answer,Error>{
    let root=match &request {Request::Branch(path)|Request::Run{path,..}=>path.clone()};
    let raw=observed::Raw{tape:tape.clone(),section:section.into(),source,root,cancel:stop.descriptor()};
    match request{Request::Branch(path)=>Ok(Answer::Branch(branch(&path,&raw))),Request::Run{path,args,limit}=>execute(&path,&args,limit,access,stop,&raw)}
}
fn native_error(error:io::Error)->Error{let (code,message)=match error.kind(){
    io::ErrorKind::WouldBlock=>("busy","too many git commands are waiting on this host".into()),
    io::ErrorKind::NotFound=>("unsupported","git is not installed on this host".into()),
    io::ErrorKind::NotConnected=>("offline",error.to_string()),io::ErrorKind::InvalidInput=>("invalid_request",error.to_string()),io::ErrorKind::Unsupported=>("unsupported",error.to_string()),_ =>("io",error.to_string())
};Error{code,message}}
fn programs(settings:&Settings,verify:bool,signers:Option<&str>,raw:&observed::Raw)->io::Result<(PathBuf,Vec<String>,Option<PathBuf>)>{
    let (_,path)=environment(settings);let git=raw.trusted("git",&path,false)?.ok_or(io::ErrorKind::NotFound)?;
    if !verify{return Ok((git,Vec::new(),None))}let signs=path.into_iter().chain(SIGNING.iter().map(PathBuf::from)).collect::<Vec<_>>();
    let found=["gpg","ssh-keygen"].into_iter().map(|name|Ok((name.into(),raw.trusted(name,&signs,true)?))).collect::<io::Result<Vec<_>>>()?.into_iter().filter_map(|(name,path)|Some((name,path?))).collect();
    let wrapper=raw.image()?;let (arguments,gpg)=signing(&found,signers,wrapper.as_deref());Ok((git,arguments,gpg))
}
fn collect(settings:&Settings,program:&Path,path:&Path,args:&[&str],filters:&[String],extra:&[String],limit:usize,stop:&crate::collect::Stop,raw:&observed::Raw)->io::Result<crate::collect::Ran>{
    raw.collect(command(settings,program,path,filters,extra,args),settings.deadline,limit,ERRORS,stop)
}
fn execute(path:&Path,args:&[String],limit:u64,access:&RwLock<()>,stop:&crate::collect::Stop,raw:&observed::Raw)->Result<Answer,Error>{
    if !path.is_absolute()||path.as_os_str().as_bytes().contains(&0){return Err(native_error(io::ErrorKind::InvalidInput.into()))}
    let end=policy::allowed(args).map_err(|message|Error{code:"invalid_request",message})?;
    let _access=access.try_read().map_err(|_|native_error(io::ErrorKind::WouldBlock.into()))?;
    let settings=Settings{environment:Some(raw.environment().map_err(native_error)?),..Settings::default()};let limit=if limit==0{DEFAULT}else{limit.min(CAP)} as usize;
    let result=(||->io::Result<git::GitResult>{
        let (program,_,_)=programs(&settings,false,None,raw)?;let mut signers=None;
        if args[0]=="verify-commit"{for file in configurations(&settings){if raw.kind(&file).unwrap_or(0)!=1{continue}let filename=file.to_string_lossy();let ran=collect(&settings,&program,path,&["config","--file",&filename,"--includes","--path","--get","gpg.ssh.allowedSignersFile"],&[],&[],64<<10,stop,raw)?;
            let value=String::from_utf8_lossy(&ran.stdout).trim().to_owned();if ran.status.code()==Some(0)&&Path::new(&value).is_absolute()&&!value.contains('\n'){signers=Some(value);break}
        }}
        let probe=collect(&settings,&program,path,&["config","-z","--name-only","--get-regexp",FILTERS],&[],&[],64<<10,stop,raw)?;
        if probe.truncated{return Err(io::Error::new(io::ErrorKind::Unsupported,"the repository's configuration names more filters than the helper reads"))}
        if !matches!(probe.status.code(),Some(0|1)){return Ok(answer(probe,limit,end))}
        let mut filters=Vec::new();for key in probe.stdout.split(|b|*b==0).filter(|k|!k.is_empty()){
            let key=String::from_utf8_lossy(key);let Some((name,_))=key.strip_prefix("filter.").and_then(|s|s.rsplit_once('.'))else{continue};
            if name.contains(['=','\u{fffd}']){return Err(io::Error::new(io::ErrorKind::Unsupported,format!("the repository's filter {name:?} cannot be turned off, so git does not run")))}if !filters.iter().any(|known|known==name){filters.push(name.to_owned())}
        }
        let verify=args[0]=="verify-commit";let (program,mut extra,gpg)=programs(&settings,verify,signers.as_deref(),raw)?;
        if args[0]=="status"&&let Some(file)=excludes(&settings,&program,path,stop,raw)?{extra.extend(["-c".to_owned(),format!("core.excludesFile={file}")]);}
        let args=args.iter().map(String::as_str).collect::<Vec<_>>();
        let mut command=command(&settings,&program,path,&filters,&extra,&args);if let Some(gpg)=gpg{command.env(crate::gpg::PROGRAM,gpg);}
        let ran=raw.collect(command,settings.deadline,limit,ERRORS,stop)?;
        if verify{let mut output=String::from_utf8_lossy(&ran.stderr).into_owned();output.push_str(&String::from_utf8_lossy(&ran.stdout));Ok(git::GitResult{status:ran.status.code().unwrap_or(-1),output,truncated:false})}else{Ok(answer(ran,limit,end))}
    })();
    match result{Ok(result)=>Ok(Answer::Run(result)),Err(e) if e.kind()==io::ErrorKind::TimedOut=>Ok(Answer::Run(git::GitResult{status:-1,output:format!("git took longer than {} s",settings.deadline.as_secs()),truncated:false})),Err(e)=>Err(native_error(e))}
}
/// The ignore list of the user's own that `status` leaves files out by (`core.excludesFile`), as git itself resolves it
/// for this repository: its includes, and the repository's own setting over the user's. Only this value of the user's
/// configuration reaches a command: an ignore list holds patterns, never a program. Git's default list
/// (`~/.config/git/ignore`) needs no setting. None: not set, or not a path to hand on.
fn excludes(settings:&Settings,program:&Path,path:&Path,stop:&crate::collect::Stop,raw:&observed::Raw)->io::Result<Option<String>>{
    let raw=raw.on("excludes");
    // Recordings from before the helper asked have none of this.
    if raw.tape.replaying()&&!raw.tape.holds(&raw.section){return Ok(None)}
    if !configurations(settings).iter().any(|file|raw.kind(file).unwrap_or(0)==1){return Ok(None)}
    let mut command=command(settings,program,path,&[],&[],&["config","-z","--path","--get","core.excludesFile"]);
    // `config` runs nothing it reads, but every git writes the traces its user's configuration names.
    command.env_remove("GIT_CONFIG_GLOBAL");
    for trace in ["GIT_TRACE2","GIT_TRACE2_EVENT","GIT_TRACE2_PERF"]{command.env(trace,"0");}
    let ran=raw.collect(command,settings.deadline,64<<10,ERRORS,stop)?;
    if ran.truncated||ran.status.code()!=Some(0){return Ok(None)}
    Ok(ran.stdout.strip_suffix(b"\0").and_then(|value|std::str::from_utf8(value).ok()).filter(|value|Path::new(value).is_absolute()).map(str::to_owned))
}
const FILTERS:&str=r"^filter\..*\.(clean|process|smudge)$";
#[cfg(test)]
mod signing_tests {
    use super::*;

    #[test]
    fn a_signature_check_runs_only_the_programs_the_helper_trusts() {
        let found = BTreeMap::from([("gpg".into(), PathBuf::from("/trusted/gpg")),
            ("ssh-keygen".into(), PathBuf::from("/trusted/ssh-keygen"))]);
        let wrapper = Path::new("/trusted/dispatch-helper");
        let (config, gpg) = signing(&found, None, Some(wrapper));
        assert_eq!(gpg.as_deref(), Some(Path::new("/trusted/gpg")));
        assert!(config.contains(&"gpg.program=/trusted/dispatch-helper".into()));
        assert!(config.contains(&"gpg.openpgp.program=/trusted/dispatch-helper".into()));
        assert!(config.contains(&"gpg.ssh.program=/trusted/ssh-keygen".into()));
        assert!(config.contains(&"gpg.ssh.allowedSignersFile=/dev/null".into()));
        assert!(config.contains(&"gpg.x509.program=/nonexistent".into()));
        let (config, _) = signing(&found, Some("/Users/me/.ssh/allowed_signers"), Some(wrapper));
        assert!(config.contains(&"gpg.ssh.allowedSignersFile=/Users/me/.ssh/allowed_signers".into()));
        for wrapper in [None, Some(Path::new("relative/dispatch-helper"))] {
            let (config, gpg) = signing(&found, None, wrapper);
            assert_eq!(gpg, None);
            assert!(config.contains(&"gpg.program=/nonexistent".into()));
        }
        let (config, gpg) = signing(&BTreeMap::new(), None, Some(wrapper));
        assert_eq!(gpg, None);
        assert!(config.contains(&"gpg.program=/nonexistent".into()));
    }

    #[test]
    fn a_deleted_helper_image_cannot_be_a_verifier() {
        struct Image(PathBuf);
        impl super::super::source::Io for Image {
            fn call(&self, _: &Path, operation: &str, _: &[u8], _: std::os::fd::RawFd,
                live: Box<dyn FnOnce() -> io::Result<Vec<u8>> + '_>) -> io::Result<Vec<u8>> {
                if operation == "image" { return Ok(crate::value::bytes(self.0.as_os_str().as_bytes()).encoded()); }
                live()
            }
        }
        let stop = crate::collect::Stop::new(Default::default(), "gpg-image".into()).unwrap();
        let executable = std::env::current_exe().unwrap();
        for (image, expected) in [(executable.clone(), Some(executable.clone())),
            (PathBuf::from(format!("{} (deleted)", executable.display())), None),
            (PathBuf::from("relative/dispatch-helper"), None)] {
            let raw = observed::Raw { tape: Default::default(), section: "gpg-image".into(),
                source: Arc::new(Image(image)), root: "/".into(), cancel: stop.descriptor() };
            assert_eq!(raw.image().unwrap(), expected);
        }
    }
}
fn configurations(settings:&Settings)->Vec<PathBuf>{let (environment,_)=environment(settings);let Some(home)=environment.iter().find(|(name,_)|name.as_encoded_bytes()==b"HOME").map(|(_,value)|PathBuf::from(value)).filter(|p|p.is_absolute())else{return Vec::new()};vec![home.join(".gitconfig"),home.join(".config/git/config")]}
fn answer(ran:crate::collect::Ran,limit:usize,end:u8)->git::GitResult{
    if ran.truncated||ran.status.code()==Some(0){let text=String::from_utf8_lossy(&ran.stdout);let cut=ran.truncated||text.len()>limit;let output=if cut{let window=&text.as_bytes()[..text.len().min(limit)];let len=window.iter().rposition(|b|*b==end).map_or(0,|i|i+1);text[..len].to_owned()}else{text.into_owned()};return git::GitResult{status:0,output,truncated:cut}}
    let mut output=String::from_utf8_lossy(&ran.stderr).into_owned();let status=ran.status.code().unwrap_or_else(||{if output.is_empty(){output="git was stopped by a signal".into()}-1});git::GitResult{status,output,truncated:false}
}
fn branch(path:&Path,raw:&observed::Raw)->Option<String>{
    fn space(c:char)->bool{c.is_whitespace()||c=='\u{200b}'}
    fn name(head:&str)->Option<String>{let branch=head.trim_matches(space).strip_prefix("ref: refs/heads/")?;(!branch.is_empty()&&branch.len()<=1024&&!branch.chars().any(|c|space(c)||c.is_control()||matches!(c,
        '\u{ad}'|'\u{600}'..='\u{605}'|'\u{61c}'|'\u{6dd}'|'\u{70f}'|'\u{890}'..='\u{891}'|'\u{8e2}'|'\u{180e}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{2064}'|'\u{2066}'..='\u{206f}'|'\u{feff}'|'\u{fff9}'..='\u{fffb}'|'\u{110bd}'|'\u{110cd}'|'\u{13430}'..='\u{1343f}'|'\u{1bca0}'..='\u{1bca3}'|'\u{1d173}'..='\u{1d17a}'|'\u{e0001}'|'\u{e0020}'..='\u{e007f}'
    ))).then(||branch.to_owned())}
    fn normalize(path:&Path)->PathBuf{let mut result=PathBuf::new();for p in path.components(){match p{std::path::Component::ParentDir=>{result.pop();},std::path::Component::CurDir=>{},_=>result.push(p.as_os_str())}}result}
    let mut root=normalize(path);for _ in 0..64{
        if let Some(head)=raw.file(&root.join(".git/HEAD")).ok().flatten(){return name(&head)}
        if let Some(marker)=raw.file(&root.join(".git")).ok().flatten(){
            let link=marker.trim_matches(space).strip_prefix("gitdir: ")?.trim_matches(|c|space(c)&&!matches!(c,'\n'|'\r'|'\u{b}'|'\u{c}'|'\u{85}'|'\u{2028}'|'\u{2029}'));
            if link.is_empty()||link.contains(['\n','\r','\u{b}','\u{c}','\u{85}','\u{2028}','\u{2029}']){return None}return raw.file(&normalize(&root.join(link)).join("HEAD")).ok().flatten().as_deref().and_then(name)
        }
        if raw.kind(&root.join(".git")).unwrap_or(0)==2{return None}if !root.pop(){return None}
    }None
}
/// The user's ignore list (`excludes`), with real git on a repository and a home of the test's own.
#[cfg(test)]
mod excludes_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The home `status` runs with.
    struct Home(PathBuf);
    impl super::super::source::Io for Home {
        fn call(&self, _: &Path, operation: &str, _: &[u8], _: std::os::fd::RawFd,
            live: Box<dyn FnOnce() -> io::Result<Vec<u8>> + '_>) -> io::Result<Vec<u8>> {
            if operation != "environment" { return live(); }
            let entry = |name: &str, value: &[u8]| crate::value::list(vec![crate::value::bytes(name.as_bytes()), crate::value::bytes(value)]);
            let path = std::env::var_os("PATH").unwrap();
            Ok(crate::value::list(vec![entry("PATH", path.as_bytes()), entry("HOME", self.0.as_os_str().as_bytes())]).encoded())
        }
    }

    /// A folder with a repository (`api`, three untracked files) and a home without configuration.
    struct Scene(PathBuf);
    impl Drop for Scene { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    impl Scene {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("dispatch-helper-{}-excludes-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for folder in ["api", "home"] { std::fs::create_dir_all(root.join(folder)).unwrap(); }
            let scene = Self(root);
            assert!(scene.git(&["init", "-q", "-b", "main"]));
            for file in ["AGENTS.md", "build.log", "notes.txt"] { scene.write(&format!("api/{file}"), ""); }
            scene
        }
        fn git(&self, args: &[&str]) -> bool {
            Command::new("git").arg("-C").arg(self.0.join("api")).args(args).env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null").status().unwrap().success()
        }
        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        /// What `status` lists on `tape`: `?` untracked, `!` ignored.
        fn status(&self, tape: &crate::tape::Tape) -> Vec<String> {
            let args = ["status", "--porcelain=v2", "-z", "--untracked-files=all", "--ignored=matching"].map(str::to_owned).to_vec();
            let request = Request::Run { path: self.0.join("api"), args, limit: 0 };
            let stop = crate::collect::Stop::new(Default::default(), "excludes".into()).unwrap();
            match recorded(request, tape, "git", &RwLock::new(()), &stop, Arc::new(Home(self.0.join("home")))) {
                Ok(Answer::Run(ran)) if ran.status == 0 => ran.output.split_terminator('\0').map(str::to_owned).collect(),
                Ok(Answer::Run(ran)) => panic!("git ended with {}: {}", ran.status, ran.output),
                Ok(Answer::Branch(_)) => unreachable!("a run was asked"),
                Err(error) => panic!("{}: {}", error.code, error.message),
            }
        }
    }

    const ALL: [&str; 3] = ["? AGENTS.md", "? build.log", "? notes.txt"];

    #[test]
    fn a_status_leaves_out_what_the_users_own_ignore_list_names() {
        if isolation::isolated() { return; }
        let scene = Scene::new("user");
        let live = Default::default();
        assert_eq!(scene.status(&live), ALL, "a home without configuration ignores nothing");
        // Set in a file the user's configuration includes, relative to their home.
        scene.write("home/.gitconfig", "[include]\n\tpath = ~/dotfiles/git\n");
        scene.write("home/dotfiles/git", "[core]\n\texcludesFile = ~/ignored\n");
        assert_eq!(scene.status(&live), ALL, "a list that does not exist ignores nothing");
        scene.write("home/ignored", "AGENTS.md\n");
        assert_eq!(scene.status(&live), ["? build.log", "? notes.txt", "! AGENTS.md"]);
        // The repository's own setting wins, as in the user's shell.
        scene.write("logs", "*.log\n");
        assert!(scene.git(&["config", "core.excludesFile", scene.0.join("logs").to_str().unwrap()]));
        assert_eq!(scene.status(&live), ["? AGENTS.md", "? notes.txt", "! build.log"]);
    }

    /// The rest of the user's configuration stays unread by the run: no program it names starts, no trace is written.
    #[test]
    fn nothing_else_of_the_users_configuration_takes_part() {
        if isolation::isolated() { return; }
        let scene = Scene::new("alone");
        let (hook, ran, trace) = (scene.0.join("hook"), scene.0.join("ran"), scene.0.join("trace"));
        scene.write("hook", &format!("#!/bin/sh\ntouch '{}'\n", ran.display()));
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        scene.write("home/ignored", "*.log\n");
        scene.write("home/.gitconfig", &format!("[core]\n\texcludesFile = ~/ignored\n\tfsmonitor = {hook}\n\tpager = {hook}\n[pager]\n\tconfig = true\n[status]\n\tshowUntrackedFiles = no\n[trace2]\n\teventTarget = {trace}\n\tnormalTarget = {trace}\n\tperfTarget = {trace}\n",
            hook = hook.display(), trace = trace.display()));
        assert_eq!(scene.status(&Default::default()), ["? AGENTS.md", "? notes.txt", "! build.log"]);
        assert_eq!((ran.exists(), trace.exists()), (false, false));
    }

    /// A recording made before the helper asked for the list replays as it was; one made since replays with it.
    #[cfg(feature = "capture")]
    #[test]
    fn recordings_from_before_the_list_was_read_still_replay() {
        if isolation::isolated() { return; }
        let scene = Scene::new("replay");
        let replay = |rows: Vec<captures::trace::Record>| crate::tape::Tape::replay(rows.into_iter().map(|row| (0, row)).collect());
        let tape = crate::tape::Tape::record();
        assert_eq!(scene.status(&tape), ALL);
        let (list, old): (Vec<_>, Vec<_>) = tape.take().into_iter().partition(|row| row.section == "git/excludes");
        assert!(!list.is_empty() && !old.is_empty());
        scene.write("home/.gitconfig", "[core]\n\texcludesFile = ~/ignored\n");
        scene.write("home/ignored", "*.log\n");
        assert_eq!(scene.status(&replay(old)), ALL);
        let tape = crate::tape::Tape::record();
        let ignored = scene.status(&tape);
        let rows = tape.take();
        std::fs::remove_dir_all(scene.0.join("home")).unwrap();
        assert_eq!((scene.status(&replay(rows)), ignored.last().unwrap().as_str()), (ignored.clone(), "! build.log"));
    }
}
