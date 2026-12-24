//! A typed login is one process (spec "helper interfaces": `dispatch-helper ssh` opens its socket and works as plain
//! ssh; the local connects to it): its pane's foreground process. A UDP route it opened outlives it (spec: udp.open's
//! server "so we don't get killed when ssh is closed"), the local carrying it on.
use super::*;

fn tree(e:&Envelope,object:u32,pane:u16,ssh:impl Fn(Option<&api::MuxSsh>)->bool)->bool {
    matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t)))
        if t.object==object&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==pane&&ssh(p.ssh.as_ref()))))
}

fn routed(app:&mut App,route:u64,call:u64,part:u16,command:u16,params:Vec<u8>)->Vec<u8> {
    let mut frame=Vec::new();
    messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route,call,part,command,params}).write(out));
    app.input.as_mut().unwrap().write_all(&frame).unwrap();
    app.result(call)
}

/// A UDP login (the fixture's) typed in a native pane, its status written to `status` once it ends; consent given.
/// The pane and what the local said it opened.
fn login(app:&mut App,status:&std::path::Path)->(u16,api::SshOpened) {
    // SHELL_LIFECYCLE: without it the host withholds its mux values (permission policy `notified`).
    granted(app,status,&[api::permission_capability_names::BACKEND_REGISTER,api::permission_capability_names::UDP,api::permission_capability_names::SHELL_LIFECYCLE])
}

/// A native pane running `command` (a login): its id.
fn started(app:&mut App,command:String)->u16 {
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let native=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:native})}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&!t.tree.sessions.is_empty())))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:t.tree.sessions[0].id,command:Some(script(&command)),..Default::default()}.encoded());
    commands::MuxCreate::read_result(&app.result(3)).unwrap().pane
}

/// Answers a login's consent ask with `decision`.
fn decide(app:&mut App,call:&EnvelopeCall,decision:api::PermissionDecision) {
    let answer=Envelope::Result(api::EnvelopeResult{route:call.route,call:call.call,outcome:Outcome::Ok(decision.encoded())});
    let mut bytes=Vec::new();messages::wire::sized(&mut bytes,|out|answer.write(out));app.input.as_mut().unwrap().write_all(&bytes).unwrap();
}

/// `login` with the app answering its consent with `capabilities`.
fn granted(app:&mut App,status:&std::path::Path,capabilities:&[&str])->(u16,api::SshOpened) {
    let command=format!("{}; {}",fixture(app,false),status_to(status));
    let pane=started(app,command);
    for _ in 0.. {
        let event=app.take(|e|matches!(e,Envelope::Call(c) if c.part==commands::PermissionAsk::PART&&c.command==commands::PermissionAsk::ID)
            ||matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Ssh(notify::Ssh::Opened(o))) if o.shell.is_some())));
        let call=match event {
            Envelope::Notify(n)=>{let Some(Notify::Ssh(notify::Ssh::Opened(opened)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};return (pane,opened)}
            Envelope::Call(call)=>call,
            _=>unreachable!(),
        };
        decide(app,&call,api::PermissionDecision{capabilities:Some(capabilities.iter().map(|c|(*c).to_owned()).collect())});
    }
    unreachable!()
}

/// 019 never-silent consent: a login whose helper choice is cancelled ends 130 and says why on its terminal.
#[test]
fn a_cancelled_helper_choice_ends_the_login_saying_why() {
    let mut app=App::new();
    let (status,errors)=(app.root.join("status"),app.root.join("errors"));
    let quote=|path:&std::path::Path|format!("'{}'",path.to_str().unwrap().replace('\'',"'\\''"));
    let command=format!("{} 2>{}; {}",fixture(&app,false),quote(&errors),status_to(&status));
    started(&mut app,command);
    let Envelope::Call(call)=app.take(|e|matches!(e,Envelope::Call(c) if c.part==commands::PermissionAsk::PART&&c.command==commands::PermissionAsk::ID))else{unreachable!()};
    decide(&mut app,&call,api::PermissionDecision{capabilities:None});
    for _ in 0..600 { if status.is_file(){break} std::thread::sleep(std::time::Duration::from_millis(50)); }
    assert_eq!(std::fs::read_to_string(&status).unwrap(),"130");
    assert!(std::fs::read_to_string(&errors).unwrap().contains("Dispatch: ssh did not connect: the helper choice was cancelled. Run ssh again to choose."));
    app.end();
}

/// The login is its pane's process: the pid it said is its own launcher, this helper.
#[test]
fn a_login_is_its_panes_one_process() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    assert_eq!(opened.transport,api::HostTransport::UDP);
    let helper=std::fs::canonicalize(std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into())).unwrap();
    let launcher=opened.launcher.clone().unwrap();
    assert_eq!((opened.pid,launcher.executable.as_str()),(launcher.pid,helper.to_str().unwrap()));
    app.end();
}

/// Disconnect ends the carrier, not the login: the same process stays in its pane, offline, and the pane says no host.
#[test]
fn a_disconnected_login_stays_its_panes_process_without_a_route() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (pane,opened)=login(&mut app,&status);
    let process=opened.launcher.clone().unwrap();
    assert_eq!(opened.pid,process.pid);
    app.take(|e|tree(e,2,pane,|ssh|ssh.is_some_and(|s|s.route==Some(opened.route))));
    app.records.retain(|e|!tree(e,2,pane,|_|true));
    assert_eq!(routed(&mut app,0,5,commands::SshDetach::PART,commands::SshDetach::ID,api::SshDetachParams{route:opened.route}.encoded()),Vec::<u8>::new());
    app.take(|e|tree(e,2,pane,|ssh|ssh.is_none()));
    assert_eq!((unsafe{kill(process.pid as i32,0)},status.is_file()),(0,false),"the login goes on offline");
    app.end();
}

/// The shell's exit ends the login with its status while the route the app still holds goes on: its mux calls answer.
#[test]
fn a_retained_udp_route_answers_after_its_login_exits_with_the_shells_status() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    let route=opened.route;
    // Any notification of the object (over UDP a mux state comes as state sync pieces).
    let backends=|object|move|e:&Envelope|matches!(e,Envelope::Notify(n) if n.route==route&&{let mut of=false;Notify::objects_mut(n.part,n.notify,&n.data,&mut |o|{of|=o==object;o});of});
    routed(&mut app,route,10,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:50,key:api::MuxKey::Backends}.encoded());
    app.take(backends(50));
    routed(&mut app,route,11,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:51,pane:opened.terminal.unwrap(),grid:None,above:None}.encoded());
    routed(&mut app,route,12,commands::PtyOpen::PART,commands::PtySend::ID,api::PtySendParams{object:51,bytes:b"exit 19\n".to_vec()}.encoded());
    if !status.is_file(){app.take(|_|status.is_file());}
    assert_eq!(std::fs::read_to_string(&status).unwrap(),"19");
    assert_eq!(unsafe{kill(opened.pid as i32,0)},-1,"the login ended");
    routed(&mut app,route,13,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:52,key:api::MuxKey::Backends}.encoded());
    app.take(backends(52));
    routed(&mut app,0,14,commands::SshClose::PART,commands::SshClose::ID,api::SshRoute{route,..Default::default()}.encoded());
    app.end();
}

/// A login that ends leaves nothing of its own behind: its run directory (~/.dispatch/run/<pid>, its socket's and its
/// master's) goes with it, as whoever makes a folder removes it (on ssh's channel the app waits for that master's folder).
#[test]
fn an_ended_login_removes_its_run_directory() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    let run=app.root.join(".dispatch/run").join(opened.pid.to_string());
    let made=run.is_dir();
    routed(&mut app,opened.route,11,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:51,pane:opened.terminal.unwrap(),grid:None,above:None}.encoded());
    routed(&mut app,opened.route,12,commands::PtyOpen::PART,commands::PtySend::ID,api::PtySendParams{object:51,bytes:b"exit 7\n".to_vec()}.encoded());
    if !status.is_file(){app.take(|_|status.is_file());}
    let start=std::time::Instant::now();
    for _ in 0.. { if unsafe{kill(opened.pid as i32,0)}==-1||start.elapsed()>std::time::Duration::from_secs(10){break} std::thread::sleep(std::time::Duration::from_millis(20)); }
    assert_eq!((made,unsafe{kill(opened.pid as i32,0)},run.exists()),(true,-1,false));
    routed(&mut app,0,14,commands::SshClose::PART,commands::SshClose::ID,api::SshRoute{route:opened.route,..Default::default()}.encoded());
    app.end();
}

/// What the app calls on the route while the local takes it over from its ended login answers, each call: none is lost
/// between the login's epoch and the local's (the server drops an older epoch's datagrams). Calls stay in flight from
/// the shell's exit until well after the login ended.
#[test]
fn calls_in_flight_while_a_udp_route_is_taken_over_from_its_login_all_answer() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    let route=opened.route;
    routed(&mut app,route,10,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:51,pane:opened.terminal.unwrap(),grid:None,above:None}.encoded());
    routed(&mut app,route,11,commands::PtyOpen::PART,commands::PtySend::ID,api::PtySendParams{object:51,bytes:b"exit 19\n".to_vec()}.encoded());
    let (mut call,mut after)=(100u64,0);
    for _ in 0..1000 {
        let calls:Vec<u64>=(call..call+8).collect();
        call+=8;
        for &id in &calls {
            let mut frame=Vec::new();
            let params=api::MuxOpenParams{ features: None,object:id as u32,key:api::MuxKey::Backends}.encoded();
            messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route,call:id,part:commands::MuxOpen::PART,command:commands::MuxOpen::ID,params}).write(out));
            app.input.as_mut().unwrap().write_all(&frame).unwrap();
        }
        let got:Vec<Vec<u8>>=calls.iter().map(|&id|app.result(id)).collect();
        assert_eq!(got,vec![Vec::<u8>::new();8]);
        for id in calls { routed(&mut app,route,id+(1<<20),commands::MuxClose::PART,commands::MuxClose::ID,api::MuxCloseParams{object:id as u32}.encoded()); }
        app.records.clear();
        if unsafe{kill(opened.pid as i32,0)}==-1 { after+=1; }
        if after==20 { break; }
    }
    assert_eq!((after,std::fs::read_to_string(&status).unwrap().as_str()),(20,"19"),"the login ended with its shell's status");
    routed(&mut app,0,14,commands::SshClose::PART,commands::SshClose::ID,api::SshRoute{route,..Default::default()}.encoded());
    app.end();
}

/// A login typed on a host (in a pane of a remote helper: ssh from a server's shell) gets no hooks: its consent never
/// grants hooks.configure, as upstream 2dc162c9, where such a login keeps its profile (helper/bin main.rs "full": no
/// hooks.configure) and setup installs only with it. A login typed in the app's own helper keeps what the app granted.
/// Seen through the login's route: chat.setup there is an audit with hooks.configure (trust "/hooks"), refused without.
#[test]
fn a_login_typed_on_a_host_is_never_granted_hooks() {
    use api::permission_capability_names as cap;
    let trust=|remote:bool|{
        let mut app=App::peer(remote);
        if remote {
            // A host's helper serves what its app granted it: everything here.
            let grant=api::PermissionGrant{capabilities:{let mut all=cap::ALL.iter().map(|name|(*name).to_owned()).collect::<Vec<_>>();all.sort();all}};
            app.call(9,commands::PermissionSet::PART,commands::PermissionSet::ID,grant.encoded());app.result(9);
        }
        let status=app.root.join("status");
        let (_,opened)=granted(&mut app,&status,&[cap::BACKEND_REGISTER,cap::UDP,cap::SHELL_LIFECYCLE,cap::HOOKS_CONFIGURE]);
        let mut frame=Vec::new();
        let params=api::ChatSetupParams{harness:"codex".into(),..Default::default()}.encoded();
        messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route:opened.route,call:10,part:commands::ChatSetup::PART,command:commands::ChatSetup::ID,params}).write(out));
        app.input.as_mut().unwrap().write_all(&frame).unwrap();
        let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==10))else{unreachable!()};
        let trust=match answer.outcome {Outcome::Ok(bytes)=>Ok(commands::ChatSetup::read_result(&bytes).unwrap().trust),Outcome::Error(error)=>Err(error),_=>unreachable!()};
        routed(&mut app,0,11,commands::SshClose::PART,commands::SshClose::ID,api::SshRoute{route:opened.route,..Default::default()}.encoded());
        app.end();
        trust
    };
    assert_eq!((trust(false),trust(true)),(Ok(Some("/hooks".to_owned())),Err("permission_denied: This SSH feature is disabled".to_owned())));
}

/// ssh typed in a typed login's shell (nested: a login on the host, in a pane of the host's helper) runs. Its launcher
/// asks its consent of the host's helper, which passes the question on as its own call; this side takes no question
/// from a host (parts/ssh.host.test.rs: the app is asked nothing), so the host's helper is answered here, ordinary: the
/// login goes on as plain ssh from the host (the fixture's ordinary session prints), and the app is asked nothing.
/// Unanswered, the login waited its whole consent time (ssh::CONSENT) with nothing on its terminal.
#[test]
fn a_login_typed_on_a_typed_logins_host_runs_as_plain_ssh_and_asks_the_app_nothing() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    let route=opened.route;
    routed(&mut app,route,10,commands::PtyOpen::PART,commands::PtyOpen::ID,api::PtyOpenParams{object:51,pane:opened.terminal.unwrap(),grid:None,above:None}.encoded());
    let nested=format!("{}\n",fixture(&app,false));
    routed(&mut app,route,11,commands::PtyOpen::PART,commands::PtySend::ID,api::PtySendParams{object:51,bytes:nested.into_bytes()}.encoded());
    let printed=|e:&Envelope|matches!(e,Envelope::Notify(n) if n.route==route&&matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Pty(notify::Pty::State(s)))
        if s.state.as_ref().is_some_and(|s|s.lines.iter().any(|l|l.text.windows(20).any(|w|w==b"ordinary fixture SSH")))));
    let asked=|e:&Envelope|matches!(e,Envelope::Call(c) if (c.part,c.command)==(commands::PermissionAsk::PART,commands::PermissionAsk::ID));
    let first=app.take(|e|printed(e)||asked(e));
    assert!(printed(&first),"the app was asked the host's question: {first:?}");
    routed(&mut app,0,14,commands::SshClose::PART,commands::SshClose::ID,api::SshRoute{route,..Default::default()}.encoded());
    app.end();
}

/// The stop and continue signals' numbers, which differ between Linux and Darwin.
const SIGSTOP:i32=if cfg!(target_os="linux") {19} else {17};
const SIGCONT:i32=if cfg!(target_os="linux") {18} else {19};

/// A login's process state: 'T' while it is stopped, 'Z' once it ended unreaped (Linux /proc; elsewhere ps(1)).
fn state(pid:u32)->char {
    if cfg!(target_os="linux") {
        let stat=std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        return stat.rsplit_once(')').unwrap().1.trim_start().chars().next().unwrap()
    }
    let output=Command::new("/bin/ps").args(["-o","stat=","-p",&pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).trim().chars().next().unwrap_or(' ')
}

/// Release a stopped test-owned login if its operation hangs, or if the test unwinds.
struct Watchdog(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>);
impl Watchdog {
    fn new(pid: u32, signal: i32, timeout: Duration) -> Self {
        let (done, shutdown) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            if shutdown.recv_timeout(timeout).is_err() { unsafe { kill(pid as i32, signal) }; }
        });
        Self(done, worker)
    }

    fn finish(self) {
        let _ = self.0.send(());
        self.1.join().unwrap();
    }
}

/// Disconnect is the app's and its local's: the local answers ssh.detach once it stopped carrying the route, as upstream
/// 2dc162c9's disconnect only ends the app's master, even while the login is stopped (SSHReconnectIntegration
/// testDisconnectDuringReplacementShellStartupCanRetry SIGSTOPs it); the login lets go when it runs again.
#[test]
fn a_stopped_login_is_detached_by_its_local() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    let pid=opened.launcher.clone().unwrap().pid;
    assert_eq!(unsafe{kill(pid as i32,SIGSTOP)},0);
    for _ in 0..{if state(pid)=='T'{break}std::thread::sleep(Duration::from_millis(10));}
    // Never left stopped: a local that waits for the login hears it after this.
    let watchdog=Watchdog::new(pid,SIGCONT,Duration::from_secs(20));
    let mut frame=Vec::new();
    messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route:0,call:5,part:commands::SshDetach::PART,command:commands::SshDetach::ID,params:api::SshDetachParams{route:opened.route}.encoded()}).write(out));
    app.input.as_mut().unwrap().write_all(&frame).unwrap();
    let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==5))else{unreachable!()};
    let stopped=state(pid);
    unsafe{kill(pid as i32,SIGCONT)};
    watchdog.finish();
    assert_eq!((answer.outcome,stopped),(Outcome::Ok(Vec::new()),'T'));
    assert_eq!((unsafe{kill(pid as i32,0)},status.is_file()),(0,false),"the login goes on offline");
    app.end();
}

/// The app's Reconnect of a disconnected login (SSHCoordinator.recover's ssh.open naming its launcher), as it sends it:
/// the login's own command and consent, and the host's helper (the app sends its payload; the fixture host runs this
/// one, as the login's own --server= named it); call `call`.
fn reconnect(app:&mut App,opened:&api::SshOpened,call:u64) {
    use api::permission_capability_names as cap;
    let scope=opened.scope.clone().unwrap();
    let helper=std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into());
    let server=format!("'{}'",helper.to_str().unwrap().replace('\'',"'\\''"));
    let params=api::SshOpenParams{destination:opened.destination.clone(),transport:api::SshTransport::Openssh(api::SshTransportOpenssh{command:[scope.executable.clone()].into_iter().chain(scope.options.clone()).collect()}),
        permission:Some(api::PermissionDecision{capabilities:Some([cap::BACKEND_REGISTER,cap::UDP,cap::SHELL_LIFECYCLE].map(str::to_owned).to_vec())}),
        server:Some(server),scope:Some(scope),launcher:opened.launcher.clone(),..Default::default()};
    let mut frame=Vec::new();
    messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route:0,call,part:commands::SshOpen::PART,command:commands::SshOpen::ID,params:params.encoded()}).write(out));
    app.input.as_mut().unwrap().write_all(&frame).unwrap();
}

/// What the local says the login opened on `route` next (ssh.opened), the first with `shell` there or not.
fn said(app:&mut App,route:u64,shell:bool)->api::SshOpened {
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Ssh(notify::Ssh::Opened(o))) if o.route==route&&o.shell.is_some()==shell)))else{unreachable!()};
    let Some(Notify::Ssh(notify::Ssh::Opened(opened)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    opened
}

/// Reconnect right after Disconnect: the same login opens a new route and its shell is there again.
#[test]
fn a_disconnected_login_reconnects_on_a_new_route() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    assert_eq!(routed(&mut app,0,5,commands::SshDetach::PART,commands::SshDetach::ID,api::SshDetachParams{route:opened.route}.encoded()),Vec::<u8>::new());
    reconnect(&mut app,&opened,6);
    let route=commands::SshOpen::read_result(&app.result(6)).unwrap().route;
    let again=said(&mut app,route,true);
    assert_eq!((route>opened.route,again.launcher,again.transport),(true,opened.launcher.clone(),api::HostTransport::UDP));
    app.end();
}

/// A master that died leaving its socket (killed: no `ssh -O exit` removed it; SSHRecovery
/// testRemoteTmuxReconnectPreservesDraftBeforeFirstTurn, its master interrupted): Disconnect retires it, and Reconnect's new
/// master is not refused by the old socket ("ControlSocket … already exists, disabling multiplexing").
#[test]
fn a_login_whose_master_died_reconnects() {
    use api::permission_capability_names as cap;
    let mut app=App::new();
    let status=app.root.join("status");
    // Over ssh (no UDP): its master carries the route.
    let (_,opened)=granted(&mut app,&status,&[cap::BACKEND_REGISTER,cap::SHELL_LIFECYCLE]);
    // The master's socket, as the login named it to its ssh (`-S`, with `-N`), and the fixture's pid file beside it.
    let commands=std::fs::read_to_string(app.root.join("ssh-commands")).unwrap();
    let line=commands.lines().find(|line|line.contains("'-N'")&&!line.contains("'-G'")).unwrap();
    let master=PathBuf::from(line.split("'-S', '").nth(1).unwrap().split('\'').next().unwrap());
    // The master: the fixture's process serving that socket (`-N`).
    // Elsewhere than Linux (no /proc): the pid file the fixture's master writes beside its socket.
    let pid:i32=if cfg!(target_os="linux") {std::fs::read_dir("/proc").unwrap().filter_map(|entry|entry.ok()?.file_name().to_str()?.parse::<i32>().ok()).find(|pid|{
        std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|line|{let line=String::from_utf8_lossy(&line);
            line.contains(app.root.to_str().unwrap())&&line.contains("\0-N\0")&&!line.contains("\0-G\0")})
    }).expect("the fixture master")} else {std::fs::read_to_string(format!("{}.pid",master.display())).expect("the fixture master").trim().parse().unwrap()};
    assert_eq!(unsafe{kill(pid,9)},0);
    for _ in 0..{if unsafe{kill(pid,0)}!=0||state(pid as u32)=='Z'{break}std::thread::sleep(Duration::from_millis(10));}
    assert!(master.exists(),"a killed master leaves its socket");
    assert_eq!(routed(&mut app,0,5,commands::SshDetach::PART,commands::SshDetach::ID,api::SshDetachParams{route:opened.route}.encoded()),Vec::<u8>::new());
    reconnect(&mut app,&opened,6);
    let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==6))else{unreachable!()};
    let Outcome::Ok(bytes)=answer.outcome else{panic!("reconnect: {:?}",answer.outcome)};
    let route=commands::SshOpen::read_result(&bytes).unwrap().route;
    let again=said(&mut app,route,true);
    assert_eq!(again.launcher,opened.launcher.clone());
    app.end();
}

/// Reconnect while the login is stopped (SSHReconnectIntegration ...DuringReplacementShellStartupCanRetry SIGSTOPs it):
/// its local opens the replacement itself, as upstream 2dc162c9's app did with its own master; the new route is there
/// with no shell while the login is stopped, and once it runs it takes that route over and its shell starts there.
#[test]
fn a_stopped_login_takes_over_its_replacement_when_it_runs() {
    let mut app=App::new();
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    let pid=opened.launcher.clone().unwrap().pid;
    assert_eq!(unsafe{kill(pid as i32,SIGSTOP)},0);
    for _ in 0..{if state(pid)=='T'{break}std::thread::sleep(Duration::from_millis(10));}
    let watchdog=Watchdog::new(pid,SIGCONT,Duration::from_secs(20));
    assert_eq!(routed(&mut app,0,5,commands::SshDetach::PART,commands::SshDetach::ID,api::SshDetachParams{route:opened.route}.encoded()),Vec::<u8>::new());
    reconnect(&mut app,&opened,6);
    let Envelope::Result(answer)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==6))else{unreachable!()};
    let stopped=state(pid);
    let Outcome::Ok(bytes)=answer.outcome else{panic!("reconnect: {:?}",answer.outcome)};
    let route=commands::SshOpen::read_result(&bytes).unwrap().route;
    let before=said(&mut app,route,false);
    unsafe{kill(pid as i32,SIGCONT)};
    let after=said(&mut app,route,true);
    watchdog.finish();
    assert_eq!((stopped,before.launcher.clone(),after.launcher,after.pid),('T',opened.launcher.clone(),opened.launcher.clone(),pid));
    app.end();
}

/// The app's ssh.close of a detached login is answered even when the login does not act on it (a detached launcher answered ssh.detach, then did not end after ssh.close, and the app's close waited for good).
/// Here the login is stopped after the detach, so it cannot act.
#[test]
fn a_close_of_a_detached_login_that_does_not_end_is_answered() {
    const SIGKILL:i32=9;
    // Its login vanishes (killed): the host's UDP server it opened ends at its network timeout (spec "Server over server", user
    // 19280), here the shortest, not the default 24 h a test would leave it running for.
    let mut app=App::configured(false,|_,command|{command.env("MOSH_SERVER_NETWORK_TMOUT","1");});
    let status=app.root.join("status");
    let (_,opened)=login(&mut app,&status);
    let pid=opened.launcher.clone().unwrap().pid;
    assert_eq!(routed(&mut app,0,5,commands::SshDetach::PART,commands::SshDetach::ID,api::SshDetachParams{route:opened.route}.encoded()),Vec::<u8>::new());
    assert_eq!(unsafe{kill(pid as i32,SIGSTOP)},0);
    let watchdog=Watchdog::new(pid,SIGKILL,Duration::from_secs(40));
    let mut frame=Vec::new();
    messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route:0,call:6,part:commands::SshClose::PART,command:commands::SshClose::ID,params:api::SshRoute{route:opened.route,..Default::default()}.encoded()}).write(out));
    app.input.as_mut().unwrap().write_all(&frame).unwrap();
    let start=Instant::now();
    let answered=app.take(|e|matches!(e,Envelope::Result(r) if r.call==6));
    let waited=start.elapsed();
    unsafe{kill(pid as i32,SIGKILL)};watchdog.finish();
    assert!(matches!(answered,Envelope::Result(r) if matches!(r.outcome,Outcome::Ok(_))));
    assert!(waited<Duration::from_secs(15),"ssh.close waited {waited:?} on a login that did not end");
    app.end();
}
