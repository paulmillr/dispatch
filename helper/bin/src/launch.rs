//! Native typed-program launch preparation and foreground child ownership.
use std::{fs::{File,Metadata},io::{self,Read},os::{fd::AsRawFd,unix::{fs::{DirBuilderExt,FileTypeExt,MetadataExt},process::{CommandExt,ExitStatusExt}}},path::{Path,PathBuf},process::{Child,Command,Stdio},time::{Duration,Instant}};
#[path="launch/codex.rs"] mod codex;
pub(crate) mod search;

fn agy_interactive(arguments: &[String]) -> bool {
    const FLAGS: &[&str] = &["-p", "--print", "--prompt", "--version", "-v", "--help", "-h", "-help"];
    const SUBCOMMANDS: &[&str] = &[
        "acp", "agent", "agents", "changelog", "conversations", "help", "install", "login", "logout", "mcp",
        "mic-serve", "models", "plugin", "plugins", "remote-control", "update", "usage", "version",
    ];
    !arguments.iter().any(|arg| {
        FLAGS.contains(&arg.as_str()) || ["-p=", "--print=", "--prompt="].iter().any(|flag| arg.starts_with(flag))
    }) && arguments.first().is_none_or(|first| !SUBCOMMANDS.contains(&first.as_str()))
}

/// Only interactive invocations configure their owner first.
pub fn configures(key:&str,args:&[String])->bool{match key{
    "agy"=>agy_interactive(args),
    "codex"=>codex::Invocation::parse(args).is_some(),
    "claude"=>{let flags=["-p","--print","--version","-v","--help","-h","--background","--bg"];let services=["auth","agents","attach","doctor","gateway","import","install","logs","mcp","plugin","plugins","project","respawn","rm","setup-token","stop","kill","ultrareview","update","upgrade"];!args.iter().any(|s|flags.contains(&s.as_str())||s.starts_with("--print="))&&args.first().is_none_or(|s|!services.contains(&s.as_str()))},
    _=>false,
}}

pub(crate) fn program(key:&str)->io::Result<PathBuf>{
    locate(key,&std::env::var_os("PATH").unwrap_or_else(||"/usr/bin:/bin".into()),&std::env::current_dir()?)
}
pub(crate) fn locate(key:&str,path:&std::ffi::OsStr,directory:&Path)->io::Result<PathBuf>{
    let own=std::fs::metadata(std::env::current_exe()?)?;
    let programs=crate::assemble::TYPED.map(|(p,k)|(p.to_string(),k.to_string()));
    let wrappers=crate::startup::Integration::typed(&programs).native().wrappers;
    let wrapper=wrappers.iter().find(|(name,_)|std::path::Path::new(key).file_name()==Some(name.as_ref())).map(|(_,script)|script.as_bytes());
    let name=Path::new(key).file_name().and_then(|name|name.to_str()).unwrap_or(key);
    for part in std::env::split_paths(path){
        let path=directory.join(part).join(key);let Ok(metadata)=std::fs::metadata(&path)else{continue};
        if metadata.is_file()&&metadata.mode()&0o111!=0&&(metadata.dev(),metadata.ino())!=(own.dev(),own.ino()){
            // 0.1.9 system/inspect.rs programs: the current account must be able to execute it, not just another mode class.
            unsafe extern "C" { fn access(path: *const std::ffi::c_char, mode: i32) -> i32; }
            let native=std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_|io::ErrorKind::InvalidInput)?;
            if unsafe { access(native.as_ptr(),1) }!=0 {continue}
            let mut bytes=Vec::new();
            if File::open(&path).and_then(|file|file.take(1024).read_to_end(&mut bytes)).is_ok(){
                if wrapper==Some(bytes.as_slice()){continue}
                // Another Dispatch install's shim for this program runs a launcher again, forever (0.1.9 b5be896b6).
                let prefix=String::from_utf8_lossy(&bytes);
                if [format!("launch {name}"),format!("'launch' '{name}'"),format!("--{name}-launch")].iter().any(|shim|prefix.contains(shim.as_str())){continue}
            }
            return Ok(path)
        }
    }Err(io::ErrorKind::NotFound.into())
}
/// A folder this process made: removed when it goes, if it is still the one it made (whoever makes a folder removes it).
pub(crate) struct Directory {path:PathBuf,identity:Metadata}
impl Directory{pub(crate) fn owned(path:&Path)->io::Result<Directory>{Ok(Directory{path:path.to_path_buf(),identity:std::fs::symlink_metadata(path)?})}}
impl Drop for Directory{fn drop(&mut self){if std::fs::symlink_metadata(&self.path).is_ok_and(|m|m.is_dir()&&(m.dev(),m.ino())==(self.identity.dev(),self.identity.ino())){let _=std::fs::remove_dir_all(&self.path);}}}
struct Server {child:Child,_root:Directory,_directory:File}
impl Drop for Server{fn drop(&mut self){
    // This unreaped child still owns its group number. Kill/reap before unlinking its private socket directory.
    unsafe extern "C"{fn kill(pid:i32,signal:i32)->i32;}
    let _=unsafe{kill(-(self.child.id() as i32),9)};let _=self.child.wait();
}}
fn server(program:&Path,cwd:&Path,args:&[String],signals:&std::os::fd::OwnedFd)->io::Result<(Server,String)>{
    let mut random=[0;16];File::open("/dev/urandom")?.read_exact(&mut random)?;
    unsafe extern "C"{fn getuid()->u32;}
    let private=|path:&Path|->io::Result<()>{let m=std::fs::symlink_metadata(path)?;if !m.is_dir()||m.uid()!=unsafe{getuid()}||m.mode()&0o022!=0{return Err(io::ErrorKind::PermissionDenied.into())}Ok(())};
    // The existing explicit fixture root keeps native Unix endpoints out of the long per-launch HOME.
    let mut directory=if let Some(root)=std::env::var_os("DISPATCH_TEST_ROOT"){let root=PathBuf::from(root);if !root.is_absolute(){return Err(io::ErrorKind::InvalidInput.into())}private(&root)?;root}else{
        let mut root=crate::process::home()?;for name in [".dispatch","run"]{root.push(name);match std::fs::DirBuilder::new().mode(0o700).create(&root){Ok(())=>{},Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{},Err(e)=>return Err(e)}private(&root)?;}root
    };
    directory.push(format!("codex-{}",random.iter().map(|b|format!("{b:02x}")).collect::<String>()));std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
    let root=Directory::owned(&directory)?;let held=File::open(&directory)?;let path=directory.join("control.sock");
    // Both native programs can resolve the still-live launcher's directory descriptor on Linux.
    let address=if cfg!(target_os="linux"){PathBuf::from(format!("/proc/{}/fd/{}/control.sock",std::process::id(),held.as_raw_fd()))}else{path.clone()};let endpoint=format!("unix://{}",address.display());
    let observer=crate::watch::Observer::new(Default::default(),"launch/codex/watch".into())?;observer.borrow_mut().watch(&directory,false)?;
    let mut command=Command::new(program);command.args(["app-server","--listen",&endpoint]).args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    let child=command.spawn()?;
    let owned=Server{child,_root:root,_directory:held};let mut reactor=crate::reactor::Reactor::new()?;let exit=reactor.child(owned.child.id())?;let fd=observer.borrow().descriptor().ok_or(io::ErrorKind::BrokenPipe)?.0.host()?;reactor.interest(fd,true,false)?;reactor.interest(signals.as_raw_fd(),true,false)?;
    let until=Instant::now()+Duration::from_secs(5);for _ in 0..{
        match std::fs::canonicalize(&path){
            Ok(resolved)=>{
                // Codex can publish an owned link to its private daemon socket rather than bind here.
                private(resolved.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                let requested=std::fs::symlink_metadata(&path)?;let socket=std::fs::symlink_metadata(&resolved)?;
                if requested.uid()!=unsafe{getuid()}||socket.uid()!=unsafe{getuid()}||!socket.file_type().is_socket(){return Err(io::ErrorKind::PermissionDenied.into())}
                return Ok((owned,endpoint))
            },
            Err(error) if error.kind()==io::ErrorKind::NotFound=>{},Err(error)=>return Err(error),
        }
        let ready=reactor.until(until)?.ok_or(io::ErrorKind::TimedOut)?;
        if ready.fd==signals.as_raw_fd(){return Err(io::ErrorKind::Interrupted.into())}if exit.matches(ready){return Err(io::ErrorKind::BrokenPipe.into())}
        if ready.fd==fd{observer.borrow_mut().changed()?;}
    }unreachable!()
}
fn prepared(key:&str,args:&[String],signals:&std::os::fd::OwnedFd)->io::Result<(Command,Option<Server>)>{
    let program=program(key)?;let cwd=std::env::current_dir()?;let mut command=Command::new(&program);command.args(args).current_dir(&cwd);
    #[cfg(feature="local")]
    if key=="herdr"{
        use messages::api::{self,Call,commands,EnvelopeCall,Outcome};
        // Only a pane's helper whose claims have herdr on prepares it; otherwise (none, or turned off) the program runs
        // itself, as upstream's launch (sender.rs: a declined or ownerless launch replaces itself with the program).
        let endpoint=crate::hooks::endpoint();
        let claimed=match &endpoint{None=>false,Some(endpoint)=>{
            let params=api::MuxClaimedParams{capability:crate::hooks::capability()?,kind:api::MuxKind::HERDR};
            match crate::hooks::exchange(Path::new(endpoint),EnvelopeCall{route:0,call:1,part:commands::MuxClaimed::PART,command:commands::MuxClaimed::ID,params:params.encoded()},Duration::from_secs(12)).map_err(|e|report("Herdr claim",e))?{
                Outcome::Ok(bytes)=>commands::MuxClaimed::read_result(&bytes).ok_or(io::ErrorKind::InvalidData)?.enabled,
                Outcome::Error(error)=>return Err(report("Herdr claim",io::Error::other(error))),
                _=>return Err(report("Herdr claim",io::ErrorKind::InvalidData.into())),
            }
        }};
        if claimed&&let Err(error)=crate::native::prepare_herdr(&program,args,signals){
            let sent=(||->io::Result<()>{
                let endpoint=endpoint.as_ref().expect("a claimed launch has its helper's endpoint");
                let params=api::MuxStartupParams{capability:crate::hooks::capability()?,kind:api::MuxKind::HERDR,failure:error.to_string()};
                match crate::hooks::exchange(Path::new(endpoint),EnvelopeCall{route:0,call:1,part:commands::MuxStartup::PART,command:commands::MuxStartup::ID,params:params.encoded()},Duration::from_secs(12))?{
                    Outcome::Ok(bytes)if bytes.is_empty()=>Ok(()),Outcome::Error(error)=>Err(io::Error::other(error)),_=>Err(io::ErrorKind::InvalidData.into()),
                }
            })();
            if let Err(reporting)=sent{report("Herdr startup failure publication",reporting);}
            return Err(error)
        }
    }
    if key!="codex"{return Ok((command,None))}
    let mut probe=Command::new(&program);probe.arg("--help").current_dir(&cwd).stdin(Stdio::null());
    // A bound against a hung codex, not a speed budget: the first exec after an install or update runs the OS's check of
    // the whole binary (1.8-2.2 s for the 268 MB codex on an idle Mac), and a probe cut there loses the App Server for
    // that TUI. Ours: upstream 0.1.10 harnesses/codex/src/launch.rs:271-281 bounds it at 2 s.
    let help=crate::collect::collect(probe,Instant::now()+Duration::from_secs(10),65_536,0).ok().filter(|ran|ran.status.success()&&!ran.truncated).map(|ran|ran.stdout).unwrap_or_default();
    let isolated=codex::native(args)&&(help.iter().all(u8::is_ascii_whitespace)||help.split(u8::is_ascii_whitespace).any(|word|word==b"--no-daemon"));
    let remote=help.windows(8).any(|word|word==b"--remote")&&help.windows(7).any(|word|word==b"unix://");
    let invocation=remote.then(||codex::Invocation::parse(args)).flatten();
    if remote&&invocation.is_none()&&codex::native(args)&&codex::profiled(args){eprintln!("{}",codex::PROFILE);}
    if let Some(invocation)=invocation{if let Ok((server,endpoint))=server(&program,&cwd,&invocation.server,signals){let mut command=Command::new(&program);command.args(invocation.remote(args,&endpoint,&cwd.to_string_lossy())).current_dir(&cwd);return Ok((command,Some(server)))}}
    let mut command=Command::new(program);if isolated{command.arg("--no-daemon");}command.args(args).current_dir(cwd);Ok((command,None))
}
/// Add operation diagnostics without replacing the original OS error or its kind.
pub(crate) fn report(phase:&str,error:io::Error)->io::Error{note!("dispatch: {phase}: {error}");error}
struct Running {child:Child,group:bool,_terminal:Option<interop::sys::Foreground>}
impl Drop for Running{fn drop(&mut self){if matches!(self.child.try_wait(),Ok(None)){unsafe extern "C"{fn kill(pid:i32,signal:i32)->i32;}let _=unsafe{kill(if self.group{-(self.child.id() as i32)}else{self.child.id() as i32},9)};}let _=self.child.wait();}}
pub fn run(key:&str,args:&[String])->io::Result<i32>{
    if !["agy","claude","codex","pi","herdr"].contains(&key){return Err(io::Error::other("unknown harness key"))}
    let signals=interop::sys::catch(&[1,2,3,15])?;let (mut command,_server)=match prepared(key,args,&signals){Ok(prepared)=>prepared,Err(error) if error.kind()==io::ErrorKind::NotFound=>{note!("dispatch: could not start {key}: {error}");return Ok(127)},Err(error)=>return Err(error)};
    if let Some(signal)=interop::sys::caught(&signals).first(){return Ok(128+signal)}
    let terminal=interop::sys::Foreground::lend(&mut command,0);let group=terminal.is_some();let child=match command.spawn(){Ok(child)=>child,Err(error)=>{note!("dispatch: could not start {key}: {error}");return Ok(if error.kind()==io::ErrorKind::NotFound{127}else{126})}};
    let mut running=Running{child,group,_terminal:terminal};let mut reactor=crate::reactor::Reactor::new().map_err(|e|report("frontend reactor",e))?;let exit=reactor.child(running.child.id()).map_err(|e|report("frontend exit watch",e))?;reactor.interest(signals.as_raw_fd(),true,false).map_err(|e|report("frontend signal interest",e))?;let mut forwarded=false;
    for _ in 0..{if let Some(status)=running.child.try_wait()?{return Ok(status.code().unwrap_or_else(||128+status.signal().unwrap_or(1)))}let ready=reactor.wait()?;if ready.fd==signals.as_raw_fd(){let _=interop::sys::caught(&signals);if !forwarded{forwarded=true;crate::ssh::signal(running.child.id(),15)?;}}else if exit.matches(ready){let status=running.child.wait()?;return Ok(status.code().unwrap_or_else(||128+status.signal().unwrap_or(1)))}}unreachable!()
}

#[cfg(test)]
#[path = "launch.test.rs"]
mod tests;
