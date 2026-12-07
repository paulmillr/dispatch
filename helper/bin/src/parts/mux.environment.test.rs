//! The app's integration (native/startup.rs INTEGRATION) under the shells the helper creates in tmux.
use super::Tmux;
use messages::api::{self, Call, Outcome, commands};
use std::collections::BTreeMap;

/// Ordinary creates use tmux's session defaults; an explicit command still wins. Changing defaults between creates
/// is observed, and a supplied directory does not bypass reading the server's defaults.
#[test]
fn ordinary_tmux_creates_follow_server_defaults_and_explicit_commands_keep_their_command() {
    if isolation::isolated() { return; }
    let (mut tmux,pane)=Tmux::launch(&[]).serve(1);
    tmux.attach(10,pane,5);
    tmux.until(&|t|t.trees.get(&5).is_some_and(|t|!t.sessions.is_empty()));
    let session=tmux.trees[&5].sessions[0].id;
    let root=tmux.child.root.clone();
    let marker=root.join("started");
    let script=root.join("default-command");
    std::fs::write(&script,format!("#!/bin/sh\nprintf '%s' \"$ENV|$BASH_ENV|$HISTFILE|$POSIXLY_CORRECT\" > '{}'\nexec sleep 300\n",marker.display())).unwrap();
    std::fs::set_permissions(&script,std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let default_command=format!("exec '{}'",script.display());
    for (at,shell,default,explicit) in [(0,"/bin/sh","",None),(1,"/bin/bash","",None),
        (2,"/bin/sh",default_command.as_str(),None),(3,"/bin/sh",default_command.as_str(),Some("exec sleep 301"))] {
        for (name,value) in [("default-shell",shell),("default-command",default)]{
            let output=Tmux::command(&root,"tmux").args(["set-option","-t","edge",name,value]).output().unwrap();
            assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
        }
        let panes=||String::from_utf8(Tmux::command(&root,"tmux").args(["list-panes","-a","-F","#{pane_id} #{pane_pid}"]).output().unwrap().stdout).unwrap();
        let before=panes();let call=20+at;
        tmux.send(call,commands::MuxCreate::ID,api::MuxCreateParams{parent:session,directory:(at==2).then(||root.as_os_str().as_encoded_bytes().to_vec()),command:explicit.map(str::to_owned),..Default::default()}.encoded());
        tmux.until(&|t|t.results.contains_key(&call));
        assert!(matches!(tmux.results.get(&call),Some(Outcome::Ok(_))),"{:?}",tmux.results.get(&call));
        let created=panes().lines().find(|line|!before.lines().any(|old|old==*line)).map(str::to_owned).expect("new tmux pane");
        let pid=created.split_whitespace().nth(1).unwrap();
        let until=std::time::Instant::now()+std::time::Duration::from_secs(5);
        let expected:&[u8]=if at==0{b"/bin/sh"}else if at==1{b"-bash"}else if at==2{b"sleep\x00300"}else{b"sleep\x00301"};
        loop {
            let command=std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            if command.windows(expected.len()).any(|w|w==expected){break;}
            assert!(std::time::Instant::now()<until,"pane {created}: {:?}",String::from_utf8_lossy(&command));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if at==2{assert_eq!(std::fs::read_to_string(&marker).unwrap(),"|||");}
    }
}

/// A shell the app creates in a tmux window names the app's executables as a native pane's does (upstream
/// HerdrLaunch.nativeEnvironment, merged into each create), though the tmux server was started outside Dispatch with
/// none of them: what the app started its helper with (Dispatch/Helper/Helper.swift). A helper started without them
/// gives none; the helper's own startup (DISPATCH_SSH_HELPER) is beside them either way.
/// Needs tmux.
#[test]
fn tmux_shells_get_what_the_app_started_the_helper_with() {
    if isolation::isolated() { return; }
    let app = [("DISPATCH_EXECUTABLE", "/app/Dispatch"), ("DISPATCH_HELPER_EXECUTABLE", "/app/dispatch-helper")];
    let seen = |environment: &[(&str, &str)]| {
        let (mut tmux, pane) = Tmux::launch(environment).serve(1);
        tmux.attach(10, pane, 5);
        tmux.until(&|t| t.trees.get(&5).is_some_and(|t| !t.sessions.is_empty()));
        let panes = |t: &Tmux| String::from_utf8(Tmux::command(&t.child.root, "tmux").args(["list-panes", "-a", "-F", "#{pane_id}"]).output().unwrap().stdout).unwrap();
        let before = panes(&tmux);
        let session = tmux.trees[&5].sessions[0].id;
        tmux.send(12, commands::MuxCreate::ID, api::MuxCreateParams { parent: session, axis: None, directory: None, command: None, wait: false, login: None, detached: false, environment: None }.encoded());
        tmux.until(&|t| t.results.contains_key(&12));
        let created = panes(&tmux).lines().find(|p| !before.lines().any(|b| b == *p)).map(str::to_owned);
        // What the shell started with (its own profile may change its environment after).
        let pid = created.as_ref().map(|created| String::from_utf8(Tmux::command(&tmux.child.root, "tmux").args(["display", "-p", "-t", created, "#{pane_pid}"]).output().unwrap().stdout).unwrap());
        let environ = pid.and_then(|pid| std::fs::read(format!("/proc/{}/environ", pid.trim())).ok()).unwrap_or_default();
        let names = ["DISPATCH_EXECUTABLE", "DISPATCH_HELPER_EXECUTABLE", "DISPATCH_SSH_HELPER"];
        let seen = environ.split(|b| *b == 0).filter_map(|v| { let (name, value) = std::str::from_utf8(v).ok()?.split_once('=')?; names.contains(&name).then(|| (name.to_owned(), value.to_owned())) }).collect::<BTreeMap<_, _>>();
        (matches!(tmux.results.get(&12), Some(Outcome::Ok(_))), seen)
    };
    let helper = ("DISPATCH_SSH_HELPER".to_owned(), env!("CARGO_BIN_EXE_dispatch-helper").to_owned());
    let want = |environment: &[(&str, &str)]| (true, environment.iter().map(|(n, v)| (n.to_string(), v.to_string())).chain([helper.clone()]).collect::<BTreeMap<_, _>>());
    assert_eq!((seen(&app), seen(&[])), (want(&app), want(&[])));
}


/// helper.md 3-15,155-158: a bare agent in an externally started mux pane uses the same Chat behavior as native.
/// The user types `codex`, without a --remote option, in a new session on an existing tmux server.
#[test]
fn codex_typed_in_a_new_tmux_session_binds_and_delivers_the_reply() {
    use std::{process::{Command,Stdio},time::{Duration,Instant}};
    if isolation::isolated() { return; }
    let binary = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|path|path.join("codex")).find(|path|path.is_file()).expect("supported codex on PATH");
    let foreign = std::env::var_os("DISPATCH_TEST_FOREIGN_CODEX").map(std::path::PathBuf::from);
    let version=|path:&std::path::Path|Command::new(path).arg("--version").env("HOME",isolation::sockets()).env("CODEX_HOME",isolation::sockets()).output().unwrap().stdout;
    if let Some(foreign)=&foreign {assert_ne!(version(&binary),version(foreign),"fixture daemon and TUI must use different versions");}
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/codex_fixture.py");
    let (mut tmux, origin) = Tmux::launch(&[("SHELL", "/bin/bash")]).serve(1);
    let quote=|path:&std::path::Path|format!("'{}'",path.to_str().unwrap().replace('\'', "'\\''"));
    let path=std::env::var_os("PATH").unwrap_or_default();
    let new=format!("PATH={} tmux -f /dev/null -CC new-session -s codex-typed /bin/bash\n",quote(std::path::Path::new(&path)));
    tmux.pty(10,commands::PtySend::ID,api::PtySendParams{object:4,bytes:new.into_bytes()}.encoded());
    tmux.until(&|t|t.client(origin).is_some());
    tmux.backend=tmux.client(origin).expect("new tmux session is adopted");
    tmux.send(11,commands::MuxOpen::ID,api::MuxOpenParams{features:None,object:3,key:api::MuxKey::Backend(api::MuxKeyBackend{id:tmux.backend})}.encoded());
    let target=String::from_utf8(Tmux::command(&tmux.child.root,"tmux").args(["display-message","-p","-t","codex-typed","#{pane_id}"]).output().unwrap().stdout).unwrap().trim().to_owned();
    assert!(!target.is_empty(),"the new tmux session has a native pane");
    tmux.until(&|t|t.trees.get(&3).is_some_and(|tree|tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.target.as_deref()==Some(target.as_str()))));
    let pane=tmux.trees[&3].sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).find(|p|p.target.as_deref()==Some(target.as_str())).expect("new native pane").id;
    let state=tmux.child.root.join("model");
    struct Model {child:std::process::Child}
    impl Drop for Model {
        fn drop(&mut self) {
            unsafe extern "C" {fn kill(pid:i32,signal:i32)->i32;}
            unsafe {kill(self.child.id() as i32,2);}
            // Let the fixture flush normally, but never wait indefinitely for a live child.
            for force in [false,true] {
                if force {let _=self.child.kill();}
                let deadline=Instant::now()+Duration::from_secs(2);
                loop {
                    if !matches!(self.child.try_wait(),Ok(None)) {return;}
                    if Instant::now()>=deadline {break;}
                    std::thread::yield_now();
                }
            }
        }
    }
    let child=Command::new("python3").arg(&script).args(["serve","--state"]).arg(&state).args(["--codex"]).arg(&binary)
        .args(["--delay","0.01","--no-hooks"]).env_clear().env("PATH",std::env::var_os("PATH").unwrap_or_default())
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let _model=Model{child};
    let deadline=Instant::now()+Duration::from_secs(10);
    while !state.join("endpoint.json").exists(){assert!(Instant::now()<deadline,"model endpoint starts");std::thread::yield_now();}
    // Own only this fixture's foreign server. No account daemon or configuration is read.
    let home=state.join("codex-home");
    let control=home.join("app-server-control");
    std::fs::create_dir_all(&control).unwrap();
    std::fs::set_permissions(&control,std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let socket=control.join("app-server-control.sock");
    let foreign_log=std::fs::File::create(state.join("foreign-server.log")).unwrap();
    // An ordinary Rust leg needs only its pinned Codex. This small foreign server is deliberately NOT Codex:
    // the real TUI can initialize it, but Dispatch must never trust its different executable as the TUI's server.
    // A supplied second installed version exercises that same boundary against a real cross-version daemon.
    let mut command=if let Some(foreign)=&foreign {
        let mut command=Command::new(foreign);command.args(["app-server","--listen"]).arg(format!("unix://{}",socket.display()));command
    }else{
        let mut command=Command::new("python3");command.args(["-u","-c",r#"
import base64,hashlib,json,signal,socket,struct,sys
# A persistent foreign daemon need not cooperate with interrupt-based fixture cleanup.
signal.signal(signal.SIGINT,signal.SIG_IGN)
listener=socket.socket(socket.AF_UNIX);listener.bind(sys.argv[1]);listener.listen()
while True:
 c,_=listener.accept()
 try:
  stream=c.makefile('rb');headers={}
  if not stream.readline(): continue
  while (line:=stream.readline().strip()):
   key,value=line.decode().split(':',1);headers[key.lower()]=value.strip()
  accept=base64.b64encode(hashlib.sha1((headers['sec-websocket-key']+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest()).decode()
  c.sendall(('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+accept+'\r\n\r\n').encode())
  while (head:=stream.read(2)):
   if len(head)!=2 or head[0]&15==8: break
   length=head[1]&127
   if length==126:length=struct.unpack('!H',stream.read(2))[0]
   if length==127:length=struct.unpack('!Q',stream.read(8))[0]
   mask=stream.read(4) if head[1]&128 else b'';body=stream.read(length)
   if mask:body=bytes(byte^mask[i%4] for i,byte in enumerate(body))
   request=json.loads(body)
   if 'id' not in request:continue
   response={'id':request['id'],'result':{'userAgent':'foreign-codex-fixture/0.0.0','platformFamily':'unix','platformOs':'linux'}} if request.get('method')=='initialize' else {'id':request['id'],'error':{'code':-32601,'message':'foreign daemon version'}}
   body=json.dumps(response).encode();c.sendall(bytes([129,len(body)])+body if len(body)<126 else bytes([129,126])+struct.pack('!H',len(body))+body)
 except (OSError,ValueError,KeyError):pass
 finally:c.close()
"#]).arg(&socket);command
    };
    let server=command.env_clear().env("HOME",tmux.child.root.join("h")).env("CODEX_HOME",&home).env("PATH",&path)
        .stdout(Stdio::null()).stderr(foreign_log).spawn().unwrap();
    let mut foreign_server=Model{child:server};
    let deadline=Instant::now()+Duration::from_secs(10);
    while !socket.exists(){assert!(Instant::now()<deadline,"foreign server starts: {:?}",std::fs::read_to_string(state.join("foreign-server.log")));std::thread::yield_now();}
    assert!(foreign_server.child.try_wait().unwrap().is_none(),"foreign server stays live");
    use std::os::unix::fs::MetadataExt;
    let socket_identity=std::fs::metadata(&socket).map(|m|(m.dev(),m.ino())).unwrap();
    eprintln!("owned foreign server pid={} TUI={} daemon={}",foreign_server.child.id(),String::from_utf8_lossy(&version(&binary)),foreign.as_ref().map(|path|String::from_utf8_lossy(&version(path)).into_owned()).unwrap_or_else(||"foreign-codex-fixture/0.0.0".into()));
    tmux.pty(100,commands::PtyOpen::ID,api::PtyOpenParams{object:100,pane,grid:None,above:None}.encoded());
    tmux.until(&|t|t.results.contains_key(&100));
    let launch=format!("cd {}; PATH={} CODEX_HOME={} codex --no-alt-screen\n",quote(&state.join("work")),quote(std::path::Path::new(&path)),quote(&state.join("codex-home")));
    tmux.pty(101,commands::PtySend::ID,api::PtySendParams{object:100,bytes:launch.into_bytes()}.encoded());
    tmux.call(102,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:101,key:api::ChatKey::List}.encoded());
    tmux.until(&|t|t.chats.as_ref().is_some_and(|list|list.chats.iter().any(|chat|chat.terminal==Some(pane))));
    let chat=tmux.chats.as_ref().and_then(|list|list.chats.iter().find(|chat|chat.terminal==Some(pane))).expect("Codex is discovered in the tmux pane").chat;
    tmux.call(103,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:102,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded());
    tmux.call(104,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:103,key:api::ChatKey::Open(api::ChatKeyOpen{chat})}.encoded());
    tmux.until(&|t|t.listings.get(&102).is_some_and(|listing|listing.value.conversation.is_some()&&listing.value.transcript.is_some()&&listing.value.model.is_some()));
    assert!(foreign_server.child.try_wait().unwrap().is_none(),"foreign daemon remains owned and running");
    assert_eq!(std::fs::metadata(&socket).map(|m|(m.dev(),m.ino())).unwrap(),socket_identity,"the TUI must not replace the fixture daemon's listener");
    let value=&tmux.listings.get(&102).expect("Codex listing").value;
    assert_ne!(value.attention.as_deref(),Some("permission denied"),"{value:?}");
    assert!(value.conversation.is_some()&&value.transcript.is_some()&&value.model.is_some(),"Codex must bind session, transcript and model: {value:?}");
    let text="bare mux Codex reply";
    tmux.call(105,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:text.into(),mode:api::ChatMode::PROMPT,attachments:Vec::new()}.encoded());
    tmux.until(&|t|t.records.get(&103).is_some_and(|records|records.records.iter().any(|record|record.text==format!("Local fixture reply: {text}")))&&t.listings.get(&102).is_some_and(|listing|!listing.value.busy));
    assert!(tmux.records.get(&103).is_some_and(|records|records.records.iter().any(|record|record.text==format!("Local fixture reply: {text}"))),"Chat receives the assistant reply");
    assert!(!tmux.listings[&102].value.busy,"Chat completes after the terminal replies");
}

/// A foreground launcher can spawn an agent in its own group after the initial process scan.
/// Its child's first output must refresh a borrowed tmux pane's foreground membership.
#[test]
fn tmux_discovers_a_child_started_after_its_foreground_launcher_was_sampled() {
    if isolation::isolated() { return; }
    let (mut tmux, origin) = Tmux::launch(&[]).serve(1);
    tmux.attach(10, origin, 5);
    tmux.until(&|t| t.trees.get(&5).is_some_and(|tree| !tree.sessions.is_empty()));
    let root = tmux.child.root.clone();
    let release = root.join("release-child");
    let parent_file = root.join("launcher-pid");
    let child_file = root.join("nested-pid");
    let program = format!(r#"import os,subprocess
from pathlib import Path
root=Path({:?})
os.mkfifo(root/'release-child')
(root/'launcher-pid').write_text(str(os.getpid()))
with open(root/'release-child','rb') as release:
    release.read(1)
child=subprocess.Popen(['/bin/sleep','300'])
(root/'nested-pid').write_text(str(child.pid))
print('DISPATCH_NESTED_CHILD_READY',flush=True)
child.wait()
"#, root.to_str().unwrap());
    let command = format!("exec python3 -c '{}'", program.replace('\'', "'\\''"));
    let session = tmux.trees[&5].sessions[0].id;
    tmux.send(20, commands::MuxCreate::ID, api::MuxCreateParams {
        parent: session, command: Some(command), ..Default::default()
    }.encoded());
    tmux.until(&|t| t.results.contains_key(&20));
    let Some(Outcome::Ok(bytes)) = tmux.results.get(&20) else { panic!("create: {:?}", tmux.results.get(&20)) };
    let pane = commands::MuxCreate::read_result(bytes).unwrap().pane;
    let has = |t: &Tmux, pid: u32| t.trees.get(&5).is_some_and(|tree| tree.sessions.iter()
        .flat_map(|s| &s.windows).flat_map(|w| &w.panes)
        .any(|p| p.id == pane && p.foreground.iter().any(|p| p.pid == pid)));
    tmux.until(&|t| std::fs::read_to_string(&parent_file).ok()
        .and_then(|pid| pid.parse().ok()).is_some_and(|pid| has(t, pid)));
    let parent: u32 = std::fs::read_to_string(&parent_file).unwrap().parse().unwrap();
    assert!(has(&tmux, parent), "the launcher was sampled before releasing its child");
    std::fs::write(&release, b"x").unwrap();
    tmux.until(&|t| std::fs::read_to_string(&child_file).ok()
        .and_then(|pid| pid.parse().ok()).is_some_and(|pid| has(t, pid)));
    let child: u32 = std::fs::read_to_string(&child_file).unwrap().parse().unwrap();
    assert!(has(&tmux, parent) && has(&tmux, child),
        "the new child must be published while its original launcher remains foreground");
}
