//! The current GeneratedAPI process boundary: private native work, whole messages, and input EOF.
use dispatch_helper::{io, surface::envelopes};
use messages::api::{self, Call, Envelope, EnvelopeCall, Notify, Outcome, commands, notify};
use std::{collections::VecDeque, io::{Read, Write}, os::{fd::AsRawFd, unix::{fs::DirBuilderExt, process::CommandExt}}, path::PathBuf, process::{Child, ChildStdin, ChildStdout, Command, Stdio}, time::{Duration, Instant}};

struct App {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
    bytes: Vec<u8>,
    received: Option<u64>,
    records: VecDeque<Envelope>,
    root: PathBuf,
}

impl App {
    fn new() -> Self { Self::peer(false) }

    fn peer(remote: bool) -> Self { Self::configured(remote, |_, _| {}) }

    fn configured(remote: bool, configure: impl FnOnce(&std::path::Path, &mut Command)) -> Self {
        Self::started(remote, |root| Self::launch_configured(root, remote, |command| configure(root, command)))
    }

    /// A fixture whose helper `launch` starts in its fresh root.
    fn started(remote: bool, launch: impl FnOnce(&std::path::Path) -> Child) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = loop {
            // The helper's HOME and test root: its sockets are below it (isolation::sockets: sun_path).
            let root = isolation::sockets().join(format!("dispatch-generated-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            match std::fs::DirBuilder::new().mode(0o700).create(&root) {
                // As the helper sees it: macOS's /tmp is a link to /private/tmp, and paths the helper reports are real.
                Ok(()) => break root.canonicalize().unwrap(),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("private helper fixture: {error}"),
            }
        };
        let mut child = launch(&root);
        let (input, output) = (child.stdin.take(), child.stdout.take().unwrap());
        io::nonblocking(output.as_raw_fd()).unwrap();
        Self { child, input, output, bytes: Vec::new(), received:remote.then_some(0), records: VecDeque::new(), root }
    }

    fn launch(root: &std::path::Path, remote: bool) -> Child { Self::launch_configured(root, remote, |_| {}) }

    /// The helper under test.
    fn helper() -> std::ffi::OsString { std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(|| env!("CARGO_BIN_EXE_dispatch-helper").into()) }

    fn launch_configured(root: &std::path::Path, remote: bool, configure: impl FnOnce(&mut Command)) -> Child {
        Self::launch_helper(Self::helper(), root, remote, configure)
    }

    /// `helper` (the helper under test, or a copy of it placed elsewhere) started in `root`.
    fn launch_helper(helper: std::ffi::OsString, root: &std::path::Path, remote: bool, configure: impl FnOnce(&mut Command)) -> Child {
        let mut command = Command::new(helper);
        command.arg("local").env("HOME", &root).env("DISPATCH_TEST_ROOT", root.canonicalize().unwrap()).env("SHELL", "/bin/sh")
            .env("CODEX_HOME", root.join("codex")).env("CLAUDE_CONFIG_DIR", root.join("claude")).env("PI_CODING_AGENT_DIR", root.join("pi"))
            .env("XDG_CONFIG_HOME", root.join("config")).env("XDG_DATA_HOME", root.join("data"))
            .env("TMUX_TMPDIR", root.join("tmux")).env("HERDR_SOCKET_PATH", root.join("herdr.sock")).env_remove("TMUX").env_remove("TMUX_PANE")
            // The helper's tmux and herdr are the pinned ones (isolation::tool), as the test's own.
            .env("PATH", std::env::join_paths(std::iter::once(isolation::tool("tmux").parent().unwrap().to_owned())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap())
            .env_remove("DISPATCH_CAPTURE").env_remove("DISPATCH_REPLAY")
            // A UDP server binds where ssh reached its host (SSH_CONNECTION): a test run in an ssh session would bind
            // to that session's address while its viewers send to loopback.
            .env_remove("SSH_CONNECTION").env("DISPATCH_PROTOCOL_UDP_BIND", "127.0.0.1")
            .env_remove(dispatch_helper::surface::HEARTBEAT)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(std::fs::File::create(root.join("helper.log")).unwrap()).process_group(0);
        if remote { command.env(dispatch_helper::surface::HEARTBEAT, "1"); }
        configure(&mut command);
        command.spawn().unwrap()
    }

    fn restart(&mut self) {
        self.end();
        self.child=Self::launch(&self.root,false);
        self.input=self.child.stdin.take();self.output=self.child.stdout.take().unwrap();
        io::nonblocking(self.output.as_raw_fd()).unwrap();
        self.bytes.clear();self.records.clear();self.received=None;
    }

    fn call(&mut self, id: u64, part: u16, command: u16, params: Vec<u8>) {
        let mut frame = Vec::new();
        messages::wire::sized(&mut frame, |out| Envelope::Call(EnvelopeCall { route: 0, call: id, part, command, params }).write(out));
        self.input.as_mut().unwrap().write_all(&frame).unwrap();
    }

    fn take(&mut self, wanted: impl Fn(&Envelope) -> bool) -> Envelope {
        let start = Instant::now();
        for _ in 0.. {
            if let Some(at) = self.records.iter().position(&wanted) { return self.records.remove(at).unwrap(); }
            assert!(start.elapsed() < Duration::from_secs(30), "helper response missing; {}", std::fs::read_to_string(self.root.join("helper.log")).unwrap());
            if !io::wait(&[(self.output.as_raw_fd(), false)], Some(100))[0].0 { continue; }
            let mut bytes = [0; 1 << 16];
            let n = match self.output.read(&mut bytes) {
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
                n => n.unwrap(),
            };
            assert_ne!(n, 0, "helper ended: {}", std::fs::read_to_string(self.root.join("helper.log")).unwrap());
            if let Some(received)=self.received { self.heartbeat(received+n as u64); }
            self.bytes.extend_from_slice(&bytes[..n]);
            self.records.extend(envelopes(&mut self.bytes).unwrap());
        }
        unreachable!()
    }

    /// Says it took `bytes` of the helper's output (ssh.received, the link's heartbeat), from now on after each read.
    fn heartbeat(&mut self, bytes: u64) {
        self.received = Some(bytes);
        let notify=Notify::Ssh(notify::Ssh::Received(api::SshReceived{bytes}));
        let (part,id)=notify.id();let mut frame=Vec::new();
        messages::wire::sized(&mut frame,|out|Envelope::Notify(api::EnvelopeNotify{route:0,part,notify:id,data:notify.encoded()}).write(out));
        self.input.as_mut().unwrap().write_all(&frame).unwrap();
    }

    fn result(&mut self, id: u64) -> Vec<u8> {
        let Envelope::Result(answer) = self.take(|e| matches!(e, Envelope::Result(r) if r.call == id)) else { unreachable!() };
        let Outcome::Ok(bytes) = answer.outcome else { panic!("call {id}: {:?}", answer.outcome) };
        bytes
    }

    fn end(&mut self) {
        self.input.take();
        let start = Instant::now();
        for _ in 0.. {
            if self.child.try_wait().unwrap().is_some() { break; }
            assert!(start.elapsed() < Duration::from_secs(15), "stdin EOF must end the private helper");
            io::wait(&[], Some(10));
        }
        assert!(self.child.wait().unwrap().success(), "{}", std::fs::read_to_string(self.root.join("helper.log")).unwrap());
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            unsafe { kill(-(self.child.id() as i32), 9); }
            let _ = self.child.wait();
        }
        if std::thread::panicking() { eprintln!("generated API failure capture: {}", self.root.display()); }
        else { let _ = std::fs::remove_dir_all(&self.root); }
    }
}

#[test]
fn generated_api_ends_at_input_eof() { App::new().end(); }

/// A test's own tmux server. A pane's end is its program's end: once the server is gone, nothing a pane ran is left.
struct Server { socket: PathBuf, _directory: std::fs::File }
impl Server {
    /// Kills the server; the process groups of the panes it had.
    fn kill(&self) -> Vec<i32> {
        let tmux=|args:&[&str]|Command::new(isolation::tool("tmux")).arg("-S").arg(&self.socket).args(args).stderr(Stdio::null()).output().map(|o|o.stdout).unwrap_or_default();
        let groups=String::from_utf8(tmux(&["list-panes","-a","-F","#{pane_pid}"])).unwrap().lines().map(|pid|pid.parse().unwrap()).collect();
        tmux(&["kill-server"]);
        groups
    }
    fn end(self) {
        let groups=self.kill();
        // Bounded only so that a hang fails instead of stalling the suite.
        let ended=(0..200).any(|_|{std::thread::sleep(std::time::Duration::from_millis(50));groups.iter().all(|group|unsafe{kill(-group,0)}!=0)});
        assert!(ended,"a pane's processes outlived their tmux server");
    }
}
impl Drop for Server {
    fn drop(&mut self) { for group in self.kill() { unsafe { kill(-group, 9); } } }
}
unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }

/// A shell script as a local native pane's command. A Mac runs a local pane's command as one program (`exec -l
/// <command>`, as a Mac terminal starts one: the helper's native.rs `prepare`), so there the script goes to sh; elsewhere
/// the pane's shell runs it (`sh -c`), as it is.
fn script(command:&str)->String {
    if cfg!(target_os="macos") {format!("/bin/sh -c '{}'",command.replace('\'',"'\\''"))} else {command.to_owned()}
}

/// A Unix socket `name` in `root`, the directory `directory` holds open. On Linux by that descriptor (`/proc/PID/fd/N`):
/// short whatever the root's path; elsewhere the root's own path, which the short test root keeps within sun_path.
fn socket_in(root:&std::path::Path,directory:&std::fs::File,name:&str)->PathBuf {
    if cfg!(target_os="linux") {PathBuf::from(format!("/proc/{}/fd/{}/{name}",std::process::id(),directory.as_raw_fd()))} else {root.join(name)}
}

/// All generated mutations of an adopted tmux node belong to its real control client.
#[test]
fn tmux_mutations_use_the_adopted_control_client() {
    for early in [true,false] {
    let mut app=App::new();
    let directory=std::fs::File::open(&app.root).unwrap();
    let server=Server{socket:socket_in(&app.root,&directory,"mutations.sock"),_directory:directory};
    let run=|args:&[&str]|{let output=Command::new(isolation::tool("tmux")).arg("-S").arg(&server.socket).args(args).output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));output.stdout};
    run(&["-f","/dev/null","new-session","-d","-s","fixture","/bin/sh"]);
    run(&["split-window","-h","-t","fixture:0","/bin/sh"]);
    run(&["new-window","-d","-t","fixture","/bin/sh"]);
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let native=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:native})}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&!t.tree.sessions.is_empty())))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};let parent=t.tree.sessions[0].id;
    if early{app.call(4,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::TMUX,enabled:true,close_launching:false}.encoded());app.result(4);}
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));
    app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some(format!("tmux -S {} -CC attach -t fixture",quote(server.socket.to_str().unwrap()))),..Default::default()}.encoded());
    let carrier=api::MuxCreated::decode(&app.result(3)).unwrap().pane;
    // The PTY is read before the native foreground sample: Claim is deliberately later than control Start.
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==carrier&&p.foreground.iter().any(|p|p.name=="tmux")))));
    if !early{app.call(4,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::TMUX,enabled:true,close_launching:false}.encoded());app.result(4);}
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(b))) if b.backends.backends.iter().any(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let backend=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::TMUX&&b.target.is_some()).unwrap().id;
    app.call(5,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:3,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(5);
    // A real local control client must expose the processes in its actual pane TTYs to every consumer. One wait for
    // both: a tree is whole state, and its first one may already show every foreground.
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&t.tree.sessions.first().is_some_and(|s|s.windows.len()==2)&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).count()==3&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).all(|p|!p.foreground.is_empty()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let session=&t.tree.sessions[0];let first=session.windows[0].id;let second=session.windows[1].id;
    let before=run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"]);
    app.call(6,commands::MuxMove::PART,commands::MuxMove::ID,api::MuxMoveParams{node:second,parent:session.id,before:Some(first),name:None}.encoded());app.result(6);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&t.tree.sessions.first().is_some_and(|s|s.windows.iter().map(|w|w.id).collect::<Vec<_>>()==vec![second,first]))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    assert_eq!(t.tree.sessions[0].windows.iter().map(|w|w.id).collect::<Vec<_>>(),vec![second,first]);
    let native=String::from_utf8(run(&["list-windows","-t","fixture","-F","#{window_id}"])).unwrap();
    assert_eq!(native.lines().collect::<Vec<_>>(),vec!["@0","@1"],"logical grouping changes native metadata, not native window ownership or order");
    let pane=t.tree.sessions[0].windows[0].panes[0].id;let label="Research | \"quoted\" $ 雪";
    // Upstream names every new group by its pane's directory, with the label as fallback (2dc162c9 helper/multiplexers/tmux/src/place.rs:44).
    let directory=t.tree.sessions[0].windows[0].panes[0].directory.clone().map(|d|String::from_utf8(d).unwrap()).filter(|d|d.starts_with('/'));
    let named=directory.map(|d|std::path::Path::new(&d).file_name().map(|v|v.to_string_lossy().into_owned()).unwrap_or_else(||"/".into())).unwrap_or_else(||label.into());
    app.call(7,commands::MuxMove::PART,commands::MuxMove::ID,api::MuxMoveParams{node:pane,parent:backend,before:None,name:Some(label.into())}.encoded());app.result(7);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&t.tree.sessions.len()==2)))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let group=t.tree.sessions.iter().find(|s|s.windows.iter().map(|w|w.id).collect::<Vec<_>>()==vec![second]).expect("new logical group");
    assert_eq!((group.name.as_str(),group.windows.iter().map(|w|w.id).collect::<Vec<_>>()),(named.as_str(),vec![second]));
    assert_eq!(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"]),before,"regrouping preserves every native pane, process and owning window");
    // Admission fixes the scope before the earlier queued move changes its logical parent.
    let original=t.tree.sessions.iter().flat_map(|s|&s.windows).find(|w|w.id==first).unwrap();
    let original=original.panes.iter().map(|p|p.id).collect::<Vec<_>>();
    app.call(8,commands::MuxMove::PART,commands::MuxMove::ID,api::MuxMoveParams{node:first,parent:backend,before:None,name:Some("Moving".into())}.encoded());
    app.call(9,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:first,detached:true}.encoded());
    app.result(8);app.result(9);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==3&&!t.tree.detached.is_empty()&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).all(|p|!original.contains(&p.id)))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let retained=t.tree.detached[0].id;
    assert_ne!(retained,first,"remembered descriptors have an independent lifetime");
    assert_eq!(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"]),before,"detach preserves all native work");
    app.call(10,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:retained,detached:false}.encoded());app.result(10);
    app.call(40,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:4,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(40);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==4&&t.tree.detached.is_empty()&&original.iter().all(|id|t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==*id)))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    for (index,session) in t.tree.sessions.iter().enumerate(){
        let call=11+index as u64;app.call(call,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:session.id,detached:true}.encoded());app.result(call);
    }
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==4&&t.tree.detached.is_empty()&&t.tree.sessions.len()==2&&t.tree.sessions.iter().all(|s|s.detached&&s.windows.is_empty()))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    assert_eq!(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"]),before,"detaching the last view keeps the server and every native job");
    for (index,view) in t.tree.sessions.iter().enumerate(){let call=20+index as u64;app.call(call,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:view.id,detached:false}.encoded());app.result(call);}
    app.call(41,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:5,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(41);
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==5&&t.tree.detached.is_empty()&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).count()==3&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).all(|p|!p.foreground.is_empty()))));
    assert_eq!(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"]),before,"same-server restore preserves every native identity");
    // Losing a controller retires every accepted call, including one still queued behind another.
    #[cfg(target_os="linux")]
    {
        use std::os::fd::FromRawFd;
        unsafe extern "C"{fn syscall(number:i64,...)->i64;}
        struct Halt(std::fs::File);
        impl Halt {
            fn signal(&self,signal:i32){assert_eq!(unsafe{syscall(424,self.0.as_raw_fd(),signal,std::ptr::null::<u8>(),0)},0,"signal the fixture server through its pinned kernel handle");}
        }
        impl Drop for Halt{fn drop(&mut self){unsafe{syscall(424,self.0.as_raw_fd(),9i32,std::ptr::null::<u8>(),0)};}}
        let pid=String::from_utf8(run(&["display-message","-p","#{pid}"])).unwrap().trim().parse::<i32>().unwrap();
        let fd=unsafe{syscall(434,pid,0)};assert!(fd>=0,"pin fixture server before stopping it");
        let halt=Halt(unsafe{std::fs::File::from_raw_fd(fd as i32)});
        // A creation admitted before close belongs to that scope even when its native reply comes later.
        halt.signal(19);
        app.call(50,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:first,command:Some("/bin/sh".into()),axis:Some(api::MuxAxis::COLUMNS),..Default::default()}.encoded());
        app.call(51,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:first,detached:true}.encoded());
        app.call(52,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:7,key:api::MuxKey::Backends}.encoded());app.result(52);
        halt.signal(18);
        let created=api::MuxCreated::decode(&app.result(50)).unwrap();app.result(51);
        app.call(53,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:8,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(53);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==8)))else{unreachable!()};
        let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let visible=t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).map(|p|p.id).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(visible,std::collections::BTreeSet::from([pane]),"the admitted creation stays with its closed original scope, rather than escaping into a visible split");
        assert_eq!(t.tree.detached.len(),1);
        app.call(54,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:t.tree.detached[0].id,detached:false}.encoded());app.result(54);
        app.call(55,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:9,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(55);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==9)))else{unreachable!()};
        let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        assert_eq!(t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).map(|p|p.id).collect::<std::collections::BTreeSet<_>>(),original.iter().copied().chain([pane,created.pane]).collect());
        let after=String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap();
        assert!(String::from_utf8(before.clone()).unwrap().lines().all(|line|after.lines().any(|row|row==line)),"the queued creation and restore preserve every original native identity");
        // Backend creation is a new logical group in this same native session.
        let groups=t.tree.sessions.iter().map(|s|s.id).collect::<std::collections::BTreeSet<_>>();
        app.call(60,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:backend,command:Some("/bin/sh".into()),..Default::default()}.encoded());
        let added=api::MuxCreated::decode(&app.result(60)).unwrap();
        app.call(61,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:10,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(61);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==10)))else{unreachable!()};
        let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        let group=t.tree.sessions.iter().find(|s|s.windows.iter().flat_map(|w|&w.panes).any(|p|p.id==added.pane)).unwrap();
        assert!(!groups.contains(&group.id),"backend creation owns a new logical group");
        assert_eq!(added.node,group.id,"the created scope is the new session");
        assert_eq!(t.tree.sessions.len(),groups.len()+1);
        assert_eq!(String::from_utf8(run(&["list-sessions","-F","#{session_name}"])).unwrap(),"fixture\n","logical creation keeps the actual native session");
        let latest=String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap();
        assert!(after.lines().all(|line|latest.lines().any(|row|row==line)),"backend creation preserves every native job");
        let name="Research | \"quotes\" $ \\ 雪 #{pane_id} ##";
        app.call(64,commands::MuxRename::PART,commands::MuxRename::ID,api::MuxRenameParams{node:group.id,name:name.into()}.encoded());app.result(64);
        app.call(65,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:11,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(65);
        let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==11)))else{unreachable!()};
        let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
        assert_eq!(t.tree.sessions.iter().find(|s|s.id==group.id).unwrap().name,name,"logical names are literal persisted window metadata");
        assert_eq!(String::from_utf8(run(&["list-sessions","-F","#{session_name}"])).unwrap(),"fixture\n","logical rename keeps the native session identity and name");
        assert_eq!(String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap(),latest,"logical rename preserves every native job");
        // A check closes nothing and says whether work runs (3fb6d02aa, 019 8b9e268fa): this group's work is not idle (its
        // close below detaches it), so the check asks.
        app.call(66,commands::MuxDismiss::PART,commands::MuxDismiss::ID,api::MuxDismissParams{node:group.id,check:true,force:false}.encoded());
        assert_eq!(commands::MuxDismiss::read_result(&app.result(66)).unwrap(),api::MuxDismissed{closed:false,confirmation:true,detached:false});
        assert_eq!(String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap(),latest,"checking close never mutates native work");
        app.call(67,commands::MuxDismiss::PART,commands::MuxDismiss::ID,api::MuxDismissParams{node:group.id,check:false,force:false}.encoded());
        assert_eq!(commands::MuxDismiss::read_result(&app.result(67)).unwrap(),api::MuxDismissed{closed:true,confirmation:false,detached:true});
        assert_eq!(String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap(),latest,"closing a logical session detaches its view and preserves every job");
        app.call(68,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:group.id,detached:false}.encoded());app.result(68);
        app.call(70,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:group.id,command:Some("/bin/sh -c 'sleep 99'".into()),..Default::default()}.encoded());
        let busy=commands::MuxCreate::read_result(&app.result(70)).unwrap();
        let jobs=String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap();
        // Its check asks too: a sleep runs there (3fb6d02aa).
        app.call(71,commands::MuxDismiss::PART,commands::MuxDismiss::ID,api::MuxDismissParams{node:busy.node,check:true,force:false}.encoded());
        assert_eq!(commands::MuxDismiss::read_result(&app.result(71)).unwrap(),api::MuxDismissed{closed:false,confirmation:true,detached:false});
        app.call(72,commands::MuxDismiss::PART,commands::MuxDismiss::ID,api::MuxDismissParams{node:busy.node,check:false,force:false}.encoded());
        assert_eq!(commands::MuxDismiss::read_result(&app.result(72)).unwrap(),api::MuxDismissed{closed:true,confirmation:false,detached:true});
        assert_eq!(String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap(),jobs,"busy close retains all native jobs");
        app.call(73,commands::MuxDetach::PART,commands::MuxDetach::ID,api::MuxDetachParams{node:busy.node,detached:false}.encoded());app.result(73);
        app.call(74,commands::MuxDismiss::PART,commands::MuxDismiss::ID,api::MuxDismissParams{node:busy.node,check:false,force:true}.encoded());
        assert_eq!(commands::MuxDismiss::read_result(&app.result(74)).unwrap(),api::MuxDismissed{closed:true,confirmation:false,detached:false});
        assert_eq!(String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap(),latest,"force closes only the selected busy native work");
        // Explicit commands run under the startup shell (`$SHELL -c`, 1c7d64f8); exec keeps the idle shell the pane process.
        app.call(75,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:group.id,command:Some(script("exec /bin/sh")),..Default::default()}.encoded());
        let idle=commands::MuxCreate::read_result(&app.result(75)).unwrap();
        app.call(76,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:12,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(76);
        app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==12&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==idle.pane&&p.busy==Some(false)))));
        app.call(77,commands::MuxDismiss::PART,commands::MuxDismiss::ID,api::MuxDismissParams{node:idle.node,check:false,force:false}.encoded());
        assert_eq!(commands::MuxDismiss::read_result(&app.result(77)).unwrap(),api::MuxDismissed{closed:true,confirmation:false,detached:false});
        assert_eq!(String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap(),latest,"a verified idle close preserves every other native job");
        app.call(62,commands::MuxKill::PART,commands::MuxKill::ID,api::MuxKillParams{node:group.id}.encoded());app.result(62);
        assert_eq!(String::from_utf8(run(&["list-panes","-a","-F","#{pane_id}|#{pane_pid}|#{window_id}"])).unwrap(),after,"closing a logical group keeps every job outside that group");
        halt.signal(19);
        app.call(30,commands::MuxMove::PART,commands::MuxMove::ID,api::MuxMoveParams{node:first,parent:backend,before:None,name:Some("Interrupted".into())}.encoded());
        app.call(31,commands::MuxResize::PART,commands::MuxResize::ID,api::MuxResizeParams{node:first,cols:90,rows:30}.encoded());
        app.call(32,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:6,key:api::MuxKey::Backends}.encoded());app.result(32);
        halt.signal(9);
        for call in [30,31]{let Envelope::Result(result)=app.take(|e|matches!(e,Envelope::Result(r) if r.call==call))else{unreachable!()};assert!(matches!(result.outcome,Outcome::Gone),"controller EOF must settle call {call} as gone (upstream client.rs finish `exited`): {:?}",result.outcome);}
    }
    app.end();
    }
}

/// The same real-agent/localhost fixture as upstream's queue-drainer test; only its client API changed.
struct Scene {
    tmux: PathBuf,
    socket: PathBuf,
    fixture: Child,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = Command::new(&self.tmux).arg("-S").arg(&self.socket).arg("kill-server").status();
        let _ = self.fixture.kill();
        let _ = self.fixture.wait();
    }
}

#[test]
fn generated_api_streams_whole_values_across_frame_boundaries() {
    let mut app = App::new();
    // Both the wire's one-byte length boundary and the link's 64 KiB read buffer, including several reads.
    for (i, size) in [127, 128, 129, (1 << 16) - 1, 1 << 16, (1 << 16) + 1, (1 << 16) * 3].into_iter().enumerate() {
        let bytes = (0..size).map(|n| n as u8).collect::<Vec<_>>();
        app.call(i as u64 + 1, commands::ChatAttachmentPut::PART, commands::ChatAttachmentPut::ID,
            api::ChatAttachmentPutParams { name: "payload.bin".into(), bytes: bytes.clone() }.encoded());
        let stored = commands::ChatAttachmentPut::read_result(&app.result(i as u64 + 1)).unwrap();
        let path = std::path::PathBuf::from(std::str::from_utf8(&stored.path).unwrap());
        assert_eq!((stored.name, stored.image, stored.size, std::fs::read(&path).unwrap()),
            ("payload.bin".into(), false, bytes.len() as u64, bytes));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    app.end();
}


#[path = "process/attachments.rs"]
mod attachments;

/// The tail of a shell command that writes the exit status of what ran before it to `path` whole: written beside it, then
/// moved, so a reader that sees the file reads its value (a redirect creates the file empty before the status is in it).
fn status_to(path:&std::path::Path)->String {
    let quote=|s:&str|format!("'{}'",s.replace('\'',"'\\''"));let part=format!("{}.part",path.to_str().unwrap());
    format!("printf '%s' \"$?\" > {}; mv {} {}",quote(&part),quote(&part),quote(path.to_str().unwrap()))
}

/// An SSH fixture that controls authentication/exec only (the exec runs here, the host's helper being this one): the
/// typed login's command, `dispatch-helper ssh` with that fixture as its ssh, `--pipe` keeping ssh's channel.
fn fixture(app:&App,pipe:bool)->String {
    use std::os::unix::fs::PermissionsExt;
    let helper=std::env::var_os("DISPATCH_TEST_HELPER").unwrap_or_else(||env!("CARGO_BIN_EXE_dispatch-helper").into());
    let quote=|text:&str|format!("'{}'",text.replace('\'',"'\\''"));
    let shell=app.root.join("login-shell");
    std::fs::write(&shell,format!("#!/bin/sh\nprintf 'viewer terminal\\n' >> {}\nprintf 'viewer terminal\\n'\nexec /bin/sh \"$@\"\n",quote(app.root.join("viewer-started").to_str().unwrap()))).unwrap();
    std::fs::set_permissions(&shell,std::fs::Permissions::from_mode(0o700)).unwrap();
    let fixture=app.root.join("ssh-fixture");
    std::fs::write(&fixture,r#"#!/usr/bin/python3
import os,sys,socket,time,signal
from pathlib import Path
args=sys.argv[1:]; root=Path(__file__).resolve().parent
with (root/'ssh-commands').open('a') as f:f.write(repr(args)+'\n')
if '-G' in args:
 print('hostname 127.0.0.1\nuser fixture\nport 22\nproxycommand none\nproxyjump none\nhostkeyalias none\ncanonicalizehostname false')
 # As ssh's: a control path given is the configuration's
 if '-S' in args: print('controlpath %s'%args[args.index('-S')+1])
 sys.exit(0)
if '-O' in args:
 # As ssh's: a master that runs answers for itself, `exit` ends it and its socket (none recorded: as before)
 op,path=args[args.index('-O')+1],args[args.index('-S')+1] if '-S' in args else ''
 try:pid=int(open(path+'.pid').read())
 except (OSError,ValueError):pid=None
 if op=='check': print('Master running (pid=%s)'%(pid or os.getpid()),file=sys.stderr)
 if op=='exit' and pid:
  for name in (path,path+'.pid'):
   try:os.unlink(name)
   except OSError:pass
  try:os.kill(pid,signal.SIGTERM)
  except OSError:pass
 sys.exit(0)
if '-N' in args:
 path=args[args.index('-S')+1]; directory=os.open(str(Path(path).parent),os.O_RDONLY|os.O_DIRECTORY)
 # Linux: by the directory's descriptor, short whatever its path; elsewhere by its path (the test root is short)
 at=('/proc/self/fd/%s/%s'%(directory,Path(path).name)) if os.path.isdir('/proc/self/fd') else path
 listener=socket.socket(socket.AF_UNIX);listener.bind(at);listener.listen()
 # -f: authenticated, the master goes on in the background, out of the terminal's session (ssh's ControlPersist fork)
 if '-f' in args:
  if os.fork():os._exit(0)
  os.setsid();null=os.open('/dev/null',os.O_RDWR)
  for fd in (0,1,2):os.dup2(null,fd)
 with open(at+'.pid','w') as f:f.write(str(os.getpid()))
 for _ in iter(int,1):time.sleep(1)
if '--' in args:
 rest=args[args.index('--')+1:]
 if len(rest)>1:
  command=rest[-1]
  if 'DISPATCH_START' in command:
   with (root/'upgrade-started').open('a') as f:f.write('upgrade\n')
  os.environ['SHELL']=str(root/'login-shell')
  os.execl('/bin/sh','sh','-c',command)
print('ordinary fixture SSH',flush=True)
for _ in iter(int,1):time.sleep(1)
"#).unwrap();
    std::fs::set_permissions(&fixture,std::fs::Permissions::from_mode(0o700)).unwrap();
    // Typed by its real name: what is checked of an `ssh` (permission/ssh.rs recheck) is checked of it too.
    let named=app.root.join("bin/ssh");
    std::fs::create_dir_all(named.parent().unwrap()).unwrap();
    if !named.exists() { std::os::unix::fs::symlink(&fixture,&named).unwrap(); }
    format!("{} ssh {} {} {} fixture",quote(helper.to_str().unwrap()),if pipe{"--pipe"}else{""},quote(&format!("--ssh={}",quote(named.to_str().unwrap()))),quote(&format!("--server={}",quote(helper.to_str().unwrap()))))
}

/// The SSH transport fixture controls authentication/exec only. Both helpers, the launcher's Unix socket,
/// native/tmux PTYs, foreground sampling, discovery, consent and protocol upgrade are production code.
#[test]
fn native_and_retained_tmux_launchers_are_discovered_through_their_real_socket() {
    for (tmux, pipe, udp) in [(false,true,false),(false,false,true),(false,false,false),(true,true,false)] {
        let mut app=App::new();
        let quote=|text:&str|format!("'{}'",text.replace('\'',"'\\''"));
        let login=fixture(&app,pipe);
        let server=if tmux {
            let directory=std::fs::File::open(&app.root).unwrap();
            let socket=socket_in(&app.root,&directory,"tmux.sock");
            let status=Command::new(isolation::tool("tmux")).args(["-S"]).arg(&socket).args(["-f","/dev/null","new-session","-d","-s","fixture",&login])
                .env("HOME",&app.root).env("DISPATCH_TEST_ROOT",&app.root).env_remove("DISPATCH_CAPTURE").status().unwrap();
            assert!(status.success());Some(Server{socket,_directory:directory})
        }else{None};
        let mut identity=None;
        for generation in 0..if tmux {2}else{1} {
            if generation!=0 {app.restart();}
            app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());
            app.result(1);
            let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_)))))) else{unreachable!()};
            let Some(Notify::Mux(notify::Mux::Backends(backends)))=Notify::read(n.part,n.notify,&n.data) else{unreachable!()};
            let native=backends.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
            app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:native})}.encoded());app.result(2);
            let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if !t.tree.sessions.is_empty()))) else{unreachable!()};
            let Some(Notify::Mux(notify::Mux::Tree(tree)))=Notify::read(n.part,n.notify,&n.data) else{unreachable!()};let parent=tree.tree.sessions[0].id;
            if tmux {app.call(3,commands::MuxClaim::PART,commands::MuxClaim::ID,api::MuxClaimParams{kind:api::MuxKind::TMUX,enabled:true,close_launching:false}.encoded());app.result(3);}
            let command=server.as_ref().map_or_else(||login.clone(),|s|format!("tmux -S {} -CC attach -t fixture",quote(s.socket.to_str().unwrap())));
            let status=app.root.join("ordinary-status");
            let command=if !tmux&&!udp&&!pipe{script(&format!("{command}; {}",status_to(&status)))}else{command};
            app.call(4,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent,command:Some(command),..Default::default()}.encoded());
            let carrier=commands::MuxCreate::read_result(&app.result(4)).unwrap().pane;
            let opened=loop {
                let event=app.take(|e|matches!(e,Envelope::Call(c) if c.part==commands::PermissionAsk::PART&&c.command==commands::PermissionAsk::ID)
                    ||matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Ssh(notify::Ssh::Opened(o))) if o.shell.is_some())));
                match event {
                    Envelope::Call(call)=>{
                        let request=api::PermissionRequest::decode(&call.params).unwrap();assert_eq!(request.scope.destination,"fixture");
                        if !tmux && generation==0 {
                            let invocations=std::fs::read_to_string(app.root.join("ssh-commands")).unwrap();
                            assert!(invocations.lines().all(|line|line.contains("'-G'")),"Only ssh -G may run before a choice: {invocations}");
                        }
                        let mut capabilities=vec![api::permission_capability_names::BACKEND_REGISTER.to_owned()];
                        if udp {capabilities.push(api::permission_capability_names::UDP.to_owned());}
                        let decision=api::PermissionDecision{capabilities:Some(capabilities)};
                        let answer=Envelope::Result(api::EnvelopeResult{route:call.route,call:call.call,outcome:Outcome::Ok(decision.encoded())});
                        let mut bytes=Vec::new();messages::wire::sized(&mut bytes,|out|answer.write(out));app.input.as_mut().unwrap().write_all(&bytes).unwrap();
                    }
                    Envelope::Notify(n)=>{let Some(Notify::Ssh(notify::Ssh::Opened(opened)))=Notify::read(n.part,n.notify,&n.data) else{unreachable!()};break opened}
                    _=>unreachable!(),
                }
            };
            assert!(opened.host.is_some());assert!(opened.route>0);
            assert_eq!(opened.transport,if udp&&!pipe{api::HostTransport::UDP}else{api::HostTransport::SSH},"UDP defaults on, while either explicit opt-out keeps SSH");
            let ready=app.root.join("viewer-started");
            if !ready.is_file(){app.take(|_|ready.is_file());}
            assert_eq!(std::fs::read_to_string(ready).unwrap(),"viewer terminal\n","the integration owns its login without an arbitrary-shell grant");
            let current=(opened.pid,opened.host.unwrap().identity);
            if let Some(expected)=&identity {assert_eq!(&current,expected,"a new local must rediscover the same retained SSH launcher");}else{identity=Some(current);}
            assert_eq!(std::fs::read_to_string(app.root.join("upgrade-started")).unwrap(),"upgrade\n","reconnecting must reuse the upgraded connection");
            if !tmux && udp && !pipe {
                // The app still owns the upgraded route after its origin terminal is gone.
                // Only the explicit typed route close relinquishes that control lease.
                let retained=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    app.call(100,commands::MuxKill::PART,commands::MuxKill::ID,api::MuxKillParams{node:carrier}.encoded());app.result(100);
                    let mut frame=Vec::new();
                    messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route:opened.route,call:101,part:commands::SshHost::PART,command:commands::SshHost::ID,params:api::SshHostParams{}.encoded()}).write(out));
                    app.input.as_mut().unwrap().write_all(&frame).unwrap();
                    let host=commands::SshHost::read_result(&app.result(101)).unwrap();
                    assert!(host.identity.is_some(),"terminal EOF must retain the actual owned helper route");
                    app.call(102,commands::SshClose::PART,commands::SshClose::ID,api::SshRoute{route:opened.route,..Default::default()}.encoded());app.result(102);
                }));
                if retained.is_err(){app.end();}
                if let Err(error)=retained{std::panic::resume_unwind(error)}
            }
            if !tmux && !udp && !pipe {
                let ordinary=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut send=|id,command,params|{
                        let mut frame=Vec::new();
                        messages::wire::sized(&mut frame,|out|Envelope::Call(EnvelopeCall{route:opened.route,call:id,part:commands::PtyOpen::PART,command,params}).write(out));
                        app.input.as_mut().unwrap().write_all(&frame).unwrap();app.result(id)
                    };
                    send(101,commands::PtyOpen::ID,api::PtyOpenParams{object:99,pane:opened.terminal.unwrap(),grid:None,above:None}.encoded());
                    send(102,commands::PtySend::ID,api::PtySendParams{object:99,bytes:b"exit 23\n".to_vec()}.encoded());
                    if !status.is_file(){app.take(|_|status.is_file());}
                    assert_eq!(std::fs::read_to_string(&status).unwrap(),"23","a plain SSH terminal without an adopted backend keeps its exit status");
                }));
                if ordinary.is_err(){app.end();}
                if let Err(error)=ordinary{std::panic::resume_unwind(error)}
            }
        }
        app.end();if let Some(server)=server {server.end();}
    }
}

#[path = "process/cwd.rs"]
mod cwd;

#[path = "process/eof.rs"]
mod eof;

#[path = "process/screen.rs"]
mod screen;

/// Ordinary SSH has no helper socket: the foreground observation still identifies its host.
#[test]
fn ordinary_foreground_ssh_publishes_an_unverified_host() {
    let listener=std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST,0)).unwrap();
    let port=listener.local_addr().unwrap().port();
    let mut app=App::new();
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded());app.result(1);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(b)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let backend=b.backends.backends.iter().find(|b|b.kind==api::MuxKind::NATIVE).unwrap().id;
    app.call(2,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{ features: None,object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:backend})}.encoded());app.result(2);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&!t.tree.sessions.is_empty())))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    app.call(3,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:t.tree.sessions[0].id,command:Some(script(&format!("/usr/bin/ssh -F /dev/null -p {port} fixture@127.0.0.1; exec /bin/sh"))),..Default::default()}.encoded());
    let pane=commands::MuxCreate::read_result(&app.result(3)).unwrap().pane;
    let (socket,_)=listener.accept().unwrap();
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==pane&&p.foreground.iter().any(|p|p.name=="ssh")))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(t)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    let observed=t.tree.sessions.into_iter().flat_map(|s|s.windows).flat_map(|w|w.panes).find(|p|p.id==pane).unwrap().ssh;
    assert_eq!(observed,Some(api::MuxSsh{destination:api::SshDestination{executable:"/usr/bin/ssh".into(),destination:"fixture@127.0.0.1".into(),options:vec!["-F".into(),"/dev/null".into(),"-p".into(),port.to_string()],..Default::default()},route:None,process:observed.as_ref().and_then(|ssh|ssh.process.clone())}));
    let process=observed.unwrap().process.unwrap();
    app.call(4,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    let shell=commands::MuxProcess::read_result(&app.result(4)).unwrap();
    let mut replaced=process.clone();replaced.seconds=replaced.seconds.checked_add(1).unwrap();
    app.call(5,commands::MuxDisconnect::PART,commands::MuxDisconnect::ID,api::MuxDisconnectParams{pane,process:replaced}.encoded());
    assert_eq!(app.result(5),Vec::<u8>::new());
    app.call(6,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    assert_eq!(commands::MuxProcess::read_result(&app.result(6)).unwrap(),shell);
    app.call(7,commands::MuxDisconnect::PART,commands::MuxDisconnect::ID,api::MuxDisconnectParams{pane,process}.encoded());
    assert_eq!(app.result(7),Vec::<u8>::new());
    app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(t))) if t.object==2&&t.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|p|p.id==pane&&p.ssh.is_none()))));
    app.call(8,commands::MuxProcess::PART,commands::MuxProcess::ID,api::MuxProcessParams{pane}.encoded());
    assert_eq!(commands::MuxProcess::read_result(&app.result(8)).unwrap(),shell,"disconnect retains the same local shell process");
    drop(socket);
    app.end();
}

/// A complete receiver's receipt must stop recovery, rather than trigger another root.
#[test]
fn udp_state_receipts_do_not_reannounce_the_state() {
    use dispatch_helper::{parts,surface::{Out,Peer}};
    let mut app=App::new();
    let home=std::env::var_os("HOME");
    unsafe{std::env::set_var("HOME",&app.root);}
    let parts=parts::all(Default::default(),Peer::Udp);
    unsafe{match home{Some(home)=>std::env::set_var("HOME",home),None=>std::env::remove_var("HOME")}}
    let mut parts=parts.unwrap();
    let mux=parts.iter_mut().find(|p|p.id()==commands::MuxOpen::PART).unwrap();
    let mut out=Out::default();out.peer=Peer::Udp;
    mux.call(1,commands::MuxOpen::ID,&api::MuxOpenParams{ features: None,object:1,key:api::MuxKey::Backends}.encoded(),0,&mut out);
    let mut replica=state::Replica::default();
    let start=std::time::Instant::now();
    let mut now=0;
    while replica.state().is_none(){
        assert!(start.elapsed().as_secs()<5,"the installed backend catalog was not published");
        now=start.elapsed().as_millis() as u64;
        mux.begin();
        let fds=mux.descriptors();mux.step(now,&vec![(false,false);fds.len()],&mut out).unwrap();
        for envelope in std::mem::take(&mut out.envelopes){
            if let Envelope::Notify(n)=envelope{
                match Notify::read(n.part,n.notify,&n.data){
                    Some(Notify::Mux(notify::Mux::Root(v)))=>{replica.apply(state::Notify::Root(v));},
                    Some(Notify::Mux(notify::Mux::Chunk(v)))=>{replica.apply(state::Notify::Chunk(v));},
                    other=>panic!("unexpected notification {other:?}"),
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(replica.state().is_some(),"the actual sender state was reconstructed");
    let state::Command::Have(have)=replica.have(1)else{unreachable!()};
    mux.call(2,commands::MuxHave::ID,&have.encoded(),now+1,&mut out);
    assert_eq!(out.envelopes.into_iter().filter(|e|matches!(e,Envelope::Notify(_))).collect::<Vec<_>>(),Vec::new());
    drop(parts);
    app.end();
}

#[path="process/busy.rs"]
mod busy;

#[path="process/udp.rs"]
mod udp;

#[path="process/hooks.rs"]
mod hooks;

#[path="process/ended.rs"]
mod ended;

#[path="process/login.rs"]
mod login;
#[path="process/launch.rs"]
mod launch;
#[path="process/claim.rs"]
mod claim;
#[path="process/flood.rs"]
mod flood;
#[path="process/history.rs"]
mod history;
#[path="process/neighbours.rs"]
mod neighbours;


#[test]
fn a_remote_helper_finds_programs_from_the_login_profile() {
    use std::os::unix::fs::PermissionsExt;
    let mut app = App::configured(true, |root, command| {
        let bin = root.join("profile-only/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let shell = root.join("login-shell");
        std::fs::write(&shell, "#!/bin/sh\ncase \"$1\" in -lc) . \"$HOME/.zprofile\"; eval \"$2\";; *) exec /bin/sh \"$@\";; esac\n").unwrap();
        let tmux = bin.join("tmux");
        std::fs::write(&tmux, "#!/bin/sh\nprintf 'tmux 3.7\\n'\n").unwrap();
        for file in [&shell, &tmux] { std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap(); }
        std::fs::write(root.join(".zprofile"), format!("export PATH='{}:/usr/bin:/bin'\n", bin.display())).unwrap();
        command.env("SHELL", shell).env("PATH", "/usr/bin:/bin");
    });
    app.call(1, commands::PermissionSet::PART, commands::PermissionSet::ID,
             api::PermissionGrant { capabilities: api::permission_capability_names::ALL.iter().map(|name| (*name).into()).collect() }.encoded());
    app.result(1);
    app.call(2, commands::MuxOpen::PART, commands::MuxOpen::ID,
             api::MuxOpenParams { object: 1, key: api::MuxKey::Backends, features: None }.encoded());
    app.result(2);
    let Envelope::Notify(n) = app.take(|e| matches!(e, Envelope::Notify(n)
        if matches!(Notify::read(n.part,n.notify,&n.data), Some(Notify::Mux(notify::Mux::Backends(_)))))) else { unreachable!() };
    let Some(Notify::Mux(notify::Mux::Backends(value))) = Notify::read(n.part,n.notify,&n.data) else { unreachable!() };
    let program = value.backends.multiplexers.iter().find(|m| m.kind == api::MuxKind::TMUX).and_then(|m| m.program.as_deref());
    assert_eq!(program, app.root.join("profile-only/bin/tmux").to_str(), "discovery must use the login profile, not sshd's raw PATH");
    // App owns the private helper and all of this lookup's subscriptions; Drop ends that process.
}

#[test]
fn a_native_windows_name_starts_at_its_command_and_resets_to_it() {
    let mut app = App::new();
    app.call(2, commands::MuxCreate::PART, commands::MuxCreate::ID,
             api::MuxCreateParams { login: Some(true), ..Default::default() }.encoded());
    let created = api::MuxCreated::decode(&app.result(2)).unwrap();
    app.call(3, commands::MuxOpen::PART, commands::MuxOpen::ID,
             api::MuxOpenParams { object: 2, key: api::MuxKey::Pane(api::MuxKeyPane { id: created.pane }), features: None }.encoded());
    app.result(3);
    let Envelope::Notify(n) = app.take(|e| matches!(e, Envelope::Notify(n)
        if matches!(Notify::read(n.part,n.notify,&n.data), Some(Notify::Mux(notify::Mux::Tree(t))) if t.object == 2))) else { unreachable!() };
    let Some(Notify::Mux(notify::Mux::Tree(value))) = Notify::read(n.part,n.notify,&n.data) else { unreachable!() };
    let window = value.tree.sessions.iter().flat_map(|s| &s.windows).find(|w| w.id == created.node).unwrap();
    assert_eq!((&*window.name, window.renamed), ("/bin/sh", false), "the command names the window after create, before input or attachment");
    for (call, name, expected, renamed) in [(4, "My shell", "My shell", true), (5, "", "/bin/sh", false)] {
        app.call(call, commands::MuxRename::PART, commands::MuxRename::ID,
                 api::MuxRenameParams { node: created.node, name: name.into() }.encoded());
        app.result(call);
        app.take(|e| matches!(e, Envelope::Notify(n)
            if matches!(Notify::read(n.part,n.notify,&n.data), Some(Notify::Mux(notify::Mux::Tree(t)))
                if t.object == 2 && t.tree.sessions.iter().flat_map(|s| &s.windows).any(|w| w.id == created.node && w.name == expected && w.renamed == renamed))));
    }
    app.call(6, commands::MuxClose::PART, commands::MuxClose::ID, api::MuxCloseParams { object: 2 }.encoded()); app.result(6);
    app.call(8, commands::MuxKill::PART, commands::MuxKill::ID, api::MuxKillParams { node: created.node }.encoded()); app.result(8);
    app.end();
}

/// A remote helper reads its login profile (to find programs) only once a grant names an integration that needs them,
/// once: an empty or statistics-only grant never runs it, a relevant one runs it once, a repeated one not again. The first
/// grant sets the ceiling (permission.rs), so each initial grant gets its own connection.
#[test]
fn a_remote_profile_is_read_once_and_only_after_a_relevant_grant() {
    use std::os::unix::fs::PermissionsExt;
    let start=||App::configured(true,|root,command|{
        let bin=root.join("profile-only/bin");std::fs::create_dir_all(&bin).unwrap();
        let shell=root.join("login-shell");
        std::fs::write(&shell,r#"#!/bin/sh
case "$1" in
  -lc)
    case "$2" in *'$HOME'*) printf x >> "$HOME/profile-read"; while [ ! -f "$HOME/profile-release" ]; do sleep .01; done;; esac
    . "$HOME/.zprofile"; eval "$2";;
  *) exec /bin/sh "$@";;
esac
"#).unwrap();
        let tmux=bin.join("tmux");std::fs::write(&tmux,"#!/bin/sh\nprintf 'tmux 3.7\\n'\n").unwrap();
        for path in [&shell,&tmux]{std::fs::set_permissions(path,std::fs::Permissions::from_mode(0o700)).unwrap();}
        std::fs::write(root.join(".zprofile"),format!("export PATH='{}:/usr/bin:/bin'\n",bin.display())).unwrap();
        command.env("SHELL",shell).env("PATH","/usr/bin:/bin");
    });
    for capabilities in [Vec::new(),vec![api::permission_capability_names::STATS_SAMPLE.to_owned()]] {
        let mut app=start();
        app.call(1,commands::PermissionSet::PART,commands::PermissionSet::ID,api::PermissionGrant{capabilities}.encoded());app.result(1);
        assert!(!app.root.join("profile-read").exists(),"empty and statistics-only grants must not run a login profile");
        app.end();
    }
    let mut app=start();
    for call in [3,4] {
        app.call(call,commands::PermissionSet::PART,commands::PermissionSet::ID,
            api::PermissionGrant{capabilities:vec![api::permission_capability_names::BACKEND_REGISTER.into(),api::permission_capability_names::SHELL_LIFECYCLE.into()]}.encoded());app.result(call);
    }
    // Both grant changes answer while the profile is held; discovery, rather than permission.set, waits for it.
    std::fs::write(app.root.join("profile-release"),b"ready").unwrap();
    app.call(5,commands::MuxOpen::PART,commands::MuxOpen::ID,
        api::MuxOpenParams{object:1,key:api::MuxKey::Backends,features:None}.encoded());app.result(5);
    let Envelope::Notify(n)=app.take(|e|matches!(e,Envelope::Notify(n)
        if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(value)))=Notify::read(n.part,n.notify,&n.data)else{unreachable!()};
    assert_eq!(value.backends.multiplexers.iter().find(|m|m.kind==api::MuxKind::TMUX).and_then(|m|m.program.as_deref()),app.root.join("profile-only/bin/tmux").to_str());
    assert_eq!(std::fs::read(app.root.join("profile-read")).unwrap(),b"x","the first relevant grant probes once; repeated grants do not");
    app.end();
}

/// Upstream backends/open/start: an installed factory is distinct from a running server. Connecting never starts it.
#[test]
fn an_installed_tmux_factory_opens_the_default_only_after_it_exists() {
    let mut app=App::new();
    // tmux canonicalizes TMUX_TMPDIR, so an fd alias of the long Cargo target directory is not sufficient.
    struct Root(PathBuf);
    impl Drop for Root{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
    let temporary=PathBuf::from(std::env::var_os("DISPATCH_TEST_ROOT").expect("isolated test root")).join(format!("tmux-default-{}",app.child.id()));
    std::fs::DirBuilder::new().mode(0o700).create(&temporary).unwrap();let _root=Root(temporary.clone());
    let directory=std::fs::File::open(&temporary).unwrap();
    unsafe extern "C"{fn geteuid()->u32;}
    let socket=temporary.join(format!("tmux-{}/default",unsafe{geteuid()}));
    // Restart with this test's private default location, shared with the real tmux started below.
    app.end();
    app.child=App::launch_configured(&app.root,false,|command|{command.env("TMUX_TMPDIR",&temporary);});
    app.input=app.child.stdin.take();app.output=app.child.stdout.take().unwrap();
    io::nonblocking(app.output.as_raw_fd()).unwrap();app.bytes.clear();app.records.clear();
    let server=Server{socket,_directory:directory};
    app.call(1,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{object:1,key:api::MuxKey::Backends,features:None}.encoded());app.result(1);
    let Envelope::Notify(note)=app.take(|e|matches!(e,Envelope::Notify(n) if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Backends(_))))))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Backends(value)))=Notify::read(note.part,note.notify,&note.data)else{unreachable!()};
    assert!(value.backends.backends.iter().any(|b|b.kind==api::MuxKind::TMUX&&b.target.is_none()),"installed tmux has a factory before a server runs");
    app.call(2,commands::MuxFind::PART,commands::MuxFind::ID,api::MuxFindParams{kind:api::MuxKind::TMUX,key:String::new()}.encoded());
    assert!(matches!(app.take(|e|matches!(e,Envelope::Result(r)if r.call==2)),Envelope::Result(api::EnvelopeResult{outcome:Outcome::Error(_),..})),"default open does not start a server");
    assert!(!server.socket.exists());
    let factory=value.backends.backends.iter().find(|b|b.kind==api::MuxKind::TMUX&&b.target.is_none()).unwrap().id;
    app.call(7,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:factory,detached:true,..Default::default()}.encoded());
    assert!(matches!(app.take(|e|matches!(e,Envelope::Result(r)if r.call==7)),Envelope::Result(api::EnvelopeResult{outcome:Outcome::Error(_),..})),"detached terminals still require the native backend");
    assert!(!server.socket.exists(),"a refused creation does not start a server");
    let ran=Command::new(isolation::tool("tmux")).env("TMUX_TMPDIR",&temporary).env_remove("TMUX").args(["-f","/dev/null","new-session","-d","-s","existing","sleep 300"]).output().unwrap();
    assert!(ran.status.success(),"{}",String::from_utf8_lossy(&ran.stderr));
    app.call(3,commands::MuxFind::PART,commands::MuxFind::ID,api::MuxFindParams{kind:api::MuxKind::TMUX,key:String::new()}.encoded());
    let found=commands::MuxFind::read_result(&app.result(3)).unwrap();
    app.call(4,commands::MuxOpen::PART,commands::MuxOpen::ID,api::MuxOpenParams{object:2,key:api::MuxKey::Backend(api::MuxKeyBackend{id:found.id}),features:None}.encoded());app.result(4);
    let Envelope::Notify(note)=app.take(|e|matches!(e,Envelope::Notify(n)if matches!(Notify::read(n.part,n.notify,&n.data),Some(Notify::Mux(notify::Mux::Tree(value)))if value.object==2)))else{unreachable!()};
    let Some(Notify::Mux(notify::Mux::Tree(tree)))=Notify::read(note.part,note.notify,&note.data)else{unreachable!()};
    assert!(tree.tree.sessions.iter().flat_map(|s|&s.windows).flat_map(|w|&w.panes).any(|pane|pane.target.as_deref()==Some("%0")),"opening shows the existing native pane");
    // Starting is explicit: after the existing server ends, creating through the factory starts it, then creates.
    app.call(5,commands::MuxClose::PART,commands::MuxClose::ID,api::MuxCloseParams{object:2}.encoded());app.result(5);
    server.kill();
    let factory=value.backends.backends.iter().find(|b|b.kind==api::MuxKind::TMUX&&b.target.is_none()).unwrap().id;
    app.call(6,commands::MuxCreate::PART,commands::MuxCreate::ID,api::MuxCreateParams{parent:factory,command:Some("sleep 300".into()),..Default::default()}.encoded());
    let created=commands::MuxCreate::read_result(&app.result(6)).unwrap();
    assert_ne!(created.pane,0);
    assert!(server.socket.exists(),"an explicit factory creation starts the default server");
    let panes=Command::new(isolation::tool("tmux")).arg("-S").arg(&server.socket).args(["list-panes","-a","-F","#{pane_id}"]).output().unwrap();
    assert!(panes.status.success());
    assert_eq!(String::from_utf8(panes.stdout).unwrap().lines().count(),2,"start's detached pane and the requested new space's pane");
    app.end();server.end();
}

#[test]
fn opening_the_default_herdr_never_starts_an_absent_server() {
    use std::os::unix::fs::PermissionsExt;
    let mut app=App::configured(false,|root,command|{
        let bin=root.join("bin");std::fs::create_dir(&bin).unwrap();
        let program=bin.join("herdr");
        std::fs::write(&program,"#!/bin/sh\ncase \"$1\" in --version) printf 'herdr 0.9.5\\n';; server) printf started > \"$HOME/server-started\"; exit 2;; *) exit 2;; esac\n").unwrap();
        std::fs::set_permissions(program,std::fs::Permissions::from_mode(0o700)).unwrap();
        command.env("PATH",format!("{}:/usr/bin:/bin",bin.display()));
    });
    app.call(1,commands::MuxFind::PART,commands::MuxFind::ID,api::MuxFindParams{kind:api::MuxKind::HERDR,key:String::new()}.encoded());
    assert!(matches!(app.take(|e|matches!(e,Envelope::Result(r)if r.call==1)),Envelope::Result(api::EnvelopeResult{outcome:Outcome::Error(_),..})));
    assert!(!app.root.join("server-started").exists(),"connecting to the default Herdr must not start it");
    app.end();
}
#[path="process/energy.rs"]
mod energy;
