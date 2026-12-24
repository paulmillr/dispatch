//! The app's integration (native/startup.rs INTEGRATION) under the shells the helper creates in tmux.
use super::Tmux;
use messages::api::{self, Call, Outcome, commands};
use std::collections::BTreeMap;

/// A process's arguments, NUL-separated: /proc on Linux; elsewhere (Darwin) as `ps` shows them, split at white space.
fn arguments(pid: &str) -> Vec<u8> {
    if cfg!(target_os = "linux") { return std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default() }
    let output = std::process::Command::new("/bin/ps").args(["-ww", "-o", "command=", "-p", pid]).output().map(|o| o.stdout).unwrap_or_default();
    String::from_utf8_lossy(&output).split_whitespace().collect::<Vec<_>>().join("\0").into_bytes()
}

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
    // What the command inherited (printenv: a shell's own variables are not its environment; Darwin's /bin/sh, bash in
    // POSIX mode, sets POSIXLY_CORRECT for itself).
    std::fs::write(&script,format!("#!/bin/sh\nprintf '%s|%s|%s|%s' \"$(printenv ENV)\" \"$(printenv BASH_ENV)\" \"$(printenv HISTFILE)\" \"$(printenv POSIXLY_CORRECT)\" > '{}'\nexec sleep 300\n",marker.display())).unwrap();
    std::fs::set_permissions(&script,std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let default_command=format!("exec '{}'",script.display());
    for (at,shell,default,explicit) in [(0,"/bin/sh","",None),(1,"/bin/bash","",None),
        (2,"/bin/sh",default_command.as_str(),None),(3,"/bin/sh",default_command.as_str(),Some("sleep 301"))] {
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
            let command=arguments(pid);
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
        let environ = if cfg!(target_os = "linux") {
            pid.and_then(|pid| std::fs::read(format!("/proc/{}/environ", pid.trim())).ok()).unwrap_or_default()
        } else {
            // Darwin shows no environment of a platform binary (KERN_PROCARGS2), and the shell is one: it says its own,
            // once started, typed into it.
            let file = tmux.child.root.join("environ");
            let typed = format!("env > '{}.part' && mv '{0}.part' '{0}'", file.display());
            if let Some(created) = &created { Tmux::command(&tmux.child.root, "tmux").args(["send-keys", "-t", created, "-l", &typed]).output().unwrap();
                Tmux::command(&tmux.child.root, "tmux").args(["send-keys", "-t", created, "Enter"]).output().unwrap(); }
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while created.is_some() && !file.exists() && std::time::Instant::now() < until { std::thread::sleep(std::time::Duration::from_millis(20)); }
            std::fs::read(&file).unwrap_or_default().iter().map(|b| if *b == b'\n' { 0 } else { *b }).collect()
        };
        let names = ["DISPATCH_EXECUTABLE", "DISPATCH_HELPER_EXECUTABLE", "DISPATCH_SSH_HELPER"];
        let seen = environ.split(|b| *b == 0).filter_map(|v| { let (name, value) = std::str::from_utf8(v).ok()?.split_once('=')?; names.contains(&name).then(|| (name.to_owned(), value.to_owned())) }).collect::<BTreeMap<_, _>>();
        (matches!(tmux.results.get(&12), Some(Outcome::Ok(_))), seen)
    };
    let helper = ("DISPATCH_SSH_HELPER".to_owned(), env!("CARGO_BIN_EXE_dispatch-helper").to_owned());
    let want = |environment: &[(&str, &str)]| (true, environment.iter().map(|(n, v)| (n.to_string(), v.to_string())).chain([helper.clone()]).collect::<BTreeMap<_, _>>());
    assert_eq!((seen(&app), seen(&[])), (want(&app), want(&[])));
}


/// The local Responses fixture for the pinned Codex (scripts/codex_fixture.py) in `root`/model, and the managed daemon
/// the TUIs it serves start there: stopped by its own Codex when this is dropped (the daemon outlives its TUIs), then
/// the fixture.
struct CodexFixture {state:std::path::PathBuf,codex:std::path::PathBuf,model:std::process::Child}
impl CodexFixture {
    fn start(root:&std::path::Path,codex:&std::path::Path,path:&std::path::Path)->Self {
        use std::{process::{Command,Stdio},time::{Duration,Instant}};
        let state=root.join("model");
        let script=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/codex_fixture.py");
        let model=Command::new("python3").arg(&script).args(["serve","--state"]).arg(&state).args(["--codex"]).arg(codex)
            .args(["--delay","0.01","--no-hooks"]).env_clear().env("PATH",path).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let fixture=Self{state:state.clone(),codex:codex.to_owned(),model};
        let deadline=Instant::now()+Duration::from_secs(10);
        while !state.join("endpoint.json").exists(){assert!(Instant::now()<deadline,"model endpoint starts");std::thread::yield_now();}
        fixture
    }
}
impl Drop for CodexFixture {
    fn drop(&mut self) {
        use std::{process::{Command,Stdio},time::{Duration,Instant}};
        let _=Command::new(&self.codex).args(["app-server","daemon","stop"]).env("CODEX_HOME",self.state.join("codex-home"))
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        unsafe extern "C" {fn kill(pid:i32,signal:i32)->i32;}
        unsafe {kill(self.model.id() as i32,2);}
        // Let the fixture flush normally, but never wait indefinitely for a live child.
        for force in [false,true] {
            if force {let _=self.model.kill();}
            let deadline=Instant::now()+Duration::from_secs(2);
            loop {
                if !matches!(self.model.try_wait(),Ok(None)) {return;}
                if Instant::now()>=deadline {break;}
                std::thread::yield_now();
            }
        }
    }
}

/// helper.md 3-15,155-158: a bare agent in an externally started mux pane uses the same Chat behavior as native.
/// The user types `codex`, without a --remote option, in a new session on an existing tmux server. Codex 0.172 runs
/// such a TUI on its managed daemon (a copy of Codex under CODEX_HOME/packages that the first TUI starts and that
/// outlives it): the daemon holds the rollout, the TUI none. Chat follows the TUI to it (connection.rs `shared`). A
/// second TUI started later in the same folder shares the daemon: its chat binds its own conversation, never the
/// first's, and the first chat, whose TUI could now be showing either, never takes the second's.
#[test]
fn codex_typed_in_a_new_tmux_session_binds_and_delivers_the_reply() {
    if isolation::isolated() { return; }
    // The pinned Codex (isolation::tool), its own folder first on every PATH below: never whichever the host has
    // installed. Only its folder: build/test-tools/bin also holds a tmux, and a client typed in the pane must be the
    // harness server's own tmux, or the helper rightly refuses its control stream.
    let binary = isolation::tool("codex");
    let folder = std::fs::canonicalize(&binary).unwrap().parent().unwrap().to_owned();
    let (mut tmux, origin) = Tmux::launch(&[("SHELL", "/bin/bash")]).serve(1);
    let quote=|path:&std::path::Path|format!("'{}'",path.to_str().unwrap().replace('\'', "'\\''"));
    let path=std::env::join_paths(std::iter::once(folder).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
    let new=format!("PATH={} tmux -f /dev/null -CC new-session -s codex-typed /bin/bash\n",quote(std::path::Path::new(&path)));
    tmux.pty(10,commands::PtySend::ID,api::PtySendParams{object:4,bytes:new.into_bytes()}.encoded());
    tmux.until(&|t|t.client(origin).is_some());
    tmux.backend=tmux.client(origin).expect("new tmux session is adopted");
    tmux.send(11,commands::MuxOpen::ID,api::MuxOpenParams{features:None,object:3,key:api::MuxKey::Backend(api::MuxKeyBackend{id:tmux.backend})}.encoded());
    let pane=|tmux:&mut Tmux,target:&str|{
        tmux.until(&|t|t.trees.get(&3).is_some_and(|tree|tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.target.as_deref()==Some(target))));
        tmux.trees[&3].sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).find(|p|p.target.as_deref()==Some(target)).expect("new native pane").id
    };
    let target=String::from_utf8(Tmux::command(&tmux.child.root,"tmux").args(["display-message","-p","-t","codex-typed","#{pane_id}"]).output().unwrap().stdout).unwrap().trim().to_owned();
    assert!(!target.is_empty(),"the new tmux session has a native pane");
    let first=pane(&mut tmux,&target);
    let fixture=CodexFixture::start(&tmux.child.root,&binary,std::path::Path::new(&path));
    let (state,home)=(fixture.state.clone(),fixture.state.join("codex-home"));
    let launch=format!("cd {}; PATH={} CODEX_HOME={} codex --no-alt-screen\n",quote(&state.join("work")),quote(std::path::Path::new(&path)),quote(&home));
    tmux.pty(100,commands::PtyOpen::ID,api::PtyOpenParams{object:100,pane:first,grid:None,above:None}.encoded());
    tmux.until(&|t|t.results.contains_key(&100));
    tmux.pty(101,commands::PtySend::ID,api::PtySendParams{object:100,bytes:launch.clone().into_bytes()}.encoded());
    tmux.call(102,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:101,key:api::ChatKey::List}.encoded());
    let chat=|tmux:&Tmux,pane:u16|tmux.chats.as_ref().and_then(|list|list.chats.iter().find(|chat|chat.terminal==Some(pane))).map(|chat|chat.chat);
    tmux.until(&|t|chat(t,first).is_some());
    let screen=|tmux:&Tmux,target:&str|String::from_utf8_lossy(&Tmux::command(&tmux.child.root,"tmux").args(["capture-pane","-p","-t",target]).output().unwrap().stdout).into_owned();
    let one=chat(&tmux,first).unwrap_or_else(||panic!("Codex is discovered in the tmux pane: {:?}\n{}",tmux.chats,screen(&tmux,&target)));
    tmux.call(103,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:102,key:api::ChatKey::Chat(api::ChatKeyChat{chat:one})}.encoded());
    tmux.call(104,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:103,key:api::ChatKey::Open(api::ChatKeyOpen{chat:one})}.encoded());
    tmux.until(&|t|t.listings.get(&102).is_some_and(|listing|listing.value.conversation.is_some()&&listing.value.transcript.is_some()&&listing.value.model.is_some()));
    let value=tmux.listings.get(&102).expect("Codex listing").value.clone();
    assert_ne!(value.attention.as_deref(),Some("permission denied"),"{value:?}");
    assert!(value.conversation.is_some()&&value.transcript.is_some()&&value.model.is_some(),"Codex must bind session, transcript and model: {value:?}");
    // The TUI holds no rollout: its managed daemon does, a copy of Codex under the fixture's own home.
    let transcript=std::path::PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(value.transcript.clone().unwrap()));
    assert!(transcript.starts_with(std::fs::canonicalize(&home).unwrap()),"{transcript:?}");
    assert!(home.join("app-server-daemon/daemon.pid").exists(),"the TUI runs on Codex's managed daemon, not a private server");
    let text="bare mux Codex reply";
    tmux.call(105,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat:one,text:text.into(),mode:api::ChatMode::PROMPT,attachments:Vec::new()}.encoded());
    tmux.until(&|t|t.records.get(&103).is_some_and(|records|records.records.iter().any(|record|record.text==format!("Local fixture reply: {text}")))&&t.listings.get(&102).is_some_and(|listing|!listing.value.busy));
    assert!(tmux.records.get(&103).is_some_and(|records|records.records.iter().any(|record|record.text==format!("Local fixture reply: {text}"))),"Chat receives the assistant reply");
    assert!(!tmux.listings[&102].value.busy,"Chat completes after the terminal replies");
    // A second TUI on the same daemon, in the same folder: its own conversation, never the first chat's.
    let first_conversation=value.conversation.clone();
    let output=Tmux::command(&tmux.child.root,"tmux").args(["new-window","-d","-P","-F","#{pane_id}","-t","codex-typed","/bin/bash"]).output().unwrap();
    let second=pane(&mut tmux,String::from_utf8(output.stdout).unwrap().trim());
    tmux.pty(200,commands::PtyOpen::ID,api::PtyOpenParams{object:200,pane:second,grid:None,above:None}.encoded());
    tmux.until(&|t|t.results.contains_key(&200));
    tmux.pty(201,commands::PtySend::ID,api::PtySendParams{object:200,bytes:launch.into_bytes()}.encoded());
    tmux.until(&|t|chat(t,second).is_some());
    let two=chat(&tmux,second).expect("the second Codex is discovered");
    tmux.call(202,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:202,key:api::ChatKey::Chat(api::ChatKeyChat{chat:two})}.encoded());
    tmux.until(&|t|t.listings.get(&202).is_some_and(|listing|listing.value.conversation.is_some()));
    let second_conversation=tmux.listings.get(&202).and_then(|listing|listing.value.conversation.clone());
    assert!(second_conversation.is_some()&&second_conversation!=first_conversation,"the second TUI binds its own conversation: {second_conversation:?}, first {first_conversation:?}");
    // The first chat's binding now is uncertain (its TUI could show either): it ends, and stays off the second's.
    tmux.until(&|t|t.listings.get(&102).is_some_and(|listing|listing.value.conversation!=first_conversation));
    let first_now=tmux.listings.get(&102).and_then(|listing|listing.value.conversation.clone());
    assert_eq!(first_now,None,"the first chat lets go and never takes the second TUI's conversation (second {second_conversation:?})");
}

/// The same in the helper's own (native) pane: Codex run by its path (no shell function, no Dispatch launcher in
/// between) is Codex's default TUI on its managed daemon, and its chat binds that daemon's conversation of this TUI.
#[test]
fn codex_run_bare_in_a_native_pane_binds_its_daemons_conversation() {
    if isolation::isolated() { return; }
    let binary = isolation::tool("codex");
    let codex = std::fs::canonicalize(&binary).unwrap();
    let (mut tmux, origin) = Tmux::launch(&[("SHELL", "/bin/bash")]).serve(1);
    let fixture=CodexFixture::start(&tmux.child.root,&binary,std::path::Path::new(&std::env::var_os("PATH").unwrap_or_default()));
    let home=fixture.state.join("codex-home");
    let quote=|path:&std::path::Path|format!("'{}'",path.to_str().unwrap().replace('\'', "'\\''"));
    let launch=format!("cd {}; CODEX_HOME={} {} --no-alt-screen\n",quote(&fixture.state.join("work")),quote(&home),quote(&codex));
    tmux.pty(20,commands::PtySend::ID,api::PtySendParams{object:4,bytes:launch.into_bytes()}.encoded());
    tmux.call(21,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:301,key:api::ChatKey::List}.encoded());
    tmux.until(&|t|t.chats.as_ref().is_some_and(|list|list.chats.iter().any(|chat|chat.terminal==Some(origin))));
    let chat=tmux.chats.as_ref().and_then(|list|list.chats.iter().find(|chat|chat.terminal==Some(origin))).expect("Codex is discovered in the native pane").chat;
    tmux.call(22,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:302,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded());
    tmux.call(23,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:303,key:api::ChatKey::Open(api::ChatKeyOpen{chat})}.encoded());
    tmux.until(&|t|t.listings.get(&302).is_some_and(|listing|listing.value.conversation.is_some()&&listing.value.transcript.is_some()));
    let value=tmux.listings.get(&302).expect("Codex listing").value.clone();
    assert!(value.conversation.is_some()&&value.transcript.is_some(),"Codex must bind session and transcript: {value:?}");
    assert!(home.join("app-server-daemon/daemon.pid").exists(),"the TUI runs on Codex's managed daemon, not a private server");
    let text="bare native Codex reply";
    tmux.call(24,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:text.into(),mode:api::ChatMode::PROMPT,attachments:Vec::new()}.encoded());
    tmux.until(&|t|t.records.get(&303).is_some_and(|records|records.records.iter().any(|record|record.text==format!("Local fixture reply: {text}"))));
    assert!(tmux.records.get(&303).is_some_and(|records|records.records.iter().any(|record|record.text==format!("Local fixture reply: {text}"))),"Chat receives the assistant reply");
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
    // One program, as a Mac's explicit command runs it (`exec -l <command>`, native.rs prepare).
    let command = format!("python3 -c '{}'", program.replace('\'', "'\\''"));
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
