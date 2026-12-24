use super::*;
use std::os::unix::{fs::PermissionsExt,ffi::OsStringExt};

#[test]
fn a_launcher_in_a_verified_external_pane_uses_that_panes_hook_owner() {
    let mut app=App::new();
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    let helper=std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into());
    let directory=std::fs::File::open(&app.root).unwrap();
    let socket=socket_in(&app.root,&directory,"hooks.sock").into_os_string().into_string().unwrap();
    // An external server: the pinned tmux itself, never the integration's `tmux` (a Mac pane's command has the startup
    // wrappers first on PATH), whose sessions a helper shell starts get no hook endpoint (the test of a typed session
    // below).
    struct Server(String);
    impl Drop for Server {fn drop(&mut self){let _=Command::new(isolation::tool("tmux")).args(["-S",&self.0,"kill-server"]).stdout(Stdio::null()).stderr(Stdio::null()).status();}}
    let server=Server(socket);
    let bin=app.root.join("bin");std::fs::create_dir(&bin).unwrap();
    let marker=app.root.join("executed");let status=app.root.join("status");let log=app.root.join("launch.log");
    codex(&bin.join("codex"),&marker);
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let native=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:native})}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&!t.tree.sessions.is_empty())))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    app.call(4,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:t.tree.sessions[0].id,command:Some(script(&format!("{1} -S {0} -f /dev/null new-session -d -s fixture /bin/sh; {1} -S {0} -CC attach -t fixture; exec /bin/sh",quote(&server.0),quote(isolation::tool("tmux").to_str().unwrap())))),..Default::default()}.encoded());let carrier=api::MuxCreated::decode(&app.result(4)).unwrap().pane;
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==carrier&&p.foreground.iter().any(|p|p.name=="tmux")))));
    app.call(3,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::TMUX,enabled:true,close_launching:false}.encoded());app.result(3);

    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(b))) if b.backends.backends.iter().any(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let backend=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()).unwrap().id;
    app.call(5,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:3,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(5);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|!p.foreground.is_empty()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let window=t.tree.sessions[0].windows[0].id;let pane=t.tree.sessions[0].windows[0].panes[0].id;
    let endpoint=Command::new(isolation::tool("tmux")).args(["-S",&server.0,"show-environment","-g","DISPATCH_HELPER_ENDPOINT"]).output().unwrap();
    assert!(endpoint.status.success());let endpoint=String::from_utf8(endpoint.stdout).unwrap();let endpoint=endpoint.trim().split_once('=').unwrap().1;
    let denied=Command::new(&helper).args(["launch","codex"]).env("DISPATCH_HELPER_ENDPOINT",endpoint).env("PATH",format!("{}:/usr/bin:/bin",bin.display())).output().unwrap();
    assert!(!denied.status.success());assert!(!marker.exists(),"an unrelated process must not borrow a pane's hook authority");
    for generation in 0..2 {
        let _=std::fs::remove_file(&status);let _=std::fs::remove_file(&marker);
        let config=app.root.join(format!("custom-{generation}"));
    let command=format!("CODEX_HOME={} PATH={}:\"$PATH\" {} launch codex > {} 2>&1; {}",quote(config.to_str().unwrap()),quote(bin.to_str().unwrap()),quote(helper.to_str().unwrap()),quote(log.to_str().unwrap()),status_to(&status));
    let sent=Command::new(isolation::tool("tmux")).args(["-S",&server.0,"send-keys","-t","fixture:0.0","-l",&command]).status().unwrap();assert!(sent.success());
    assert!(Command::new(isolation::tool("tmux")).args(["-S",&server.0,"send-keys","-t","fixture:0.0","Enter"]).status().unwrap().success());
    let until=Instant::now()+Duration::from_secs(10);
    for _ in 0.. {if marker.exists(){break}assert!(Instant::now()<until,"launcher did not execute: {:?}",std::fs::read_to_string(&log));io::wait(&[],Some(10));}
    // Planned first (no `enabled`: nothing is written), and applied only where planned in this test's root: a helper
    // that cannot read the launch's CODEX_HOME falls back to the account's own home, which a test must never write.
    let path=config.join("hooks.json");
    app.call(30+generation,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"codex".into(),enabled:None,chat:None,terminal:Some(pane)}.encoded());
    let planned=api::ChatSetup::decode(&app.result(30+generation)).unwrap();
    assert_eq!(planned.edits.iter().map(|e|std::path::PathBuf::from(std::ffi::OsString::from_vec(e.path.clone()))).collect::<Vec<_>>(),vec![path.clone()],"the plan stays in the test's root");
    app.call(20+generation,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"codex".into(),enabled:Some(true),chat:None,terminal:Some(pane)}.encoded());
    let applied=api::ChatSetup::decode(&app.result(20+generation)).unwrap();
    assert_eq!(applied.edits.iter().map(|e|std::path::PathBuf::from(std::ffi::OsString::from_vec(e.path.clone()))).collect::<Vec<_>>(),vec![path.clone()]);
    assert_eq!(std::fs::read(&path).unwrap(),applied.edits[0].after.clone().unwrap());
    assert!(!app.root.join("codex/hooks.json").exists(),"the pane owner's account settings must stay untouched");
    assert!(Command::new(isolation::tool("tmux")).args(["-S",&server.0,"send-keys","-t","fixture:0.0","Enter"]).status().unwrap().success());
    for _ in 0.. {if status.exists(){break}assert!(Instant::now()<until,"launcher did not finish: {:?}",std::fs::read_to_string(&log));io::wait(&[],Some(10));}
    assert_eq!((std::fs::read_to_string(&status).unwrap().trim().to_owned(),std::fs::read_to_string(&marker).ok()),("0".into(),Some("executed".into())),"{}",std::fs::read_to_string(&log).unwrap());
        if generation==0 {
            // Switch to an owned control client before ending the original native carrier.
            app.call(6,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:window,detached:true}.encoded());app.result(6);
            let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&!t.tree.detached.is_empty())))else{unreachable!()};
            let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
            app.call(7,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:t.tree.detached[0].id,detached:false}.encoded());app.result(7);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&t.tree.detached.is_empty()&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|!p.foreground.is_empty()))));
            app.call(8,commands::MuxKill::PART,commands::MuxKill::ID,api::MuxKillParams{node:carrier}.encoded());app.result(8);
        }
    }
    drop(server);app.end();assert!(!std::path::Path::new(endpoint).exists(),"the final physical owner must release its hook endpoint");
}

/// A helper a test runner starts with the account's own HOME (as the app's XCTest host and its in-app helper run) and
/// its test root (DISPATCH_TEST_ROOT) keeps to that root: its home is the root's `home`, and an install for an agent
/// that names no folder of its own plans in it, never in the account's ~/.codex (such a run wrote the user's real
/// hooks.json). Planned only (`enabled` none: nothing is written), so a regression cannot write the real home.
#[test]
fn a_test_helper_with_the_accounts_home_plans_in_its_test_root() {
    let account = Command::new("/bin/sh").args(["-c", "eval echo ~$(id -un)"]).output().unwrap();
    let account = PathBuf::from(String::from_utf8(account.stdout).unwrap().trim());
    assert!(account.is_absolute() && account.is_dir(), "the account's home: {}", account.display());
    let mut app = App::configured(false, |_, command| { command.env("HOME", &account).env_remove("CODEX_HOME"); });
    app.call(1, commands::ChatSetup::PART, commands::ChatSetup::ID, api::ChatSetupParams { harness: "codex".into(), enabled: None, chat: None, terminal: None }.encoded());
    let planned = api::ChatSetup::decode(&app.result(1)).unwrap();
    let paths = planned.edits.iter().map(|e| PathBuf::from(std::ffi::OsString::from_vec(e.path.clone()))).collect::<Vec<_>>();
    assert_eq!(paths, vec![app.root.join("home/.codex/hooks.json")], "the plan stays in the test's root");
    app.end();
}

/// An earlier version's Pi extension, as its receipt names it, is updated in place: a plan writes nothing and says Pi
/// must reload it, the install writes this version and its receipt, and the next plan finds nothing to do.
#[test]
fn an_earlier_pi_extension_is_updated_to_this_version() {
    let mut app = App::configured(false, |root, command| { command.env("HOME", root).env("PI_CODING_AGENT_DIR", root.join("pi")); });
    let (script, receipt) = (app.root.join("pi/extensions/dispatch-chat.js"), app.root.join("pi/dispatch/pi-chat-installation.json"));
    let earlier = b"// Dispatch's opt-in bridge for an existing interactive Pi session.\n// an earlier version\n".to_vec();
    let digest = |bytes: &[u8]| messages::sha256::hash(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
    for file in [&script, &receipt] { std::fs::create_dir_all(file.parent().unwrap()).unwrap(); }
    std::fs::write(&script, &earlier).unwrap();
    std::fs::write(&receipt, format!(r#"{{"schema":1,"owner":"Dispatch Pi chat extension","path":"{}","sha256":"{}"}}"#, script.display(), digest(&earlier))).unwrap();
    let current = include_bytes!("../../src/parts/chat/pi.js");
    for (call, enabled, restart, written) in [(1, None, true, &earlier[..]), (2, Some(true), true, current), (3, None, false, current)] {
        app.call(call, commands::ChatSetup::PART, commands::ChatSetup::ID, api::ChatSetupParams { harness: "pi".into(), enabled, chat: None, terminal: None }.encoded());
        let setup = api::ChatSetup::decode(&app.result(call)).unwrap();
        assert_eq!((setup.installed, setup.restart), (true, restart), "call {call}");
        assert!(std::fs::read(&script).unwrap() == written, "call {call}: the script on disk");
    }
    assert!(std::fs::read_to_string(&receipt).unwrap().contains(&digest(current)));
    app.end();
}

/// A Codex at `path` that says it takes `--no-daemon` when asked for its help, otherwise writes `executed` to `marker`
/// and reads a line. Its configuration folder is read from its environment (CODEX_HOME), which Darwin shows only of a
/// program that is not the system's own: there it is built from source, not a /bin/sh script. A script there made the
/// helper fall back to the account's real home, and the test installed hooks in the user's own ~/.codex.
fn codex(path:&std::path::Path,marker:&std::path::Path) {
    if !cfg!(target_os="macos") {
        let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
        std::fs::write(path,format!("#!/bin/sh\n[ \"$1\" = --help ] && {{ echo --no-daemon; exit 0; }}\nprintf executed > {}\nread line\n",quote(marker.to_str().unwrap()))).unwrap();
        std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o700)).unwrap();
        return
    }
    let marker=marker.to_str().unwrap();
    assert!(!marker.contains(['"','\\']),"a marker path a C string holds as it is");
    let source=path.with_extension("c");
    std::fs::write(&source,format!("#include <stdio.h>\n#include <string.h>\nint main(int count,char**words){{if(count>1&&!strcmp(words[1],\"--help\")){{puts(\"--no-daemon\");return 0;}}FILE*f=fopen(\"{marker}\",\"w\");if(!f)return 1;fputs(\"executed\",f);fclose(f);char line[4096];if(!fgets(line,sizeof line,stdin))return 0;return 0;}}\n")).unwrap();
    let compiled=Command::new("/usr/bin/cc").arg(&source).arg("-o").arg(path).env("TMPDIR",path.parent().unwrap()).output().unwrap();
    assert!(compiled.status.success(),"{}",String::from_utf8_lossy(&compiled.stderr));
    std::fs::remove_file(source).unwrap();
}

/// A copy of cat at `path`, as an agent's own executable: Darwin kills a copy of a platform binary (`/bin/cat`) at
/// exec, so there it is cat built from source (the submission tests build their agents with /usr/bin/cc too).
fn cat(path:&std::path::Path) {
    if !cfg!(target_os="macos") {std::fs::copy("/bin/cat",path).unwrap();return}
    let source=path.with_extension("c");
    std::fs::write(&source,"#include <unistd.h>\nint main(void){char b[4096];ssize_t n;while((n=read(0,b,sizeof b))>0)if(write(1,b,(size_t)n)!=n)return 1;return 0;}\n").unwrap();
    let compiled=Command::new("/usr/bin/cc").arg(&source).arg("-o").arg(path).env("TMPDIR",path.parent().unwrap()).output().unwrap();
    assert!(compiled.status.success(),"{}",String::from_utf8_lossy(&compiled.stderr));
    std::fs::remove_file(source).unwrap();
}

#[test]
fn an_exited_agent_retires_its_listing_without_ending_its_shell_or_another_agent() {
    let mut app=App::new();
    let bin=app.root.join("bin");std::fs::create_dir(&bin).unwrap();
    let binary=bin.join("codex");cat(&binary);
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let native=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    let mut panes=Vec::new();
    for call in 2..4 {
        app.call(call,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:native,command:Some(script(&format!("'{}'; exec /bin/sh",binary.display()))),..Default::default()}.encoded());
        panes.push(api::MuxCreated::decode(&app.result(call)).unwrap().pane);
    }
    app.call(4,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:10,key:api::ChatKey::List}.encoded());app.result(4);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==10&&v.list.as_ref().is_some_and(|l|l.chats.len()==2))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let chats=panes.iter().map(|pane|v.list.as_ref().unwrap().chats.iter().find(|row|row.terminal==Some(*pane)).unwrap().chat).collect::<Vec<_>>();
    for (i,chat) in chats.iter().enumerate() {
        app.call(5+i as u64,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:11+i as u32,key:api::ChatKey::Chat(api::ChatKeyChat{chat:*chat})}.encoded());app.result(5+i as u64);
        app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==11+i as u32&&v.listing.as_ref().is_some_and(|l|l.value.process.is_some()))));
    }
    app.call(7,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:20,pane:panes[0],grid:None,above:None}.encoded());app.result(7);
    app.call(8,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:20,bytes:vec![4]}.encoded());app.result(8);
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==11&&v.listing.is_none())));
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==10&&v.list.as_ref().is_some_and(|l|l.chats.len()==1&&l.chats[0].chat==chats[1]&&l.chats[0].terminal==Some(panes[1])))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    // 0.1.9 core/src/dispatch/list.rs: only terminals with an agent binding have a row.
    let expected=vec![(chats[1],Some(panes[1]))];
    assert_eq!(v.list.unwrap().chats.iter().map(|row|(row.chat,row.terminal)).collect::<Vec<_>>(),expected);
    app.call(9,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane:panes[0]}.encoded());
    assert!(commands::MuxProcess::read_result(&app.result(9)).unwrap().process.is_some(),"the owned shell survives its agent");
    app.call(10,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat:chats[0]}.encoded());
    let Envelope::Result(left)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==10))else{unreachable!()};
    app.call(11,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat:chats.iter().max().unwrap()+1}.encoded());
    let Envelope::Result(unknown)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==11))else{unreachable!()};
    assert_eq!((left.outcome,unknown.outcome),(Outcome::Error("unavailable: No verified harness is bound to this terminal".into()),Outcome::Error(std::io::Error::from(std::io::ErrorKind::NotFound).to_string())));
    app.call(12,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:20,bytes:format!("'{}'\n",binary.display()).into_bytes()}.encoded());app.result(12);
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==10&&v.list.as_ref().is_some_and(|l|l.chats.iter().any(|row|row.chat!=chats[0]&&row.terminal==Some(panes[0]))))));
    app.call(13,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat:chats[0]}.encoded());
    let Envelope::Result(replaced)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==13))else{unreachable!()};
    assert_eq!(replaced.outcome,Outcome::Error("destination_changed: The agent conversation changed.".into()));
    app.end();
}

#[test]
fn a_launcher_runs_when_hook_configuration_is_not_granted() {
    let mut app=App::peer(true);
    let bin=app.root.join("bin");std::fs::create_dir(&bin).unwrap();
    let marker=app.root.join("executed");let status=app.root.join("status");
    std::fs::write(bin.join("codex"),format!("#!/bin/sh\n[ \"$1\" = --help ] && {{ echo --no-daemon; exit 0; }}\nprintf executed > '{}'\n",marker.display())).unwrap();
    std::fs::set_permissions(bin.join("codex"),std::fs::Permissions::from_mode(0o700)).unwrap();
    let directory=app.root.join("codex");std::fs::create_dir(&directory).unwrap();
    let hooks=directory.join("hooks.json");std::fs::write(&hooks,b"unchanged").unwrap();
    let mut capabilities=api::permission_capability_names::ALL.iter().filter(|name|**name!=api::permission_capability_names::HOOKS_CONFIGURE).map(|name|(*name).to_owned()).collect::<Vec<_>>();capabilities.sort();
    let grant=api::PermissionGrant{capabilities};
    app.call(1,commands::PermissionSet::PART,commands::PermissionSet::ID,grant.encoded());
    assert_eq!(api::PermissionGrant::decode(&app.result(1)),Some(grant));
    let helper=std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into());
    app.call(2,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(format!("PATH='{}':\"$PATH\" '{}' launch codex; {}; exec /bin/sh",bin.display(),PathBuf::from(helper).display(),status_to(&status))),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(2)).unwrap().pane;
    let until=Instant::now()+Duration::from_secs(10);
    for _ in 0..{if status.exists(){break}assert!(Instant::now()<until,"native launcher did not finish");io::wait(&[],Some(10));}
    assert_eq!((std::fs::read_to_string(&status).unwrap().trim().to_owned(),std::fs::read_to_string(&marker).ok()),("0".into(),Some("executed".into())));
    app.call(3,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"codex".into(),enabled:Some(true),terminal:Some(pane),..Default::default()}.encoded());
    let Envelope::Result(result)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==3))else{unreachable!()};
    assert!(matches!(result.outcome,Outcome::Error(ref reason) if reason.contains("permission_denied")));
    assert_eq!(std::fs::read(hooks).unwrap(),b"unchanged");
    app.end();
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_keeps_a_new_thread_and_publishes_its_native_reply() {
    let mut app=App::new();
    let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let state=app.root.join("state");
        struct Server(Child);
        impl Drop for Server {fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}}
        let _server=Server(Command::new("/usr/bin/python3").arg(checkout.join("scripts/codex_fixture.py")).args(["serve","--state"]).arg(&state).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let until=Instant::now()+Duration::from_secs(20);
        for _ in 0..{if state.join("endpoint.json").exists(){break}assert!(Instant::now()<until,"fixture did not start");io::wait(&[],Some(10));}
        std::fs::write(state.join("codex-home/hooks.json"),b"{\"hooks\":{}}").unwrap();
        for path in [state.join("codex-home/config.toml"),state.join("codex-home/hooks.json")]{std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o600)).unwrap();}
        let codex=std::env::var_os("DISPATCH_TEST_CODEX").unwrap_or_else(||"codex".into());
        let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
        let launch=format!("/usr/bin/python3 {} launch --state {} --codex {}; exec /bin/sh",quote(checkout.join("scripts/codex_fixture.py").as_os_str()),quote(state.as_os_str()),quote(&codex));
        app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(launch),..Default::default()}.encoded());
        let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
        app.call(90,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:90,pane,grid:None,above:None}.encoded());app.result(90);
        app.call(2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:10,key:api::ChatKey::List}.encoded());app.result(2);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==10&&v.list.as_ref().is_some_and(|l|l.chats.iter().any(|c|c.terminal==Some(pane)&&c.harness=="Codex")))))else{unreachable!()};
        let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let chat=v.list.unwrap().chats.iter().find(|c|c.terminal==Some(pane)).unwrap().chat;
        for (call,object,key) in [(3,11,api::ChatKey::Chat(api::ChatKeyChat{chat})),(4,12,api::ChatKey::Open(api::ChatKeyOpen{chat}))]{app.call(call,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object,key}.encoded());app.result(call);}
        app.call(5,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat}.encoded());app.result(5);
        app.call(6,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"native history λ".into(),..Default::default()}.encoded());
        assert_eq!(commands::ChatSend::read_result(&app.result(6)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
        app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==12&&v.records.as_ref().is_some_and(|r|r.records.iter().any(|r|r.completed&&r.text=="Local fixture reply: native history λ")))));
    }));
    if outcome.is_err(){
        if let Some(state)=app.records.iter().rev().find_map(|e|{let Envelope::Notify(n)=e else{return None};let Some(Notify::Pty(notify::Pty::State(update)))=Notify::read(n.part,n.notify,&n.data)else{return None};update.state.or(update.final_state)}){eprintln!("Codex terminal: {}",state.lines.iter().map(|line|String::from_utf8_lossy(&line.text)).collect::<Vec<_>>().join("\n"));}
    }
    app.end();
    if let Err(error)=outcome{std::panic::resume_unwind(error)}
}

#[test]
#[ignore="needs real Claude Code against the existing localhost fixture"]
fn a_terminal_install_uses_its_verified_agents_custom_profile() { claude(false); }

#[test]
#[ignore="needs real Claude Code against the existing localhost fixture"]
fn claude_reads_its_native_model_catalog() { claude(true); }

fn claude(catalog:bool) {
    let mut app=App::peer(true);
    app.call(1,commands::PermissionSet::PART,commands::PermissionSet::ID,api::PermissionGrant{capabilities:api::permission_capability_names::ALL.iter().map(|name|(*name).to_owned()).collect()}.encoded());app.result(1);
    let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let script=checkout.join("scripts/claude_fixture.py");let state=app.root.join("state");
    let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
    app.call(2,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,command:Some(format!("/usr/bin/python3 {} serve --state {}",quote(script.as_os_str()),quote(state.as_os_str()))),..Default::default()}.encoded());app.result(2);
    let until=Instant::now()+Duration::from_secs(15);
    for _ in 0..{if state.join("endpoint.json").exists(){break}assert!(Instant::now()<until,"Claude fixture did not start");io::wait(&[],Some(10));}
    let claude=std::env::var_os("DISPATCH_TEST_CLAUDE").unwrap_or_else(||"claude".into());
    let command=format!("/usr/bin/python3 {} launch --state {} --claude {} --integration",quote(script.as_os_str()),quote(state.as_os_str()),quote(&claude));
    app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,command:Some(command),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(3)).unwrap().pane;
    app.call(4,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:1,key:api::ChatKey::List}.encoded());app.result(4);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==1&&v.list.as_ref().is_some_and(|l|l.chats.iter().any(|row|row.terminal==Some(pane)&&row.harness=="Claude Code")))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let chat=v.list.unwrap().chats.iter().find(|row|row.terminal==Some(pane)&&row.harness=="Claude Code").unwrap().chat;
    let path=state.join("claude-home/settings.json");let before=std::fs::read(&path).unwrap();
    app.call(5,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"claude".into(),terminal:Some(pane),..Default::default()}.encoded());
    let audit=commands::ChatSetup::read_result(&app.result(5)).unwrap();
    assert_eq!(audit.edits.iter().map(|edit|edit.path.clone()).collect::<Vec<_>>(),vec![path.as_os_str().as_encoded_bytes().to_vec()]);
    assert_eq!(std::fs::read(&path).unwrap(),before);
    app.call(6,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"claude".into(),enabled:Some(true),terminal:Some(pane),..Default::default()}.encoded());
    let applied=commands::ChatSetup::read_result(&app.result(6)).unwrap();
    assert_eq!(applied,api::ChatSetup{status:api::ChatSetupStatus(1),installed:true,restart:true,..audit.clone()});
    assert_eq!(std::fs::read(&path).unwrap(),audit.edits[0].after.clone().unwrap());
    assert!(!app.root.join(".claude/settings.json").exists(),"the unrelated account profile stays untouched");
    app.call(7,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:2,key:api::ChatKey::Open(api::ChatKeyOpen{chat})}.encoded());app.result(7);
    app.call(8,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"live transcript λ".into(),..Default::default()}.encoded());
    assert_eq!(commands::ChatSend::read_result(&app.result(8)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==2&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.kind==api::ChatKind::ASSISTANT&&record.text=="Local Claude fixture reply: live transcript λ")))));
    if catalog {
        app.call(91,commands::PermissionSet::PART,commands::PermissionSet::ID,api::PermissionGrant{capabilities:vec![api::permission_capability_names::AGENT_INSPECT.into()]}.encoded());app.result(91);
        app.call(9,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:3,key:api::ChatKey::Catalog(api::ChatKeyCatalog{chat,model:None})}.encoded());app.result(9);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Catalog(v))) if v.object==3&&v.catalog.as_ref().is_some_and(|catalog|!catalog.models.is_empty()))))else{unreachable!()};
        let Some(Notify::Chat(notify::Chat::Catalog(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let model=v.catalog.unwrap().models.into_iter().find(|model|model.choice.id!="dispatch-fixture"&&model.choice.id!="Default").unwrap().choice.id;
        app.call(10,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:4,key:api::ChatKey::Catalog(api::ChatKeyCatalog{chat,model:Some(model.clone())})}.encoded());app.result(10);
        app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Catalog(v))) if v.object==4&&v.catalog.as_ref().is_some_and(|catalog|catalog.efforts.iter().any(|effort|effort.id=="low")))));
        app.call(92,commands::PermissionSet::PART,commands::PermissionSet::ID,api::PermissionGrant{capabilities:api::permission_capability_names::ALL.iter().map(|name|(*name).to_owned()).collect()}.encoded());app.result(92);
        app.call(11,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:5,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded());app.result(11);
        app.call(12,commands::ChatModel::PART,commands::ChatModel::ID,api::ChatModelParams{chat,model,effort:Some("low".into())}.encoded());
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==5&&v.listing.as_ref().is_some_and(|listing|!listing.value.interactions.is_empty()))))else{unreachable!()};
        let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let form=v.listing.unwrap().value.interactions.remove(0);
        app.call(13,commands::ChatAnswer::PART,commands::ChatAnswer::ID,api::ChatAnswerParams{chat,interaction:form.id,answers:vec![api::ChatAnswer{question:form.questions[0].id.clone(),reply:api::ChatReply::Options(api::ChatReplyOptions{indices:vec![0]})}]}.encoded());
        assert_eq!(commands::ChatAnswer::read_result(&app.result(13)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
        assert_eq!(commands::ChatModel::read_result(&app.result(12)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
        app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==5&&v.listing.as_ref().is_some_and(|listing|!listing.value.busy&&listing.value.effort.as_deref()==Some("low")&&listing.value.interactions.is_empty()))));
        app.call(14,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat}.encoded());app.result(14);
    }
    app.end();
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_runs_typed_commands_and_confirms_model_choices() {
    let mut app=App::new();
    let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let state=app.root.join("state");
        struct Server(Child);
        impl Drop for Server {fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}}
        let _server=Server(Command::new("/usr/bin/python3").arg(checkout.join("scripts/codex_fixture.py")).args(["serve","--state"]).arg(&state).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let until=Instant::now()+Duration::from_secs(20);
        for _ in 0..{if state.join("endpoint.json").exists(){break}assert!(Instant::now()<until,"fixture did not start");io::wait(&[],Some(10));}
        let config=state.join("codex-home/config.toml");
        let current=std::fs::read_to_string(&config).unwrap();
        let catalog=checkout.join("DispatchTests/Fixtures/codex-command-models.json");
        std::fs::write(&config,format!("model_catalog_json = {:?}\n{current}",catalog.to_str().unwrap())).unwrap();
        std::fs::write(state.join("codex-home/hooks.json"),b"{\"hooks\":{}}").unwrap();
        for path in [state.join("codex-home/config.toml"),state.join("codex-home/hooks.json")]{std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o600)).unwrap();}
        let codex=std::env::var_os("DISPATCH_TEST_CODEX").unwrap_or_else(||"codex".into());
        let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
        let launch=format!("/usr/bin/python3 {} launch --state {} --codex {}; exec /bin/sh",quote(checkout.join("scripts/codex_fixture.py").as_os_str()),quote(state.as_os_str()),quote(&codex));
        app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(launch),..Default::default()}.encoded());
        let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
        app.call(90,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:90,pane,grid:None,above:None}.encoded());app.result(90);
        app.call(2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:10,key:api::ChatKey::List}.encoded());app.result(2);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==10&&v.list.as_ref().is_some_and(|l|l.chats.iter().any(|c|c.terminal==Some(pane)&&c.harness=="Codex")))))else{unreachable!()};
        let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let chat=v.list.unwrap().chats.iter().find(|c|c.terminal==Some(pane)).unwrap().chat;
        for (call,object,key) in [(3,11,api::ChatKey::Chat(api::ChatKeyChat{chat})),(4,12,api::ChatKey::Open(api::ChatKeyOpen{chat}))]{app.call(call,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object,key}.encoded());app.result(call);}
        app.call(5,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat}.encoded());app.result(5);
        app.call(6,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:"/status invalid".into()}.encoded());
        assert_eq!(commands::ChatCommand::read_result(&app.result(6)).unwrap(),api::ChatOutcome::Result(api::ChatOutcomeResult{title:"Command arguments".into(),text:"This command does not accept those arguments. Use its listed form.".into(),rejected:true}));
        app.call(7,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:"/status".into()}.encoded());
        let api::ChatOutcome::Result(status)=commands::ChatCommand::read_result(&app.result(7)).unwrap() else{panic!("native status result")};
        assert_eq!(status.title,"Session status");assert!(!status.rejected);assert!(status.text.contains("Dispatch fixture"));
        app.call(8,commands::ChatModel::PART,commands::ChatModel::ID,api::ChatModelParams{chat,model:"dispatch-fixture".into(),effort:Some("low".into())}.encoded());
        assert_eq!(commands::ChatModel::read_result(&app.result(8)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
        app.call(9,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:"/status".into()}.encoded());
        let api::ChatOutcome::Result(status)=commands::ChatCommand::read_result(&app.result(9)).unwrap() else{panic!("confirmed native status")};
        assert!(status.text.contains("low"));

    }));
    if outcome.is_err(){
        if let Some(state)=app.records.iter().rev().find_map(|e|{let Envelope::Notify(n)=e else{return None};let Some(Notify::Pty(notify::Pty::State(update)))=Notify::read(n.part,n.notify,&n.data)else{return None};update.state.or(update.final_state)}){eprintln!("Codex terminal: {}",state.lines.iter().map(|line|String::from_utf8_lossy(&line.text)).collect::<Vec<_>>().join("\n"));}
    }
    app.end();
    if let Err(error)=outcome{std::panic::resume_unwind(error)}
}

#[test]
fn a_verified_codex_executable_keeps_an_unfamiliar_version() {
    let mut app=App::new();
    let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let binary=app.root.join("codex");
    let compiled=Command::new("/usr/bin/cc").args(["-Wall","-Wextra","-Werror"]).arg(checkout.join("scripts/fixtures/exit-after-paste.c")).arg("-o").arg(&binary).env("TMPDIR",&app.root).output().unwrap();
    assert!(compiled.status.success(),"{}",String::from_utf8_lossy(&compiled.stderr));
    let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
    let command=format!("/usr/bin/python3 {} --binary {} --state {}",quote(checkout.join("scripts/submission_fixture.py").as_os_str()),quote(binary.as_os_str()),quote(app.root.join("boundary").as_os_str()));
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,command:Some(command),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:1,key:api::ChatKey::List}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==1&&v.list.as_ref().is_some_and(|list|list.chats.iter().any(|row|row.terminal==Some(pane)&&row.harness=="Codex")))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let chat=v.list.unwrap().chats.iter().find(|row|row.terminal==Some(pane)).unwrap().chat;
    app.call(3,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:2,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded());app.result(3);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==2&&v.listing.is_some())))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    assert_eq!(v.listing.unwrap().value.version,Some("99.0.0-test".into()));
    app.end();
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_owns_isolated_sides_and_preserves_the_main_conversation() {
    side(Side::Basic);
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_answers_and_skips_owned_side_questions() {
    side(Side::Questions);
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_confirms_model_changes_on_its_owned_sides() {
    side(Side::Model);
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_answers_and_skips_valid_main_native_questions() {
    side(Side::MainQuestions);
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_follows_native_question_answers_in_its_rollout() {
    side(Side::History);
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_keeps_async_questions_after_the_turn_and_submits_answers() {
    side(Side::Async);
}

#[test]
#[ignore="needs real Codex against the existing localhost fixture"]
fn codex_tracks_new_and_resumed_main_conversations() {
    side(Side::Session);
}

enum Side {Basic,Questions,MainQuestions,Async,History,Model,Session}
fn side(mode:Side) {
    let mut app=App::new();
    let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let state=app.root.join("state");
        struct Server(Child);
        impl Drop for Server {fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}}
        let _server=Server(Command::new("/usr/bin/python3").arg(checkout.join("scripts/codex_fixture.py")).args(["serve","--state"]).arg(&state).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let until=Instant::now()+Duration::from_secs(20);
        for _ in 0..{if state.join("endpoint.json").exists(){break}assert!(Instant::now()<until,"fixture did not start");io::wait(&[],Some(10));}
        let config=state.join("codex-home/config.toml");
        let current=std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config,current.replace("[features]\n","[features]\ndefault_mode_request_user_input = true\n")).unwrap();
        if matches!(mode,Side::Async){
            let catalog=state.join("models.json");
            std::fs::write(&catalog,r#"{"models":[{"slug":"dispatch-fixture","tool_mode":"code_mode_only","base_instructions":"You are an offline test fixture.","display_name":"Dispatch fixture","supported_reasoning_levels":[{"effort":"medium","description":"Fixture"}],"shell_type":"unified_exec","visibility":"list","supported_in_api":true,"priority":1,"support_verbosity":false,"truncation_policy":{"mode":"bytes","limit":10000},"experimental_supported_tools":["send_user_message_async"]}]}"#).unwrap();
            let current=std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config,format!("model_catalog_json = {:?}\n{current}",catalog.to_str().unwrap())).unwrap();
        }
        if matches!(mode,Side::Model){
            let current=std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config,format!("model_catalog_json = {:?}\n{current}",checkout.join("DispatchTests/Fixtures/codex-command-models.json").to_str().unwrap())).unwrap();
        }
        std::fs::write(state.join("codex-home/hooks.json"),b"{\"hooks\":{}}").unwrap();
        for path in [state.join("codex-home/config.toml"),state.join("codex-home/hooks.json")]{std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o600)).unwrap();}
        let codex=std::env::var_os("DISPATCH_TEST_CODEX").unwrap_or_else(||"codex".into());
        let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
        let launch=format!("/usr/bin/python3 {} launch --state {} --codex {}; exec /bin/sh",quote(checkout.join("scripts/codex_fixture.py").as_os_str()),quote(state.as_os_str()),quote(&codex));
        app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,command:Some(launch.clone()),..Default::default()}.encoded());
        let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
        app.call(2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:1,key:api::ChatKey::List}.encoded());app.result(2);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==1&&v.list.as_ref().is_some_and(|list|list.chats.iter().any(|row|row.terminal==Some(pane)&&row.harness=="Codex")))))else{unreachable!()};
        let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let chat=v.list.unwrap().chats.iter().find(|row|row.terminal==Some(pane)).unwrap().chat;
        app.call(3,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat}.encoded());app.result(3);
        app.call(4,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:2,key:api::ChatKey::Open(api::ChatKeyOpen{chat})}.encoded());app.result(4);
        app.call(5,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"main conversation seed".into(),..Default::default()}.encoded());app.result(5);
        app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==2&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.kind==api::ChatKind::ASSISTANT&&record.text.contains("main conversation seed"))))));
        if matches!(mode,Side::Session) {
            let settled=|state:&api::PtyState,prompt:&str| {
                let after=state.lines.iter().rposition(|line|String::from_utf8_lossy(&line.text).contains(prompt));
                let done=state.lines.iter().rposition(|line|String::from_utf8_lossy(&line.text).contains("Worked for"));
                matches!((after,done),(Some(after),Some(done)) if done>after)
            };
            app.call(60,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:60,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded());app.result(60);
            let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==60&&v.listing.as_ref().is_some_and(|state|!state.value.busy&&state.value.conversation.is_some()))))else{unreachable!()};
            let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let original=v.listing.unwrap().value.conversation.unwrap();
            app.call(61,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:61,pane,grid:None,above:None}.encoded());app.result(61);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(v))) if v.object==61&&v.state.as_ref().is_some_and(|state|settled(state,"main conversation seed")))));
            app.call(50,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"DISPATCH_SIDE_QUESTION original session".into(),..Default::default()}.encoded());app.result(50);
            let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==60&&v.listing.as_ref().is_some_and(|state|!state.value.interactions.is_empty()))))else{unreachable!()};
            let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let form=v.listing.unwrap().value.interactions.remove(0);let wanted=form.record.clone().unwrap();
            app.call(51,commands::ChatAnswer::PART,commands::ChatAnswer::ID,api::ChatAnswerParams{chat,interaction:form.id,answers:form.questions.iter().map(|q|api::ChatAnswer{question:q.id.clone(),reply:api::ChatReply::Text(api::ChatReplyText{text:"Original session answer".into()})}).collect()}.encoded());
            assert_eq!(commands::ChatAnswer::read_result(&app.result(51)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==2&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.id==wanted&&record.completed&&record.output.is_some())))));
            app.call(52,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:52,key:api::ChatKey::Output(api::ChatKeyOutput{chat,record:wanted.clone()})}.encoded());app.result(52);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Text(v))) if v.object==52&&v.text.as_ref().is_some_and(|text|text.contains("Original session answer")))));
            app.call(53,commands::ChatClose::PART,commands::ChatClose::ID,api::ChatCloseParams{object:52}.encoded());app.result(53);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(v))) if v.object==61&&v.state.as_ref().is_some_and(|state|settled(state,"DISPATCH_SIDE_QUESTION original session")))));
            app.call(62,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:"/new".into()}.encoded());app.result(62);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==60&&v.listing.as_ref().is_some_and(|state|state.value.conversation.as_ref().is_some_and(|id|id!=&original)))));
            app.call(63,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"DISPATCH_SIDE_QUESTION resumed lifecycle".into(),..Default::default()}.encoded());app.result(63);
            let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==60&&v.listing.as_ref().is_some_and(|state|!state.value.interactions.is_empty()))))else{unreachable!()};
            let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let form=v.listing.unwrap().value.interactions.remove(0);
            app.call(64,commands::ChatAnswer::PART,commands::ChatAnswer::ID,api::ChatAnswerParams{chat,interaction:form.id,answers:form.questions.iter().map(|q|api::ChatAnswer{question:q.id.clone(),reply:api::ChatReply::Text(api::ChatReplyText{text:"Session answer".into()})}).collect()}.encoded());
            assert_eq!(commands::ChatAnswer::read_result(&app.result(64)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==60&&v.listing.as_ref().is_some_and(|state|!state.value.busy&&state.value.interactions.is_empty()))));
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(v))) if v.object==61&&v.state.as_ref().is_some_and(|state|settled(state,"DISPATCH_SIDE_QUESTION resumed lifecycle")))));
            app.call(65,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:format!("/resume {original}")}.encoded());app.result(65);
            app.call(66,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:66,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded());app.result(66);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==66&&v.listing.as_ref().is_some_and(|state|state.value.conversation.as_deref()==Some(original.as_str())&&!state.value.busy))));
            app.call(67,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:67,key:api::ChatKey::Open(api::ChatKeyOpen{chat})}.encoded());app.result(67);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==67&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.id==wanted&&record.completed&&record.output.is_some())))));
            app.call(68,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:68,key:api::ChatKey::Output(api::ChatKeyOutput{chat,record:wanted})}.encoded());app.result(68);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Text(v))) if v.object==68&&v.text.as_ref().is_some_and(|text|text.contains("Original session answer")))));
            app.call(69,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:69,pane,grid:None,above:None}.encoded());app.result(69);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(v))) if v.object==69&&v.state.as_ref().is_some_and(|state|{let text=state.lines.iter().map(|line|String::from_utf8_lossy(&line.text)).collect::<Vec<_>>().join("\n");text.contains("DISPATCH_SIDE_QUESTION original session")&&text.contains("Ask Codex to do anything")}))));
            app.call(71,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"codex".into(),enabled:Some(true),chat:Some(chat),terminal:None}.encoded());
            assert!(commands::ChatSetup::read_result(&app.result(71)).unwrap().installed);
            app.call(70,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:"/exit".into()}.encoded());
            assert_eq!(commands::ChatCommand::read_result(&app.result(70)).unwrap(),api::ChatOutcome::Sent(api::ChatSent{written:true,uncertain:false,reason:None}));
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==66&&v.listing.is_none())));
            let shown=|e:&Envelope,object:u32,text:&str|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(v))) if v.object==object&&v.state.as_ref().is_some_and(|state|state.lines.iter().map(|line|String::from_utf8_lossy(&line.text)).collect::<Vec<_>>().join("\n").contains(text))));
            let mut previous=chat;
            for phase in 0..2 {
                let base=80+phase*10;let object=base as u32;
                app.call(base,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object,pane,grid:None,above:None}.encoded());app.result(base);
                app.call(base+1,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object,bytes:format!("{launch}\r").into_bytes()}.encoded());app.result(base+1);
                if phase==0 {
                    app.take(|e|shown(e,object,"Hooks need review"));
                    io::wait(&[],Some(250)); // The original trust walkthrough lets Codex finish opening its input handler.
                    app.call(110,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object,bytes:b"\r".to_vec()}.encoded());app.result(110);
                    app.take(|e|shown(e,object,"trust all"));
                    io::wait(&[],Some(250));
                    app.call(111,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object,bytes:b"t".to_vec()}.encoded());app.result(111);
                    let until=Instant::now()+Duration::from_secs(10);
                    for _ in 0..{if std::fs::read_to_string(&config).is_ok_and(|value|value.matches("trusted_hash").count()==12){break}assert!(Instant::now()<until,"real hook trust was not saved");io::wait(&[],Some(10));}
                    app.call(112,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object,bytes:vec![27]}.encoded());app.result(112);
                }
                let list=object+200;app.call(base+20,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:list,key:api::ChatKey::List}.encoded());app.result(base+20);
                let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==list&&v.list.as_ref().is_some_and(|list|list.chats.iter().any(|row|row.terminal==Some(pane)&&row.chat!=previous)))))else{unreachable!()};
                let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let current=v.list.unwrap().chats.iter().find(|row|row.terminal==Some(pane)&&row.chat!=previous).unwrap().chat;
                app.call(base+2,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat:current}.encoded());app.result(base+2);
                app.call(base+3,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object,key:api::ChatKey::Chat(api::ChatKeyChat{chat:current})}.encoded());app.result(base+3);
                if phase==0 {
                    app.call(base+4,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat:current,text:"/quit".into()}.encoded());app.result(base+4);
                    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==object&&v.listing.is_none())));previous=current;continue
                }
                app.call(base+4,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:120,key:api::ChatKey::Open(api::ChatKeyOpen{chat:current})}.encoded());app.result(base+4);
                app.call(base+5,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat:current,text:"approval check".into(),..Default::default()}.encoded());app.result(base+5);
                let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==object&&v.listing.as_ref().is_some_and(|listing|listing.value.interactions.iter().any(|form|form.approval)))))else{unreachable!()};
                let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let listing=v.listing.unwrap();let form=listing.value.interactions.into_iter().find(|form|form.approval).unwrap();assert!(form.questions[0].text.contains("DISPATCH_LOCAL_TOOL_OK"));
                let turn=form.turn.clone().expect("native approval turn");
                let key=format!("{}:{}:{}",listing.value.conversation.as_deref().unwrap(),turn,form.record.as_deref().and_then(|record|record.strip_prefix("tool-")).unwrap_or(&form.questions[0].text));
                assert_eq!(form.key,Some(key));
                app.call(121,commands::ChatAnswer::PART,commands::ChatAnswer::ID,api::ChatAnswerParams{chat:current,interaction:form.id,answers:vec![api::ChatAnswer{question:form.questions[0].id.clone(),reply:api::ChatReply::Options(api::ChatReplyOptions{indices:vec![0]})}]}.encoded());assert!(commands::ChatAnswer::read_result(&app.result(121)).unwrap().written);
                let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==120&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.kind==api::ChatKind::TOOL&&record.completed&&record.output.is_some())))))else{unreachable!()};
                let Some(Notify::Chat(notify::Chat::Records(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let record=v.records.unwrap().records.into_iter().find(|record|record.kind==api::ChatKind::TOOL&&record.completed&&record.output.is_some()).unwrap();assert_eq!(record.turn,Some(turn));let record=record.id;
                app.call(122,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:122,key:api::ChatKey::Output(api::ChatKeyOutput{chat:current,record})}.encoded());app.result(122);
                app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Text(v))) if v.object==122&&v.text.as_ref().is_some_and(|text|text.contains("DISPATCH_LOCAL_TOOL_OK")))));
            }
            return;
        }
        if matches!(mode,Side::Async) {
            app.call(6,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:3,key:api::ChatKey::Chat(api::ChatKeyChat{chat})}.encoded());app.result(6);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==3&&v.listing.as_ref().is_some_and(|state|!state.value.busy))));
            for (index,skip) in [false,true].into_iter().enumerate() {
                let text=format!("DISPATCH_ASYNC_QUESTION main pass-{index}");let call=10+index as u64*10;
                app.call(call,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text,..Default::default()}.encoded());app.result(call);
                let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==3&&v.listing.as_ref().is_some_and(|state|!state.value.busy&&state.value.interactions.iter().any(|form|!form.blocking)))))else{unreachable!()};
                let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
                let forms=v.listing.unwrap().value.interactions;assert_eq!(forms.len(),1);let form=&forms[0];
                assert_eq!((form.approval,form.blocking,form.questions.len()),(false,false,1));
                let question=&form.questions[0];assert_eq!((question.id.as_str(),question.text.as_str(),question.custom),("0","Which format should the ongoing work use?",true));
                let answer=if skip{api::ChatReply::Skip}else{api::ChatReply::Text(api::ChatReplyText{text:"Async custom answer".into()})};
                app.call(call+1,commands::ChatAnswer::PART,commands::ChatAnswer::ID,api::ChatAnswerParams{chat,interaction:form.id.clone(),answers:vec![api::ChatAnswer{question:question.id.clone(),reply:answer}]}.encoded());
                assert_eq!(commands::ChatAnswer::read_result(&app.result(call+1)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
                let answer=if skip{"Skipped"}else{"Async custom answer"};
                app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==2&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.kind==api::ChatKind::USER&&record.text.contains(answer))))));
                app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==3&&v.listing.as_ref().is_some_and(|state|!state.value.busy&&state.value.interactions.is_empty()))));
            }
            return;
        }
        for (index,read_only) in [true,false].into_iter().enumerate() {
            let call=10+index as u64*100;
            app.call(call,commands::ChatSide::PART,commands::ChatSide::ID,api::ChatSideParams{chat,question:"isolated side question".into(),read_only}.encoded());
            let side=commands::ChatSide::read_result(&app.result(call)).unwrap().chat;
            assert_ne!(side,chat);
            let object=10+index as u32;
            app.call(call+1,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object,key:api::ChatKey::Open(api::ChatKeyOpen{chat:side})}.encoded());app.result(call+1);
            app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==object&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.kind==api::ChatKind::ASSISTANT&&record.text.contains("isolated side question"))))));
            if matches!(mode,Side::Model){
                let listing=object+100;
                app.call(call+50,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:listing,key:api::ChatKey::Chat(api::ChatKeyChat{chat:side})}.encoded());app.result(call+50);
                app.call(call+51,commands::ChatModel::PART,commands::ChatModel::ID,api::ChatModelParams{chat:side,model:"dispatch-fixture".into(),effort:Some("low".into())}.encoded());
                assert_eq!(commands::ChatModel::read_result(&app.result(call+51)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
                app.call(call+52,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat:side}.encoded());app.result(call+52);
                app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==listing&&v.listing.as_ref().is_some_and(|state|state.value.model.as_deref()==Some("dispatch-fixture")&&state.value.effort.as_deref()==Some("low")))));
            }
            if matches!(mode,Side::Questions|Side::MainQuestions|Side::History) {
                let target=if matches!(mode,Side::MainQuestions|Side::History){chat}else{side};
                let records=if matches!(mode,Side::MainQuestions|Side::History){2}else{object};
                let listing=object+100;
                app.call(call+2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:listing,key:api::ChatKey::Chat(api::ChatKeyChat{chat:target})}.encoded());app.result(call+2);
                for (offset,skip) in [false,true].into_iter().enumerate() {
                    let text=if skip{"DISPATCH_SIDE_QUESTION skip"}else{"DISPATCH_SIDE_QUESTION answer"};
                    let text=if matches!(mode,Side::MainQuestions|Side::History){format!("{text} pass-{index}")}else{text.into()};
                    let send=call+3+offset as u64*2;
                    app.call(send,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat:target,text:text.clone(),..Default::default()}.encoded());app.result(send);
                    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==listing&&v.listing.as_ref().is_some_and(|state|!state.value.interactions.is_empty()))))else{unreachable!()};
                    let Some(Notify::Chat(notify::Chat::Listing(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
                    let form=v.listing.unwrap().value.interactions.into_iter().next().unwrap();
                    assert_eq!(form.questions.len(),2);
                    let answers=form.questions.iter().enumerate().map(|(index,question)|api::ChatAnswer{question:question.id.clone(),reply:if skip{api::ChatReply::Skip}else if index==0{api::ChatReply::Options(api::ChatReplyOptions{indices:vec![0]})}else{api::ChatReply::Text(api::ChatReplyText{text:"Custom side answer λ".into()})}}).collect();
                    let wanted=form.record.clone();
                    app.call(send+1,commands::ChatAnswer::PART,commands::ChatAnswer::ID,api::ChatAnswerParams{chat:target,interaction:form.id,answers}.encoded());
                    assert_eq!(commands::ChatAnswer::read_result(&app.result(send+1)).unwrap(),api::ChatSent{written:true,uncertain:false,reason:None});
                    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==records&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.kind==api::ChatKind::ASSISTANT&&record.text.contains(&text))))));
                    if matches!(mode,Side::History) {
                        let wanted=wanted.unwrap();
                        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==records&&v.records.as_ref().is_some_and(|records|records.records.iter().any(|record|record.id==wanted&&record.title=="request_user_input"&&record.completed&&record.output.is_some())))))else{unreachable!()};
                        let Some(Notify::Chat(notify::Chat::Records(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
                        let record=v.records.unwrap().records.into_iter().find(|record|record.id==wanted&&record.title=="request_user_input"&&record.completed&&record.output.is_some()).unwrap();
                        let output=300+index as u32*10+offset as u32;
                        app.call(send+50,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:output,key:api::ChatKey::Output(api::ChatKeyOutput{chat:target,record:record.id})}.encoded());app.result(send+50);
                        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Text(v))) if v.object==output&&v.text.is_some())))else{unreachable!()};
                        let Some(Notify::Chat(notify::Chat::Text(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
                        let document=json::Json::parse(v.text.as_deref().unwrap()).unwrap();
                        let json::Json::Object(answers)=document.get("answers").unwrap()else{panic!("native answers are an object")};
                        let answers=answers.iter().map(|(key,value)|(key.as_str(),value.get("answers").unwrap().list().unwrap().iter().map(|value|value.text().unwrap()).collect::<Vec<_>>())).collect::<std::collections::BTreeMap<_,_>>();
                        assert_eq!(answers,if skip{[("approach",vec![]),("detail",vec![])].into()}else{[("approach",vec!["Small change (Recommended)"]),("detail",vec!["Custom side answer λ"])].into()});
                    }
                }
                assert!(std::fs::read_to_string(state.join("requests.jsonl")).unwrap().contains("Custom side answer"));
            }
            app.call(call+7,commands::ChatSideClose::PART,commands::ChatSideClose::ID,api::ChatRef{chat:side}.encoded());app.result(call+7);
            app.call(call+8,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat}.encoded());app.result(call+8);
        }
        app.call(40,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:40,key:api::ChatKey::Open(api::ChatKeyOpen{chat})}.encoded());app.result(40);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==40&&v.records.is_some())))else{unreachable!()};
        let Some(Notify::Chat(notify::Chat::Records(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let records=v.records.unwrap().records;
        assert!(records.iter().any(|record|record.kind==api::ChatKind::ASSISTANT&&record.text.contains("main conversation seed")));
        assert!(records.iter().all(|record|!record.text.contains("isolated side question")));
    }));
    app.end();
    if let Err(error)=outcome{std::panic::resume_unwind(error)}
}

#[test]
fn a_checked_command_stops_when_its_agent_exits_after_paste() { submission(false); }

/// The Return after a paste waits until the agent has read the paste (upstream 2dc162c9 native Terminal::draining):
/// an agent that is slow to read it and exits at its end leaves the Return unwritten, never typed into the shell.
#[test]
fn the_key_after_a_paste_waits_until_a_slow_agent_has_read_it() {
    let mut app=App::new();
    let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let binary=app.root.join("bin/codex");std::fs::create_dir(app.root.join("bin")).unwrap();let state=app.root.join("boundary");
    // The frozen exit-at-paste oracle, pausing after the paste's first byte: the rest is still unread when the Return would go.
    let source=std::fs::read_to_string(checkout.join("scripts/fixtures/exit-after-paste.c")).unwrap().replace("if (write(capture, &byte, 1) != 1) return 7;","if (!tail[sizeof(tail) - 1]) usleep(500000);\n        if (write(capture, &byte, 1) != 1) return 7;");
    assert!(source.contains("usleep"));let path=app.root.join("slow.c");std::fs::write(&path,source).unwrap();
    let compiled=Command::new("/usr/bin/cc").args(["-Wall","-Wextra","-Werror"]).arg(&path).arg("-o").arg(&binary).env("TMPDIR",&app.root).output().unwrap();
    assert!(compiled.status.success(),"{}",String::from_utf8_lossy(&compiled.stderr));
    let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
    let command=format!("/usr/bin/python3 {} --binary {} --state {}",quote(checkout.join("scripts/submission_fixture.py").as_os_str()),quote(binary.as_os_str()),quote(state.as_os_str()));
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,command:Some(command),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    app.call(2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:1,key:api::ChatKey::List}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==1&&v.list.as_ref().is_some_and(|list|list.chats.iter().any(|row|row.terminal==Some(pane)&&row.harness=="Codex")))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let chat=v.list.unwrap().chats.iter().find(|row|row.terminal==Some(pane)).unwrap().chat;
    let text="DO_NOT_RUN_THIS_IN_A_SHELL";
    app.call(3,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:text.into(),..Default::default()}.encoded());
    let mut sent=commands::ChatSend::read_result(&app.result(3)).unwrap();
    assert!(sent.reason.is_some());sent.reason=None;
    assert_eq!(sent,api::ChatSent{written:false,uncertain:true,reason:None});
    let until=Instant::now()+Duration::from_secs(10);
    for _ in 0..{if state.join("shell.bin").exists(){break}assert!(Instant::now()<until,"submission fixture did not finish");io::wait(&[],Some(10));}
    assert_eq!(["paste.bin","shell.bin","exit-status"].map(|name|std::fs::read(state.join(name)).unwrap()),[format!("\x1b[200~{text}\x1b[201~").into_bytes(),Vec::new(),b"0".to_vec()]);
    }));
    app.end();
    if let Err(error)=outcome{std::panic::resume_unwind(error)}
}

#[test]
#[ignore="needs the existing real Herdr CLI"]
fn herdr_preserves_checked_paste_intent_and_does_not_type_return_into_the_shell() { submission(true); }

fn submission(herdr:bool) {
    for (checked,healthy) in [(false,false),(true,false),(false,true)] {
    if healthy && !herdr {continue}
    let mut app=App::new();
    let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    // CODEX_HOME is root/codex (App::launch); the agent executable keeps its name in its own directory.
    let binary=app.root.join("bin/codex");std::fs::create_dir(app.root.join("bin")).unwrap();let state=app.root.join("boundary");
    let source=checkout.join("scripts/fixtures/exit-after-paste.c");
    let source=if healthy {
        // Keep the frozen exit-at-paste oracle unchanged; this variant waits for Return.
        let source=std::fs::read_to_string(source).unwrap().replace("char tail[6]", "int pasted = 0; char tail[6]").replace("if (!memcmp(tail, \"\\033[201~\", sizeof(tail))) {", "if (!memcmp(tail, \"\\033[201~\", sizeof(tail))) pasted = 1;\n        if (pasted && byte == '\\r') {");
        let path=app.root.join("healthy.c");std::fs::write(&path,source).unwrap();path
    }else{source};
    let compiled=Command::new("/usr/bin/cc").args(["-Wall","-Wextra","-Werror"]).arg(source).arg("-o").arg(&binary).env("TMPDIR",&app.root).output().unwrap();
    assert!(compiled.status.success(),"{}",String::from_utf8_lossy(&compiled.stderr));
    let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
    let command=format!("/usr/bin/python3 {} --binary {} --state {}",quote(checkout.join("scripts/submission_fixture.py").as_os_str()),quote(binary.as_os_str()),quote(state.as_os_str()));
    let directory=std::fs::File::open(&app.root).unwrap();
    // Linux: the root by its descriptor (short whatever its path, for Herdr's socket); elsewhere the short root itself.
    let home=if cfg!(target_os="linux") {PathBuf::from(format!("/proc/{}/fd/{}",std::process::id(),directory.as_raw_fd()))} else {app.root.clone()};
    let program=isolation::tool("herdr").into_os_string();
    struct Server(Option<Child>,std::ffi::OsString,PathBuf);
    impl Drop for Server {fn drop(&mut self){if let Some(child)=&mut self.0 {
        let _=Command::new(&self.1).args(["server","stop"]).env("HOME",&self.2).env("HERDR_SOCKET_PATH",self.2.join("herdr.sock")).env("HERDR_CONFIG_PATH",self.2.join("herdr.toml")).stdout(Stdio::null()).stderr(Stdio::null()).status();
        let until=Instant::now()+Duration::from_secs(3);for _ in 0..{if child.try_wait().unwrap().is_some(){break}if Instant::now()>=until{let _=child.kill();let _=child.wait();break}io::wait(&[],Some(10));}
    }}}
    let mut server=Server(None,program.clone(),home.clone());
    if herdr {
        // Retain the same physical fixture through a short owned descriptor path for Unix sockets.
        app.end();app.child=App::launch(&home,false);app.input=app.child.stdin.take();app.output=app.child.stdout.take().unwrap();
        io::nonblocking(app.output.as_raw_fd()).unwrap();app.bytes.clear();app.records.clear();app.received=None;
        std::fs::write(home.join("herdr.toml"),"[update]\nversion_check = false\nmanifest_check = false\n").unwrap();
        server.0=Some(Command::new(&program).arg("server").env("HOME",&home).env("HERDR_SOCKET_PATH",home.join("herdr.sock")).env("HERDR_CONFIG_PATH",home.join("herdr.toml")).env("XDG_CONFIG_HOME",home.join("config")).env("XDG_STATE_HOME",home.join("state")).current_dir(&home).stdout(Stdio::null()).stderr(std::fs::File::create(home.join("herdr-server.log")).unwrap()).spawn().unwrap());
        let until=Instant::now()+Duration::from_secs(5);for _ in 0..{if home.join("herdr.sock").exists(){break}assert!(Instant::now()<until,"Herdr did not start");io::wait(&[],Some(10));}
        app.call(90,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::HERDR,enabled:true,close_launching:false}.encoded());app.result(90);
        app.call(91,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:90,key:api::MuxKey::Backends}.encoded());app.result(91);
    }
    let launcher=if herdr {format!("HERDR_SOCKET_PATH={} HERDR_CONFIG_PATH={} exec {}",quote(home.join("herdr.sock").as_os_str()),quote(home.join("herdr.toml").as_os_str()),quote(&program))}else{command.clone()};
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:herdr.then_some(true),command:Some(launcher),..Default::default()}.encoded());
    let mut pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    if herdr {
        app.call(92,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:90,pane,grid:None,above:None}.encoded());app.result(92);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(v))) if v.backends.backends.iter().any(|b|b.kind==api::MuxKind::HERDR))))else{unreachable!()};
        let Some(Notify::Mux(notify::Mux::Backends(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let backend=v.backends.backends.iter().find(|b|b.kind==api::MuxKind::HERDR).unwrap().id;
        app.call(93,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:91,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(93);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(v))) if v.object==91&&v.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|!p.foreground.is_empty()))))else{unreachable!()};
        let Some(Notify::Mux(notify::Mux::Tree(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};pane=v.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).find(|p|!p.foreground.is_empty()).unwrap().id;
        app.call(94,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:92,pane,grid:None,above:None}.encoded());app.result(94);
        app.call(95,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:92,bytes:format!("{command}\r").into_bytes()}.encoded());app.result(95);
    }
    app.call(2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:1,key:api::ChatKey::List}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==1&&v.list.as_ref().is_some_and(|list|list.chats.iter().any(|row|row.terminal==Some(pane)&&row.harness=="Codex")))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let chat=v.list.unwrap().chats.iter().find(|row|row.terminal==Some(pane)).unwrap().chat;
    let text=if checked{"/quit"}else{"DO_NOT_RUN_THIS_IN_A_SHELL\nsecond line · λ"};
    if checked {app.call(3,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:text.into()}.encoded());}
    else {app.call(3,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:text.into(),..Default::default()}.encoded());}
    let bytes=app.result(3);
    let mut sent=if checked {let api::ChatOutcome::Sent(sent)=commands::ChatCommand::read_result(&bytes).unwrap()else{panic!("checked terminal receipt")};sent}else{commands::ChatSend::read_result(&bytes).unwrap()};
    if !healthy {assert!(sent.reason.is_some());sent.reason=None;}
    assert_eq!(sent,api::ChatSent{written:healthy,uncertain:!healthy,reason:None});
    let until=Instant::now()+Duration::from_secs(10);
    for _ in 0..{if state.join("shell.bin").exists(){break}assert!(Instant::now()<until,"submission fixture did not finish");io::wait(&[],Some(10));}
    assert_eq!(["paste.bin","shell.bin","exit-status"].map(|name|std::fs::read(state.join(name)).unwrap()),[format!("\x1b[200~{text}\x1b[201~{}",if healthy {"\r"}else{""}).into_bytes(),Vec::new(),b"0".to_vec()]);
    drop(server);
    }));
    app.end();
    if let Err(error)=outcome{std::panic::resume_unwind(error)}
    }
}

#[test]
#[ignore="needs real Pi against the existing localhost fixture"]
fn pi_owns_its_native_state_input_history_and_exit() {
    let mut app=App::new();
    let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let checkout=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let state=app.root.join("state");
    struct Server(Child);
    impl Drop for Server {fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}}
    let server=Server(Command::new("/usr/bin/python3").arg(checkout.join("scripts/claude_fixture.py")).args(["serve","--state"]).arg(&state).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let until=Instant::now()+Duration::from_secs(20);
    for _ in 0..{if state.join("endpoint.json").exists(){break}assert!(Instant::now()<until,"fixture did not start");io::wait(&[],Some(10));}
    let pi=std::env::var_os("DISPATCH_TEST_PI").unwrap_or_else(||"pi".into());
    let quote=|s:&std::ffi::OsStr|format!("'{}'",s.to_str().unwrap().replace('\'',"'\\''"));
    let error=app.root.join("pi-error.log");
    let launch=format!("/usr/bin/python3 {} --state {} --pi {} --extension {} --extension {} 2>{}; exec /bin/sh",quote(checkout.join("scripts/pi_fixture.py").as_os_str()),quote(state.as_os_str()),quote(&pi),quote(checkout.join("helper/bin/src/parts/chat/pi.js").as_os_str()),quote(checkout.join("scripts/fixtures/pi-navigation.js").as_os_str()),quote(error.as_os_str()));
    app.call(1,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:0,login:Some(true),command:Some(launch),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(1)).unwrap().pane;
    let registry=state.join("pi-home/dispatch/sessions");
    let until=Instant::now()+Duration::from_secs(20);
    for _ in 0..{if std::fs::read_dir(&registry).is_ok_and(|mut entries|entries.next().is_some()){break}assert!(Instant::now()<until,"Pi did not register: {:?}",std::fs::read_to_string(&error));io::wait(&[],Some(10));}
    app.call(2,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object:10,key:api::ChatKey::List}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::List(v))) if v.object==10&&v.list.as_ref().is_some_and(|l|l.chats.iter().any(|c|c.terminal==Some(pane)&&c.harness=="Pi")))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::List(v)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let chat=v.list.unwrap().chats.iter().find(|c|c.terminal==Some(pane)).unwrap().chat;
    for (call,object,key) in [(3,11,api::ChatKey::Chat(api::ChatKeyChat{chat})),(4,12,api::ChatKey::Open(api::ChatKeyOpen{chat}))]{app.call(call,commands::ChatOpen::PART,commands::ChatOpen::ID,api::ChatOpenParams{object,key}.encoded());app.result(call);}
    let Envelope::Notify(idle)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==11&&v.listing.as_ref().is_some_and(|l|l.value.key=="pi"&&!l.value.busy&&l.value.process.is_some()))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::Listing(idle)))=Notify::read(idle.part,idle.notify,&idle.data)else{unreachable!()};
    let initial=idle.listing.unwrap().value;
    assert_eq!(initial.draft.as_deref(),Some(""));
    app.call(5,commands::ChatGet::PART,commands::ChatGet::ID,api::ChatRef{chat}.encoded());app.result(5);
    app.call(10,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"Pi component λ".into(),..Default::default()}.encoded());
    let sent=commands::ChatSend::read_result(&app.result(10)).unwrap();assert!(sent.written&&!sent.uncertain);
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==12&&v.records.as_ref().is_some_and(|l|l.records.iter().any(|r|r.completed&&r.text.contains("Local Claude fixture reply: Pi component λ"))))));
    let Envelope::Notify(first)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==11&&v.listing.as_ref().is_some_and(|l|!l.value.busy&&l.value.leaf.is_some()&&l.value.leaf!=initial.leaf))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::Listing(first)))=Notify::read(first.part,first.notify,&first.data)else{unreachable!()};let leaf=first.listing.unwrap().value.leaf.unwrap();
    app.call(20,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"Pi second branch".into(),..Default::default()}.encoded());assert!(commands::ChatSend::read_result(&app.result(20)).unwrap().written);
    let Envelope::Notify(second)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==12&&v.records.as_ref().is_some_and(|l|l.records.iter().any(|r|r.completed&&r.text.contains("Local Claude fixture reply: Pi second branch"))))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::Records(second)))=Notify::read(second.part,second.notify,&second.data)else{unreachable!()};
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==11&&v.listing.as_ref().is_some_and(|l|!l.value.busy&&l.value.leaf.is_some()&&l.value.leaf.as_deref()!=Some(&leaf)))));
    app.call(21,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:90,pane,grid:None,above:None}.encoded());app.result(21);
    app.call(22,commands::PtySend::PART,commands::PtySend::ID,api::PtySendParams{object:90,bytes:format!("/dispatch-test-branch {leaf}\r").into_bytes()}.encoded());app.result(22);
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==11&&v.listing.as_ref().is_some_and(|l|!l.value.busy&&l.value.leaf.as_deref()==Some(&leaf)))));
    let Envelope::Notify(selected)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Records(v))) if v.object==12&&v.version>second.version&&v.records.as_ref().is_some_and(|l|l.records.iter().filter(|r|r.kind==api::ChatKind::USER).count()==1))))else{unreachable!()};
    let Some(Notify::Chat(notify::Chat::Records(selected)))=Notify::read(selected.part,selected.notify,&selected.data)else{unreachable!()};
    let selected=selected.records.unwrap().records;
    assert_eq!(selected.iter().filter(|r|r.kind==api::ChatKind::USER).map(|r|r.text.as_str()).collect::<Vec<_>>(),["Pi component λ"]);
    assert!(!selected.iter().any(|r|r.text.contains("Pi second branch")));
    app.call(11,commands::ChatCommand::PART,commands::ChatCommand::ID,api::ChatCommandParams{chat,text:"/quit".into()}.encoded());app.result(11);
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Chat(notify::Chat::Listing(v))) if v.object==11&&v.listing.is_none())));
    app.call(12,commands::ChatSend::PART,commands::ChatSend::ID,api::ChatSendParams{chat,text:"must not reach shell".into(),..Default::default()}.encoded());
    let Envelope::Result(result)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==12))else{unreachable!()};assert!(matches!(result.outcome,Outcome::Error(_)));
    drop(server);
    }));
    app.end();
    if let Err(error)=outcome {std::panic::resume_unwind(error)}
}

#[test]
fn remote_claude_setup_preserves_an_installed_profile() {
    let mut app=App::peer(true);
    app.call(0,commands::PermissionSet::PART,commands::PermissionSet::ID,api::PermissionGrant{capabilities:api::permission_capability_names::ALL.iter().map(|name|(*name).to_owned()).collect()}.encoded());app.result(0);
    let path=app.root.join("claude/settings.json");
    app.call(1,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"claude".into(),enabled:Some(true),..Default::default()}.encoded());
    let installed=commands::ChatSetup::read_result(&app.result(1)).unwrap();
    assert!(installed.installed);
    let bytes=std::fs::read(&path).unwrap();
    let bytes=[b" \n".as_slice(),bytes.as_slice(),b"\n "].concat();
    std::fs::write(&path,&bytes).unwrap();
    for (call,enabled) in [(2,None),(3,Some(true)),(4,Some(false))] {
        app.call(call,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"claude".into(),enabled,..Default::default()}.encoded());
        let result=commands::ChatSetup::read_result(&app.result(call)).unwrap();
        assert_eq!(result,api::ChatSetup{status:api::ChatSetupStatus(if enabled==Some(false){0}else{2}),installed:enabled!=Some(false),..Default::default()});
        assert_eq!(std::fs::read(&path).unwrap(),bytes);
    }
    app.end();
}

/// 0.1.9 Dispatch/Chat/HelperChat.swift:273 with SSHCoordinator.helperOutsideHome (:273): a host's helper that runs from
/// the runtime folder (its home folder cannot run programs: bootstrap Root::Runtime) turns no agent hooks on, since they
/// would run `~/.dispatch/bin/dispatch-helper`; it says so in 0.1.9's words and writes nothing. An audit still answers.
#[test]
fn a_remote_helper_in_the_runtime_folder_turns_no_agent_hooks_on() {
    let mut app=App::started(true,|root|{
        let runtime=root.join("run");
        let folder=runtime.join("dispatch/bin/versions").join("0".repeat(64));
        std::fs::create_dir_all(&folder).unwrap();
        let helper=folder.join("dispatch-helper");
        std::fs::copy(App::helper(),&helper).unwrap();
        App::launch_helper(helper.into(),root,true,|command|{command.env("XDG_RUNTIME_DIR",&runtime);})
    });
    app.call(0,commands::PermissionSet::PART,commands::PermissionSet::ID,api::PermissionGrant{capabilities:api::permission_capability_names::ALL.iter().map(|name|(*name).to_owned()).collect()}.encoded());app.result(0);
    app.call(1,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:"claude".into(),..Default::default()}.encoded());
    assert!(!commands::ChatSetup::read_result(&app.result(1)).unwrap().installed);
    for (call,harness) in [(2,"claude"),(3,"codex"),(4,"pi"),(5,"agy")] {
        app.call(call,commands::ChatSetup::PART,commands::ChatSetup::ID,api::ChatSetupParams{harness:harness.into(),enabled:Some(true),..Default::default()}.encoded());
        let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==call)) else {unreachable!()};
        let Outcome::Error(why)=answer.outcome else {panic!("{harness}: its integration was turned on")};
        assert_eq!(why,"Agent hooks are unavailable on this host: they run ~/.dispatch/bin/dispatch-helper, and its home folder cannot run programs.");
    }
    for file in ["claude/settings.json","codex/hooks.json","pi/extensions",".gemini/config/hooks.json"] {assert!(!app.root.join(file).exists(),"{file} was written");}
    app.end();
}

/// A pane that outlived the helper that made it (a long-lived herdr or tmux server keeps each pane's environment):
/// its endpoint names a runtime folder that is gone, and the agent still starts, without Dispatch.
#[test]
fn a_launcher_whose_helper_is_gone_runs_the_program_without_dispatch() {
    let app=App::new();
    let helper=std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into());
    let bin=app.root.join("bin");std::fs::create_dir(&bin).unwrap();
    let marker=app.root.join("executed");
    std::fs::write(bin.join("codex"),format!("#!/bin/sh\n[ \"$1\" = --help ] && {{ echo --no-daemon; exit 0; }}\nprintf executed > '{}'\n",marker.display())).unwrap();
    std::fs::set_permissions(bin.join("codex"),std::fs::Permissions::from_mode(0o700)).unwrap();
    let gone=app.root.join(".dispatch/run/retired/7");
    let output=Command::new(&helper).args(["launch","codex"]).env("DISPATCH_HELPER_ENDPOINT",&gone).env("PATH",format!("{}:/usr/bin:/bin",bin.display())).output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    assert_eq!(std::fs::read_to_string(&marker).ok().as_deref(),Some("executed"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("runs without Dispatch"),"{}",String::from_utf8_lossy(&output.stderr));
}

/// `tmux` typed in a helper's shell starts a session whose panes the helper did not start and cannot verify (the
/// server is not its descendant): an agent typed there runs as a plain terminal program, as in 0.1.9, where no hook
/// endpoint reaches such a pane. Typed ssh/mosh there still go through the helper (spec "Protocols", "helper interfaces").
#[test]
fn an_agent_typed_in_a_tmux_session_started_from_a_helper_shell_runs_as_a_plain_program() {
    let mut app=App::new();
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    let helper=std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into());
    let helper=helper.to_str().unwrap().to_owned();
    let directory=std::fs::File::open(&app.root).unwrap();
    let socket=socket_in(&app.root,&directory,"typed.sock").into_os_string().into_string().unwrap();
    struct Server(String);
    impl Drop for Server {fn drop(&mut self){let _=Command::new(isolation::tool("tmux")).args(["-S",&self.0,"kill-server"]).stdout(Stdio::null()).stderr(Stdio::null()).status();}}
    let server=Server(socket);
    let bin=app.root.join("bin");std::fs::create_dir(&bin).unwrap();
    let startup=app.root.join("startup");std::fs::create_dir(&startup).unwrap();
    let marker=app.root.join("executed");let status=app.root.join("status");let log=app.root.join("launch.log");
    std::fs::write(bin.join("codex"),format!("#!/bin/sh\n[ \"$1\" = --help ] && {{ echo --no-daemon; exit 0; }}\nprintf executed > {}\n",quote(marker.to_str().unwrap()))).unwrap();
    std::fs::set_permissions(bin.join("codex"),std::fs::Permissions::from_mode(0o700)).unwrap();
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let native=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:native})}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&!t.tree.sessions.is_empty())))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    // What `tmux new -s typed` in the helper's (ssh login) shell runs: the integration's tmux function.
    let launched=format!("{} launch codex > {} 2>&1; {}",quote(&helper),quote(log.to_str().unwrap()),status_to(&status));
    let typed=format!("DISPATCH_SSH_STARTUP={startup} DISPATCH_SSH_HELPER={helper} PATH={bin}:\"$PATH\" {helper} tmux -S {socket} -f /dev/null new-session -d -s typed {launched}; exec /bin/sh",
        startup=quote(startup.to_str().unwrap()),helper=quote(&helper),bin=quote(bin.to_str().unwrap()),socket=quote(&server.0),launched=quote(&launched));
    app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:t.tree.sessions[0].id,command:Some(script(&typed)),..Default::default()}.encoded());app.result(3);
    let until=Instant::now()+Duration::from_secs(15);
    for _ in 0.. {if status.exists(){break}assert!(Instant::now()<until,"the typed session's launcher did not finish: {:?}",std::fs::read_to_string(&log));io::wait(&[],Some(10));}
    assert_eq!((std::fs::read_to_string(&status).unwrap().trim().to_owned(),std::fs::read_to_string(&marker).ok()),("0".into(),Some("executed".into())),"{}",std::fs::read_to_string(&log).unwrap_or_default());
}
