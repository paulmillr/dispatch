use super::*;
use std::{path::Path,os::unix::process::CommandExt,process::{Child,Command},time::{Duration,Instant}};

/// Processes started in their own process group, which ends with this value.
struct Group(Child);
impl Group {
    /// A live `<helper> launch codex` stand-in (`sh launch codex ...`: arguments 1..3 as launch.rs's) running each command.
    fn launch(directory:&Path,commands:&[String])->Self{Self::new(Command::new("sh").args(["launch","codex"]).args(commands).current_dir(directory))}
    fn new(command:&mut Command)->Self{Group(command.process_group(0).spawn().unwrap())}
    fn pid(&self)->u32{self.0.id()}
}
impl Drop for Group{fn drop(&mut self){unsafe extern "C"{fn kill(pid:i32,signal:i32)->i32;}unsafe{kill(-(self.pid() as i32),9)};let _=self.0.wait();}}

/// A process holding `role` and `flag endpoint` in its arguments, as codex's TUI (`--remote`) and app-server (`--listen`).
fn process(role:&str,flag:&str,endpoint:&str)->String{format!("sh -c \"sleep 60; :\" {role} {flag} {endpoint}")}
/// The running process with `role` for `endpoint`, once it started.
fn find(role:&str,endpoint:&str)->SshProcess{
    let until=Instant::now()+Duration::from_secs(10);
    for _ in 0.. {
        for pid in crate::process::pids().unwrap() {
            let Ok(process)=crate::process::identity(pid)else{continue};
            let Ok(arguments)=crate::process::arguments(&process)else{continue};
            if arguments.get(3).map(String::as_str)==Some(role)&&arguments.last()==Some(&endpoint.to_owned()){return process}
        }
        assert!(Instant::now()<until,"{role} did not start");std::thread::sleep(Duration::from_millis(10));
    }
    unreachable!()
}
/// The TUI's launcher, its server's launcher, and whether the endpoint the TUI's discovery yields calls that server private.
fn observe(endpoint:&str)->(Option<u32>,Option<u32>,bool){
    let (tui,server)=(find("tui",endpoint),find("server",endpoint));
    let found=launcher(&tui,"--remote",endpoint).unwrap();
    let discovered=Endpoint{launcher:found.map(|pid|(pid,endpoint.to_owned())),..Endpoint::read(endpoint).unwrap()};
    (found,launcher(&server,"--listen",endpoint).unwrap(),discovered.private(&server,&Tape::default(),"test").unwrap())
}

/// A test's own folder, removed when it ends; made before its processes, so it outlives them (locals drop in reverse).
struct Folder(PathBuf);
impl std::ops::Deref for Folder{type Target=Path;fn deref(&self)->&Path{&self.0}}
impl Drop for Folder{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}

fn directory(name:&str)->Folder{
    let directory=std::env::temp_dir().join(format!("codex-endpoint-{name}-{}",std::process::id()));
    let _=std::fs::remove_dir_all(&directory);std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("launch"),"shift\nfor command in \"$@\"; do eval \"exec $command\" & done\nwait\n").unwrap();
    Folder(directory)
}

#[test]
fn a_launchs_tui_and_its_own_server_are_private() {
    let directory=directory("own");let endpoint=format!("unix://{}/control.sock",directory.display());
    let launch=Group::launch(&directory,&[process("tui","--remote",&endpoint),process("server","--listen",&endpoint)]);
    assert_eq!(observe(&endpoint),(Some(launch.pid()),Some(launch.pid()),true));
}

#[test]
fn a_package_wrapper_passing_the_same_remote_on_stays_the_launchs() {
    let directory=directory("wrapper");let endpoint=format!("unix://{}/control.sock",directory.display());
    let wrapper=format!("sh -c \"{}; :\" wrapper --remote {endpoint}",process("tui","--remote",&endpoint).replace('"',"\\\""));
    let launch=Group::launch(&directory,&[wrapper,process("server","--listen",&endpoint)]);
    assert_eq!(observe(&endpoint),(Some(launch.pid()),Some(launch.pid()),true));
}

#[test]
fn a_tui_on_a_server_another_launch_started_is_not_private() {
    let directory=directory("other");let endpoint=format!("unix://{}/control.sock",directory.display());
    let (server,tui)=(Group::launch(&directory,&[process("server","--listen",&endpoint)]),Group::launch(&directory,&[process("tui","--remote",&endpoint)]));
    assert_eq!(observe(&endpoint),(Some(tui.pid()),Some(server.pid()),false));
}

#[test]
fn a_tui_without_a_launch_is_not_private() {
    let directory=directory("plain");let endpoint=format!("unix://{}/control.sock",directory.display());
    let (_tui,launch)=(Group::new(Command::new("sh").args(["-c",&process("tui","--remote",&endpoint)])),Group::launch(&directory,&[process("server","--listen",&endpoint)]));
    assert_eq!(observe(&endpoint),(None,Some(launch.pid()),false));
}
